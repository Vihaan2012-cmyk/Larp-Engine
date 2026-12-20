//! The CPU's side of physical pages. Video memory holds every page (`pages`); a page window the game may touch
//! from the CPU (its protection allows access) also shows each page mapped there from a RAM copy: a pagefile
//! section per chunk of pages, mapped into the window's placeholders, so the CPU sees aliases of one page as
//! the same bytes, as on the console. The two copies are kept in step:
//! - while they match a page is read-only; the game's first write makes it writable and dirty, and keeps a
//!   snapshot of the page as it was;
//! - before a submission (`flush`) the 16-byte units the game changed go to video memory, so bytes the GPU
//!   wrote there meanwhile stay;
//! - when video memory changes under a page (`stale`: our own writes, DirectStorage and movies) the RAM copy
//!   is out of date: no access, and the next touch copies the page from video memory.
//! GPU writes into such pages are not followed yet.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;

use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcess;

use base::log;
use base::sync::Lock;

use crate::windows::TILE;

/// Pages a chunk holds (as `pages`).
pub const CHUNK: u32 = 1024;
const UNIT: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// RAM and video memory match: read-only.
    Synced,
    /// The game wrote the RAM copy since the last flush: writable.
    Dirty,
    /// Video memory changed since RAM was copied: no access.
    Stale,
}

struct Section {
    handle: HANDLE,
    /// The whole chunk, ours to copy through.
    ram: *mut u8,
}

#[derive(Default)]
struct Views {
    sections: HashMap<u32, Section>,
    /// Page windows the CPU may touch: start, size.
    windows: BTreeMap<u64, u64>,
    /// The page shown at each 64 KiB address of those windows.
    at: HashMap<u64, u32>,
    /// Where each page is shown.
    aliases: HashMap<u32, Vec<u64>>,
    /// Pages not `Synced`.
    states: HashMap<u32, State>,
    snapshots: HashMap<u32, Box<[u8]>>,
    /// Pages Windows is writing for the game (a file read): kept dirty and writable until it is done.
    pinned: HashMap<u32, u32>,
}

// SAFETY: handles and pointers of ours, behind a lock.
unsafe impl Send for Views {}

static VIEWS: Lock<Option<Views>> = Lock::new(None);

thread_local! {
    /// This thread holds the views (a fault now is ours, not the game's: not handled here).
    static HOLDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn with<R>(f: impl FnOnce(&mut Views) -> R) -> R {
    let mut guard = VIEWS.lock();
    HOLDING.with(|h| h.set(true));
    let r = f(guard.get_or_insert_with(Views::default));
    HOLDING.with(|h| h.set(false));
    r
}

/// Whether this thread is inside the views.
pub fn holding() -> bool {
    HOLDING.with(|h| h.get())
}

fn protection(s: State) -> PAGE_PROTECTION_FLAGS {
    match s {
        State::Synced => PAGE_READONLY,
        State::Dirty => PAGE_READWRITE,
        State::Stale => PAGE_NOACCESS,
    }
}

impl Views {
    fn state(&self, page: u32) -> State {
        self.states.get(&page).copied().unwrap_or(State::Synced)
    }

    fn ram(&self, page: u32) -> Option<*mut u8> {
        let s = self.sections.get(&(page / CHUNK))?;
        // SAFETY: inside the chunk's view.
        Some(unsafe { s.ram.add((page % CHUNK) as usize * TILE as usize) })
    }

    /// The page's bytes the GPU reads (video memory, or a store it moved to: `pages`).
    fn vram(&self, page: u32) -> Option<*mut u8> {
        crate::pages::cpu(page)
    }

    fn set(&mut self, page: u32, s: State) {
        if s == State::Synced {
            self.states.remove(&page);
        } else {
            self.states.insert(page, s);
        }
        for &a in self.aliases.get(&page).map_or(&[][..], |v| &v[..]) {
            let mut old = PAGE_PROTECTION_FLAGS::default();
            // SAFETY: a view of ours.
            if let Err(e) = unsafe { VirtualProtect(a as *const c_void, TILE as usize, protection(s), &mut old) } {
                log::once("view protect", &format!("memory: the view of page {page} at {a:#x} kept its protection: {e}"));
            }
        }
    }

    fn section(&mut self, chunk: u32) -> Option<HANDLE> {
        if let Some(s) = self.sections.get(&chunk) {
            return Some(s.handle);
        }
        let size = CHUNK as u64 * TILE;
        // SAFETY: a fresh pagefile section and our view of all of it.
        let (handle, ram) = unsafe {
            let handle = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (size >> 32) as u32, size as u32, None).ok()?;
            let ram = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size as usize).Value as *mut u8;
            if ram.is_null() {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            (handle, ram)
        };
        self.sections.insert(chunk, Section { handle, ram });
        // The RAM copy starts empty: every page of the chunk is read from video memory when first touched.
        for page in chunk * CHUNK..(chunk + 1) * CHUNK {
            self.states.insert(page, State::Stale);
        }
        log::line(&format!("memory: RAM copies of physical pages {}..{}", chunk * CHUNK, (chunk + 1) * CHUNK));
        Some(handle)
    }

    /// Brings the page shown at `address` up to date (and writable and dirty for a write): the page, or None
    /// when no view of ours is there.
    fn open(&mut self, address: u64, write: bool) -> Option<u32> {
        let page = *self.at.get(&(address - address % TILE))?;
        self.refresh(page);
        if write && self.state(page) != State::Dirty {
            if let Some(ram) = self.ram(page) {
                // SAFETY: one page of RAM.
                let was: Box<[u8]> = unsafe { std::slice::from_raw_parts(ram, TILE as usize) }.into();
                self.snapshots.insert(page, was);
            }
            self.set(page, State::Dirty);
        }
        Some(page)
    }

    /// Copies a stale page from video memory.
    fn refresh(&mut self, page: u32) {
        if self.state(page) != State::Stale {
            return;
        }
        if let (Some(ram), Some(vram)) = (self.ram(page), self.vram(page)) {
            // SAFETY: one page of each.
            unsafe { std::ptr::copy_nonoverlapping(vram, ram, TILE as usize) };
        }
        self.set(page, State::Synced);
    }

    /// Sends a dirty page's changed units to video memory.
    fn upload(&mut self, page: u32) {
        if self.state(page) != State::Dirty || self.pinned.contains_key(&page) {
            return;
        }
        self.set(page, State::Synced);
        let snapshot = self.snapshots.remove(&page);
        let (Some(ram), Some(vram)) = (self.ram(page), self.vram(page)) else { return };
        // SAFETY: one page of each; the page is read-only now, so the game cannot change it meanwhile.
        unsafe {
            let now = std::slice::from_raw_parts(ram, TILE as usize);
            match snapshot {
                Some(was) => {
                    for (k, (a, b)) in now.chunks_exact(UNIT).zip(was.chunks_exact(UNIT)).enumerate() {
                        if a != b {
                            std::ptr::copy_nonoverlapping(a.as_ptr(), vram.add(k * UNIT), UNIT);
                        }
                    }
                }
                None => std::ptr::copy_nonoverlapping(ram, vram, TILE as usize),
            }
        }
    }
}

/// Page `page` moves (`pages`): what the game wrote to its RAM copy is sent to the tile it leaves, then `f`
/// copies the tile and switches the page's pointer, the RAM copies held meanwhile.
pub fn moving(page: u32, f: impl FnOnce()) {
    with(|v| {
        v.upload(page);
        f();
    });
}

/// Records a page window the CPU may touch: its address space is a placeholder of ours.
pub fn window(at: u64, size: u64) {
    with(|v| v.windows.insert(at, size));
}

/// Whether `address` is in a page window the CPU may touch.
pub fn cpu(address: u64) -> bool {
    with(|v| v.windows.range(..=address).next_back().is_some_and(|(&s, &n)| address < s + n))
}

/// Forgets a window (its views gone).
pub fn forget(at: u64) {
    let size = with(|v| v.windows.remove(&at));
    if let Some(size) = size {
        for k in 0..size / TILE {
            unmap(at + k * TILE);
        }
    }
}

/// Reserves `size` bytes of placeholder address space, at `base` (or anywhere: 0).
pub fn reserve(base: u64, size: u64) -> u64 {
    // SAFETY: address space only.
    unsafe { VirtualAlloc2(None, (base != 0).then_some(base as *const c_void), size as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS.0, None) as u64 }
}

/// Frees placeholder space `[at, at + size)` (its views unmapped first).
pub fn release(at: u64, size: u64) {
    // SAFETY: our placeholders: joined, then freed.
    unsafe {
        let _ = VirtualFree(at as *mut c_void, size as usize, VIRTUAL_FREE_TYPE(MEM_RELEASE.0 | 0x1));
        let _ = VirtualFree(at as *mut c_void, 0, MEM_RELEASE);
    }
}

/// Shows page `page` at `address` (64 KiB aligned, in a CPU window); false when it could not be.
pub fn map(address: u64, page: u32) -> bool {
    unmap(address);
    with(|v| {
        let Some(section) = v.section(page / CHUNK) else { return false };
        let state = v.state(page);
        // SAFETY: our placeholder split to the page, then the page's view in its place.
        let view = unsafe {
            let _ = VirtualFree(address as *mut c_void, TILE as usize, VIRTUAL_FREE_TYPE(MEM_RELEASE.0 | MEM_PRESERVE_PLACEHOLDER.0));
            MapViewOfFile3(section, Some(GetCurrentProcess()), Some(address as *const c_void), (page % CHUNK) as u64 * TILE, TILE as usize, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE.0, None).Value as u64
        };
        if view != address {
            log::once("view refused", &format!("memory: a RAM view of page {page} at {address:#x} was refused"));
            return false;
        }
        let mut old = PAGE_PROTECTION_FLAGS::default();
        // SAFETY: the view just made (mapped writable: a view's protection can only be lowered from there).
        let _ = unsafe { VirtualProtect(address as *const c_void, TILE as usize, protection(state), &mut old) };
        v.at.insert(address, page);
        v.aliases.entry(page).or_default().push(address);
        true
    })
}

/// Takes the page shown at `address` away (back to a placeholder).
pub fn unmap(address: u64) {
    with(|v| {
        let Some(page) = v.at.remove(&address) else { return };
        if let Some(list) = v.aliases.get_mut(&page) {
            list.retain(|&a| a != address);
        }
        // SAFETY: our view, back to a placeholder.
        let _ = unsafe { UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: address as *mut c_void }, MEM_PRESERVE_PLACEHOLDER) };
    });
}

/// The game touched `address` where its view does not allow it: the page is brought up to date (and made
/// writable for a write). False when the address is not a view of ours.
pub fn fault(address: u64, write: bool) -> bool {
    thread_local! {
        static LAST: std::cell::Cell<(u64, u32)> = const { std::cell::Cell::new((0, 0)) };
    }
    let again = LAST.with(|l| {
        let (at, n) = l.get();
        let n = if at == address { n + 1 } else { 0 };
        l.set((address, n));
        n
    });
    if again > 16 {
        log::line(&format!("memory: the game keeps faulting at {address:#x} ({}): left to the crash handler", if write { "writing" } else { "reading" }));
        return false;
    }
    open(address, write)
}

fn open(address: u64, write: bool) -> bool {
    with(|v| v.open(address, write).is_some())
}

/// Pages of `[address, address + size)` held open for Windows to write on the game's behalf.
pub struct Pinned(Vec<u32>);

impl Pinned {
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        with(|v| {
            for &page in &self.0 {
                if let Some(n) = v.pinned.get_mut(&page) {
                    *n -= 1;
                    if *n == 0 {
                        v.pinned.remove(&page);
                    }
                }
            }
        });
    }
}

/// Readies `[address, address + size)` for Windows to write on the game's behalf (a file read), until the
/// result is dropped. Windows does not fault into our handler, it fails the call (`ERROR_NOACCESS`), so the
/// views there are brought up to date and made writable first, and stay so: a submission meanwhile leaves
/// these pages dirty instead of making them read-only under the write.
pub fn pin(address: u64, size: u64) -> Pinned {
    let mut pages = Vec::new();
    if size == 0 || !cpu(address) && !cpu(address + size - 1) {
        return Pinned(pages);
    }
    let mut at = address - address % TILE;
    while at < address + size {
        with(|v| {
            if let Some(page) = v.open(at, true) {
                *v.pinned.entry(page).or_default() += 1;
                pages.push(page);
            }
        });
        at += TILE;
    }
    Pinned(pages)
}

/// What `[address, address + size)` is made of, for failure reports: tiles with a view of ours, tiles without,
/// and the first stretch Windows would not write.
pub fn describe(address: u64, size: u64) -> String {
    let (mut shown, mut bare, mut first_bare) = (0u64, 0u64, None);
    let mut at = address - address % TILE;
    while at < address + size {
        if with(|v| v.at.contains_key(&at)) {
            shown += 1;
        } else {
            bare += 1;
            first_bare.get_or_insert(at);
        }
        at += TILE;
    }
    let mut at = address;
    let mut blocked = String::from("none");
    while at < address + size {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a query only.
        if unsafe { VirtualQuery(Some(at as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            blocked = format!("{at:#x} not queryable");
            break;
        }
        let end = info.BaseAddress as u64 + info.RegionSize as u64;
        if info.State != MEM_COMMIT || info.Protect.0 & (PAGE_READWRITE.0 | PAGE_WRITECOPY.0 | PAGE_EXECUTE_READWRITE.0) == 0 {
            let tile = at - at % TILE;
            let ours = with(|v| {
                v.at.get(&tile).map(|&p| format!("page {p} {:?}, held {}, aliases {:x?}", v.state(p), v.pinned.get(&p).copied().unwrap_or(0), v.aliases.get(&p)))
            });
            blocked = format!("{at:#x}..{end:#x} state {:#x} protect {:#x} type {:#x} ({ours:?})", info.State.0, info.Protect.0, info.Type.0);
            break;
        }
        at = end;
    }
    format!("{shown} tiles with views, {bare} without (first {first_bare:#x?}), {} in a CPU window; not writable: {blocked}", if cpu(address) { "start" } else { "start not" })
}

/// Before a submission: what the game wrote goes to video memory.
pub fn flush() {
    with(|v| {
        let dirty: Vec<u32> = v.states.iter().filter(|&(_, &s)| s == State::Dirty).map(|(&p, _)| p).collect();
        for page in dirty {
            v.upload(page);
        }
    });
}

/// Video memory of `page` changed (or is about to be read by us): what the game wrote goes there first, and
/// the RAM copy is out of date after `changed`.
pub fn settle(page: u32) {
    with(|v| v.upload(page));
}

/// Video memory of `page` changed: its RAM copy (if any) is out of date.
pub fn changed(page: u32) {
    with(|v| {
        if v.sections.contains_key(&(page / CHUNK)) && !v.pinned.contains_key(&page) {
            v.upload(page);
            v.set(page, State::Stale);
        }
    });
}

/// Diagnostics (`LARP_VIEW_AUDIT=1`): once a second, up to 2048 pages the CPU sees as up to date (shown in a
/// window, neither dirty nor stale) are compared with video memory; a page that differs was written by the GPU
/// without its RAM copy being marked out of date, so the CPU reads old bytes there. Counts and a few addresses
/// are logged.
pub fn audit() {
    if !std::env::var("LARP_VIEW_AUDIT").is_ok_and(|v| v == "1") {
        return;
    }
    let _ = std::thread::Builder::new().name("larp view audit".into()).spawn(|| {
        let mut cursor = 0usize;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let (checked, differ, samples) = with(|v| {
                let shown = v.aliases.values().filter(|a| !a.is_empty()).count();
                let mut pages: Vec<u32> = v.aliases.iter().filter(|(p, a)| !a.is_empty() && v.state(**p) == State::Synced).map(|(&p, _)| p).collect();
                pages.sort_unstable();
                let (mut checked, mut differ, mut samples) = (0usize, 0usize, Vec::new());
                samples.push(format!("[{shown} shown, {} up to date]", pages.len()));
                if pages.is_empty() {
                    return (0, 0, samples);
                }
                for k in 0..pages.len().min(2048) {
                    let page = pages[(cursor + k) % pages.len()];
                    if v.state(page) != State::Synced {
                        continue;
                    }
                    let (Some(ram), Some(vram)) = (v.ram(page), v.vram(page)) else { continue };
                    checked += 1;
                    // SAFETY: one page of each, read only.
                    let same = unsafe { std::slice::from_raw_parts(ram, TILE as usize) == std::slice::from_raw_parts(vram, TILE as usize) };
                    if !same {
                        differ += 1;
                        if samples.len() < 6 {
                            samples.push(format!("page {page} at {:x?}", v.aliases.get(&page).map(|a| a.first().copied())));
                        }
                    }
                }
                cursor = cursor.wrapping_add(pages.len().min(2048));
                (checked, differ, samples)
            });
            {
                log::line(&format!("memory audit: {differ} of {checked} up-to-date RAM copies differ from video memory {}", samples.join(", ")));
            }
        }
    });
}

/// The page's state (tests).
pub fn state(page: u32) -> State {
    with(|v| v.state(page))
}
