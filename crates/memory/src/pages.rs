//! Physical pages: 64 KiB tiles numbered as the console numbers them, in 4 KiB frames (steps of 16: the game
//! rounds page numbers down to a multiple of 16). Mapping pages at an address maps that address's window tiles
//! to them, so the GPU reads them there. The address ranges the game maps pages into (its page windows) are
//! reserved with no CPU access: our own writes into mapped pages (DirectStorage, movies) go through `write`
//! and `store_at`.
//!
//! A page's bytes live in a tile of one of three stores (`Store`), and can move between them:
//! - video memory, for what the GPU reads itself (geometry, buffers), up to a share of the card's budget;
//! - system memory the GPU reads over PCIe, past that share;
//! - system memory the CPU caches, for pages under textures only: the GPU samples the PC textures made from
//!   them, and the runtime reads them on the CPU to make those (`textures_made`).
//!
//! A page under textures moves to the third when one is made over it; a page mapped where no texture is moves
//! back to video memory when there is room. A move copies the tile, switches the CPU's pointer and remaps the
//! page's places; the old tile waits a while before reuse, for GPU work still reading it.
//! `LARP_TEXTURE_PAGES=0` keeps every page where it was first put.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Heap, ID3D12Resource};

use base::log;
use base::sync::Lock;

use crate::regions::{self, Kind};
use crate::views;
use crate::windows::{self as win, TILE};

/// Tiles a store heap holds (64 MiB), and pages made at a time.
const CHUNK: u32 = views::CHUNK;
/// Page numbers step by this many 4 KiB frames.
const STEP: u64 = 16;
/// The most pages there can be, in `CHUNK`s (256 GiB).
const MAX_CHUNKS: usize = 4096;
/// Of the video memory budget, the share (fifths) pages in video memory may take: the rest is for the PC
/// textures and render targets.
const VIDEO_SHARE: u64 = 2;
/// How long a tile a page left waits before reuse (GPU work in flight may still read it), and how long after
/// a mapping through a queue its page is not moved (the mapping may not have happened yet).
const SETTLE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Store {
    Video,
    System,
    Readable,
}

impl Store {
    fn index(self) -> usize {
        self as usize
    }

    fn kind(self) -> Kind {
        match self {
            Store::Video => Kind::Video,
            Store::System => Kind::System,
            Store::Readable => Kind::Readable,
        }
    }
}

/// A tile of a store heap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tile {
    heap: u32,
    tile: u32,
}

struct Heap {
    heap: ID3D12Heap,
    _buffer: ID3D12Resource,
    address: u64,
    store: Store,
}

#[derive(Default)]
struct Counts {
    demoted: u64,
    promoted: u64,
    kept_queued: u64,
    kept_shared: u64,
    no_room: u64,
    gpu_writes_after_move: u64,
}

#[derive(Default)]
struct Pages {
    /// Pages made so far (numbers below `made * STEP`).
    made: u32,
    heaps: Vec<Heap>,
    /// Each page's tile.
    backing: Vec<Tile>,
    spare: [Vec<Tile>; 3],
    /// Tiles pages left, with when: reused after `SETTLE`.
    waiting: VecDeque<(Instant, Tile)>,
    used: [u64; 3],
    free: Vec<u32>,
    /// Page by mapped 64 KiB address.
    mapped: HashMap<u64, u32>,
    /// Mapped 64 KiB addresses by page (a page may be mapped at several).
    places: HashMap<u32, Vec<u64>>,
    /// Pages last mapped through a queue of the game's, and when (not moved until `SETTLE` after).
    queued: HashMap<u32, Instant>,
    /// Pages moved, and when (writes to them soon after are counted).
    moved: HashMap<u32, Instant>,
    /// Page windows: start → size.
    windows: BTreeMap<u64, u64>,
    /// Page windows a texture was made in.
    texture_windows: BTreeMap<u64, u64>,
    /// Address space the game reserved to place page windows in: start and size.
    containers: BTreeMap<u64, u64>,
    counts: Counts,
}

// SAFETY: D3D12 objects are free-threaded; the pages are behind a lock.
unsafe impl Send for Pages {}

static PAGES: Lock<Option<Pages>> = Lock::new(None);

/// Each page's tile as the CPU sees it (0: none), read without the lock (`views`, writers).
static POINTERS: [OnceLock<Box<[AtomicU64]>>; MAX_CHUNKS] = [const { OnceLock::new() }; MAX_CHUNKS];

/// Held while a page's bytes are written by us or moved (striped by page).
static WRITING: [Lock<()>; 64] = [const { Lock::new(()) }; 64];

/// Whether a texture overlaps `[address, address + size)` (the graphics runtime's answer).
static TEXTURE_AT: OnceLock<fn(u64, u64) -> bool> = OnceLock::new();

/// The graphics runtime says where its textures are, for pages to follow them (`textures_made`).
pub fn set_texture_test(f: fn(u64, u64) -> bool) {
    let _ = TEXTURE_AT.set(f);
}

fn moving() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TEXTURE_PAGES").map_or(true, |v| v != "0"))
}

fn set_pointer(page: u32, at: u64) {
    let chunk = POINTERS[(page / CHUNK) as usize].get_or_init(|| (0..CHUNK).map(|_| AtomicU64::new(0)).collect());
    chunk[(page % CHUNK) as usize].store(at, Ordering::Release);
}

/// Page `page`'s bytes as the CPU sees them now (they move: hold `writing` to write).
pub(crate) fn cpu(page: u32) -> Option<*mut u8> {
    let at = POINTERS.get((page / CHUNK) as usize)?.get()?[(page % CHUNK) as usize].load(Ordering::Acquire);
    (at != 0).then_some(at as *mut u8)
}

fn writing(page: u32) -> MutexGuard<'static, ()> {
    WRITING[page as usize % WRITING.len()].lock()
}

impl Pages {
    fn address(&self, t: Tile) -> u64 {
        self.heaps[t.heap as usize].address + t.tile as u64 * TILE
    }

    fn store_of(&self, page: u32) -> Store {
        self.heaps[self.backing[page as usize].heap as usize].store
    }

    /// Tiles left long enough go back to their stores.
    fn reuse(&mut self) {
        while let Some(&(at, t)) = self.waiting.front() {
            if at.elapsed() < SETTLE {
                break;
            }
            self.waiting.pop_front();
            let store = self.heaps[t.heap as usize].store;
            self.spare[store.index()].push(t);
        }
    }

    /// A free tile of `store`, the store growing by a heap when it has none.
    fn take(&mut self, store: Store) -> Option<Tile> {
        self.reuse();
        if self.spare[store.index()].is_empty() {
            let (heap, buffer, address) = match regions::heap(CHUNK as u64 * TILE, store.kind()) {
                Ok(h) => h,
                Err(e) => {
                    log::once(&format!("store {store:?} refused"), &format!("memory: {} MiB more {store:?} memory for physical pages refused: {e}", (CHUNK as u64 * TILE) >> 20));
                    return None;
                }
            };
            let k = self.heaps.len() as u32;
            self.heaps.push(Heap { heap, _buffer: buffer, address, store });
            self.spare[store.index()].extend((0..CHUNK).rev().map(|tile| Tile { heap: k, tile }));
            let total = self.heaps.iter().filter(|h| h.store == store).count() as u64 * CHUNK as u64 * TILE;
            log::line(&format!("memory: {} MiB more {store:?} memory for physical pages ({} MiB in all)", (CHUNK as u64 * TILE) >> 20, total >> 20));
        }
        let t = self.spare[store.index()].pop()?;
        self.used[store.index()] += 1;
        Some(t)
    }

    fn give_back(&mut self, t: Tile) {
        let store = self.heaps[t.heap as usize].store;
        self.used[store.index()] -= 1;
        self.waiting.push_back((Instant::now(), t));
    }

    /// Whether one more page fits video memory's share of the budget (`budget`: the card's, when known).
    fn video_room(&self, budget: Option<u64>) -> bool {
        budget.is_none_or(|b| (self.used[Store::Video.index()] + 1) * TILE <= b / 5 * VIDEO_SHARE)
    }

    /// Makes `CHUNK` more pages, in video memory while it has room, else system memory.
    fn grow(&mut self) -> bool {
        let first = self.made;
        if first as usize / CHUNK as usize >= MAX_CHUNKS {
            log::once("pages max", "memory: no more physical pages can be made (256 GiB)");
            return false;
        }
        let budget = base::gpu::video_memory().map(|(_, b)| b);
        let mut kinds = [0u32; 3];
        for page in first..first + CHUNK {
            let (want, other) = if self.video_room(budget) { (Store::Video, Store::System) } else { (Store::System, Store::Video) };
            let Some(t) = self.take(want).or_else(|| self.take(other)) else {
                log::line(&format!("memory: physical page {page} has no memory: the pages stop at {page}"));
                self.made = page;
                self.free.extend((first..page).rev());
                return page > first;
            };
            kinds[self.heaps[t.heap as usize].store.index()] += 1;
            self.backing.push(t);
            set_pointer(page, self.address(t));
        }
        self.made = first + CHUNK;
        self.free.extend((first..first + CHUNK).rev());
        log::line(&format!("memory: physical pages {first}..{} made: {} in video memory, {} in system memory", first + CHUNK, kinds[0], kinds[1]));
        true
    }

    /// Moves page `page` to a tile of `to`: copied (our writers held off, the RAM copy's changes sent first),
    /// its pointer switched, its places remapped. False when it stays.
    fn relocate(&mut self, page: u32, to: Store) -> bool {
        let from = self.backing[page as usize];
        let was = self.heaps[from.heap as usize].store;
        if was == to {
            return true;
        }
        let Some(new) = self.take(to) else { return false };
        let (old_at, new_at) = (self.address(from), self.address(new));
        {
            let _held = writing(page);
            views::moving(page, || {
                // SAFETY: two whole tiles of ours; reads of the uncached stores stream.
                unsafe { copy_tile(old_at as *const u8, new_at as *mut u8, was != Store::Readable) };
                set_pointer(page, new_at);
            });
        }
        self.backing[page as usize] = new;
        self.give_back(from);
        let heap = self.heaps[new.heap as usize].heap.clone();
        let tiles: Vec<(u64, &ID3D12Heap, u32)> = self.places.get(&page).map_or_else(Vec::new, |v| v.iter().map(|&t| (t * TILE, &heap, new.tile)).collect());
        if !tiles.is_empty() && !win::map_tiles(&tiles) {
            log::once("relocate remap", &format!("memory: page {page} moved to {to:?} memory but a place of it was not remapped"));
        }
        self.moved.insert(page, Instant::now());
        true
    }
}

/// Copies a 64 KiB tile; `uncached`: the source is memory the CPU does not cache (streaming loads).
///
/// # Safety
/// Both are whole tiles of ours.
unsafe fn copy_tile(from: *const u8, to: *mut u8, uncached: bool) {
    #[cfg(target_arch = "x86_64")]
    if uncached && std::arch::is_x86_feature_detected!("sse4.1") {
        // SAFETY: as the caller promised; SSE4.1 is there; tiles are 64 KiB aligned.
        unsafe { stream_tile(from, to) };
        return;
    }
    // SAFETY: as the caller promised.
    unsafe { std::ptr::copy_nonoverlapping(from, to, TILE as usize) };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn stream_tile(from: *const u8, to: *mut u8) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    let mut k = 0;
    while k < TILE as usize {
        // SAFETY: inside both tiles; 16-byte aligned loads.
        unsafe {
            for j in [0, 16, 32, 48] {
                let v = _mm_stream_load_si128(from.add(k + j) as *const __m128i);
                _mm_storeu_si128(to.add(k + j) as *mut __m128i, v);
            }
        }
        k += 64;
    }
}

/// `count` free pages' numbers, or None (and nothing taken) when memory ran out.
pub fn allocate(count: usize) -> Option<Vec<u64>> {
    let mut guard = PAGES.lock();
    let p = guard.get_or_insert_with(Pages::default);
    while p.free.len() < count {
        if !p.grow() {
            return None;
        }
    }
    let at = p.free.len() - count;
    Some(p.free.drain(at..).rev().map(|i| i as u64 * STEP).collect())
}

fn index(p: &Pages, number: u64) -> Option<u32> {
    let i = number / STEP;
    (number % STEP == 0 && i < p.made as u64).then_some(i as u32)
}

/// Gives pages back; false if any number was not a page of ours.
pub fn free(numbers: &[u64]) -> bool {
    let mut guard = PAGES.lock();
    let Some(p) = guard.as_mut() else { return false };
    let mut all = true;
    for &n in numbers {
        match index(p, n) {
            Some(i) if !p.free.contains(&i) => p.free.push(i),
            _ => all = false,
        }
    }
    all
}

pub fn reserve(base: u64, size: u64, cpu: bool) -> u64 {
    use windows::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
    if base != 0 && container(base).is_some_and(|(start, length)| base + size <= start + length) {
        PAGES.lock().get_or_insert_with(Pages::default).windows.insert(base, size);
        if cpu {
            views::window(base, size);
        }
        log::line(&format!("memory: page window {size:#x} bytes at {base:#x} (in reserved space{})", if cpu { ", CPU too" } else { "" }));
        return base;
    }
    if cpu {
        let at = views::reserve(base, size);
        if at != 0 {
            PAGES.lock().get_or_insert_with(Pages::default).windows.insert(at, size);
            views::window(at, size);
            log::line(&format!("memory: page window {size:#x} bytes at {at:#x} (CPU too)"));
        }
        return at;
    }
    // SAFETY: address space only.
    let at = unsafe { VirtualAlloc(Some(base as *const _), size as usize, MEM_RESERVE, PAGE_NOACCESS) } as u64;
    if at != 0 {
        PAGES.lock().get_or_insert_with(Pages::default).windows.insert(at, size);
        log::line(&format!("memory: page window {size:#x} bytes at {at:#x}"));
    }
    at
}

/// Reserves `size` bytes of address space for page windows (a container) at `base` (or anywhere: 0).
pub fn reserve_container(base: u64, size: u64) -> u64 {
    let at = views::reserve(base, size);
    if at != 0 {
        contain(at, size);
    }
    at
}

/// Records `[at, at + size)` (placeholder space of ours) as a place for page windows.
pub fn contain(at: u64, size: u64) {
    PAGES.lock().get_or_insert_with(Pages::default).containers.insert(at, size);
}

/// The container holding `address`: its start and size.
pub fn container(address: u64) -> Option<(u64, u64)> {
    let guard = PAGES.lock();
    let (&start, &size) = guard.as_ref()?.containers.range(..=address).next_back()?;
    (address < start + size).then_some((start, size))
}

/// Frees the container at `address` and the page windows in it (unmapped); false when there is none.
pub fn release_container(address: u64) -> bool {
    let (inside, size): (Vec<u64>, u64) = {
        let mut guard = PAGES.lock();
        let Some(p) = guard.as_mut() else { return false };
        let Some(size) = p.containers.remove(&address) else { return false };
        (p.windows.range(address..address + size).map(|(&a, _)| a).collect(), size)
    };
    for a in inside {
        release_window(a);
    }
    views::release(address, size);
    true
}

/// The page window holding `address`: its start and size.
pub fn window(address: u64) -> Option<(u64, u64)> {
    let guard = PAGES.lock();
    let (&start, &size) = guard.as_ref()?.windows.range(..=address).next_back()?;
    (address < start + size).then_some((start, size))
}

/// Forgets the page window at `address` (its pages unmapped): None when there is none, else whether its address
/// space is freed too (a CPU window outside a container: our placeholders); the caller frees the others'.
pub fn release_window(address: u64) -> Option<bool> {
    let size = PAGES.lock().as_mut().and_then(|p| p.windows.remove(&address))?;
    unmap(address, size / TILE);
    let cpu = views::cpu(address);
    views::forget(address);
    if cpu && container(address).is_none() {
        views::release(address, size);
        return Some(true);
    }
    Some(false)
}

/// Maps `numbers` at consecutive 64 KiB addresses from `address`; false (nothing changed) if any number is
/// not a page of ours or the address is not 64 KiB aligned.
pub fn map(address: u64, numbers: &[u64]) -> bool {
    let addresses: Vec<u64> = (0..numbers.len() as u64).map(|k| address + k * TILE).collect();
    scatter(&addresses, numbers)
}

/// Maps page `numbers[k]` at `addresses[k]`.
pub fn scatter(addresses: &[u64], numbers: &[u64]) -> bool {
    scatter_on(None, addresses, numbers)
}

/// As `scatter`, the GPU's side on `queue` when given (see `windows::map_on`). A page mapped where no texture
/// is, and kept out of video memory, moves back there first when there is room (not when mapped through a
/// queue: a mapping of it queued before may not have happened yet).
pub fn scatter_on(queue: Option<&ID3D12CommandQueue>, addresses: &[u64], numbers: &[u64]) -> bool {
    let bare: Vec<bool> = match TEXTURE_AT.get() {
        Some(test) if moving() && queue.is_none() => addresses.iter().map(|&a| !test(a, TILE)).collect(),
        _ => vec![false; addresses.len()],
    };
    // Runs of consecutive addresses on consecutive tiles of one heap: (address, tiles, heap, first tile).
    let mut runs: Vec<(u64, u64, u32, u32)> = Vec::new();
    let heaps: Vec<ID3D12Heap>;
    {
        let mut guard = PAGES.lock();
        let Some(p) = guard.as_mut() else { return false };
        let mut pages = Vec::with_capacity(numbers.len());
        for (&a, &n) in addresses.iter().zip(numbers) {
            match index(p, n) {
                Some(i) if a % TILE == 0 => pages.push((a, i)),
                _ => {
                    log::line(&format!("memory: page {n:#x} at {a:#x} refused (not one of ours, or not 64 KiB aligned)"));
                    return false;
                }
            }
        }
        let budget = base::gpu::video_memory().map(|(_, b)| b);
        for (&(_, i), &bare) in pages.iter().zip(&bare) {
            if bare && p.store_of(i) != Store::Video && !recently_queued(p, i) {
                if p.video_room(budget) && p.relocate(i, Store::Video) {
                    p.counts.promoted += 1;
                    tally("promoted", p.counts.promoted, &format!("page {i} mapped where no texture is: back in video memory"));
                } else {
                    p.counts.no_room += 1;
                }
            }
        }
        for (a, i) in pages {
            if let Some(old) = p.mapped.insert(a / TILE, i) {
                forget(p, old, a / TILE);
            }
            p.places.entry(i).or_default().push(a / TILE);
            if queue.is_some() {
                p.queued.insert(i, Instant::now());
            }
            let Tile { heap, tile } = p.backing[i as usize];
            match runs.last_mut() {
                Some((start, tiles, h, first)) if *h == heap && *start + *tiles * TILE == a && *first as u64 + *tiles == tile as u64 => *tiles += 1,
                _ => runs.push((a, 1, heap, tile)),
            }
        }
        heaps = p.heaps.iter().map(|h| h.heap.clone()).collect();
    }
    for (&a, &n) in addresses.iter().zip(numbers) {
        if views::cpu(a) {
            views::map(a, (n / STEP) as u32);
        }
    }
    runs.into_iter().all(|(a, tiles, heap, first)| win::map_on(queue, a, tiles * TILE, Some((&heaps[heap as usize], first))))
}

fn recently_queued(p: &mut Pages, page: u32) -> bool {
    match p.queued.get(&page) {
        Some(at) if at.elapsed() < SETTLE => true,
        Some(_) => {
            p.queued.remove(&page);
            false
        }
        None => false,
    }
}

/// Logs a count at 1, 2, 4, 8, ...: what it counts, and the latest case.
fn tally(what: &str, n: u64, case: &str) {
    if n.is_power_of_two() {
        log::line(&format!("memory: {n} pages {what} (latest: {case})"));
    }
}

/// A texture was made over `[address, address + size)`: the pages there whose every place is under a texture
/// move to CPU cached system memory (the GPU samples the PC texture; the runtime reads these on the CPU).
pub fn textures_made(address: u64, size: u64) {
    if !moving() || size == 0 {
        return;
    }
    let Some(test) = TEXTURE_AT.get() else { return };
    let candidates: Vec<(u32, Vec<u64>)> = {
        let guard = PAGES.lock();
        let Some(p) = guard.as_ref() else { return };
        let mut seen = std::collections::HashSet::new();
        (address / TILE..(address + size).div_ceil(TILE))
            .filter_map(|t| p.mapped.get(&t).copied())
            .filter(|&i| seen.insert(i) && p.store_of(i) != Store::Readable)
            .map(|i| (i, p.places.get(&i).cloned().unwrap_or_default()))
            .collect()
    };
    if candidates.is_empty() {
        return;
    }
    let under: Vec<(u32, bool)> = candidates.iter().map(|(i, places)| (*i, places.iter().all(|&t| test(t * TILE, TILE)))).collect();
    let mut guard = PAGES.lock();
    let Some(p) = guard.as_mut() else { return };
    if let Some((&start, &n)) = p.windows.range(..=address).next_back().filter(|(s, n)| address < **s + **n)
        && p.texture_windows.insert(start, n).is_none()
    {
        log::line(&format!("memory: page window {n:#x} bytes at {start:#x} holds textures"));
    }
    for (i, all_textures) in under {
        if !all_textures {
            p.counts.kept_shared += 1;
            tally("kept where they were (also mapped where no texture is)", p.counts.kept_shared, &format!("page {i} under a texture at {address:#x}"));
            continue;
        }
        if recently_queued(p, i) {
            p.counts.kept_queued += 1;
            tally("kept where they were (mapped through a queue just now)", p.counts.kept_queued, &format!("page {i} under a texture at {address:#x}"));
            continue;
        }
        let from = p.store_of(i);
        if p.relocate(i, Store::Readable) {
            p.counts.demoted += 1;
            tally("moved to CPU cached system memory", p.counts.demoted, &format!("page {i} from {from:?} memory, under a texture at {address:#x}"));
        }
    }
}

/// Unmaps `count` pages from `address`.
pub fn unmap(address: u64, count: u64) -> bool {
    unmap_on(None, address, count)
}

/// As `unmap`, the GPU's side on `queue` when given (see `windows::map_on`).
pub fn unmap_on(queue: Option<&ID3D12CommandQueue>, address: u64, count: u64) -> bool {
    if let Some(p) = PAGES.lock().as_mut() {
        for k in 0..count {
            let t = address / TILE + k;
            if let Some(i) = p.mapped.remove(&t) {
                forget(p, i, t);
            }
        }
    }
    let first = address - address % TILE;
    if views::cpu(first) {
        for k in 0..count {
            views::unmap(first + k * TILE);
        }
    }
    win::map_on(queue, address - address % TILE, count * TILE, None)
}

fn forget(p: &mut Pages, page: u32, tile: u64) {
    if let Some(v) = p.places.get_mut(&page) {
        v.retain(|&t| t != tile);
        if v.is_empty() {
            p.places.remove(&page);
        }
    }
}

/// The addresses page `number` is mapped at (64 KiB tiles).
pub fn places(number: u64) -> Vec<u64> {
    let guard = PAGES.lock();
    let Some(p) = guard.as_ref() else { return Vec::new() };
    index(p, number).and_then(|i| p.places.get(&i)).map_or_else(Vec::new, |v| v.iter().map(|t| t * TILE).collect())
}

/// The other addresses `[address, address + size)` is mapped at: for each other place its first page is mapped,
/// that place's address and how many bytes from it map the same pages in the same order.
pub fn aliases(address: u64, size: u64) -> Vec<(u64, u64)> {
    let guard = PAGES.lock();
    let Some(p) = guard.as_ref() else { return Vec::new() };
    let first = address / TILE;
    let Some(places) = p.mapped.get(&first).and_then(|page| p.places.get(page)) else { return Vec::new() };
    let tiles = (address + size.max(1)).div_ceil(TILE) - first;
    places
        .iter()
        .filter(|&&t| t != first)
        .map(|&t| {
            let same = 1 + (1..tiles).take_while(|&k| p.mapped.get(&(first + k)).is_some_and(|i| p.mapped.get(&(t + k)) == Some(i))).count() as u64;
            (t * TILE + address % TILE, size.min(same * TILE - address % TILE))
        })
        .collect()
}

/// Where the CPU sees `[address, address + size)` of a page window in one piece: `address` itself in a window
/// the CPU may touch, else a place in such a window with the same pages mapped in the same order.
pub fn cpu_view(address: u64, size: u64) -> Option<u64> {
    window(address)?;
    if views::cpu(address) {
        return Some(address);
    }
    aliases(address, size).into_iter().find(|&(a, n)| n >= size && views::cpu(a)).map(|(a, _)| a)
}

/// The page mapped at `address`, if any.
pub fn number_at(address: u64) -> Option<u64> {
    PAGES.lock().as_ref()?.mapped.get(&(address / TILE)).map(|&i| i as u64 * STEP)
}

/// A CPU pointer to physical page `number`'s first byte, for reading (pages move: write with `write`).
pub fn pointer(number: u64) -> Option<u64> {
    let i = index(PAGES.lock().as_ref()?, number)?;
    views::settle(i);
    cpu(i).map(|p| p as u64)
}

/// Writes `bytes` into physical page `number` from byte `offset`, then marks its RAM copy out of date. False
/// when it is not a page of ours or the bytes pass its end.
pub fn write(number: u64, offset: u64, bytes: &[u8]) -> bool {
    let Some(i) = PAGES.lock().as_ref().and_then(|p| index(p, number)) else { return false };
    if offset + bytes.len() as u64 > TILE {
        return false;
    }
    views::settle(i);
    {
        let _held = writing(i);
        let Some(p) = cpu(i) else { return false };
        // SAFETY: inside the page's tile, held still while written.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(offset as usize), bytes.len()) };
    }
    views::changed(i);
    true
}

/// Writes `n` bytes (from `src`, or `value` repeated) at `address` of a page window, through the pages mapped
/// there, and marks their RAM copies out of date. False when a page is missing (its part is not written).
pub fn store_at(address: u64, src: Option<&[u8]>, value: u8, n: usize) -> bool {
    let mut done = 0usize;
    let mut all = true;
    while done < n {
        let a = address + done as u64;
        let k = ((TILE - a % TILE) as usize).min(n - done);
        match PAGES.lock().as_ref().and_then(|p| p.mapped.get(&(a / TILE)).copied()) {
            Some(i) => {
                views::settle(i);
                {
                    let _held = writing(i);
                    if let Some(p) = cpu(i) {
                        // SAFETY: inside the page's tile, held still while written.
                        unsafe {
                            let to = p.add((a % TILE) as usize);
                            match src {
                                Some(s) => std::ptr::copy_nonoverlapping(s[done..].as_ptr(), to, k),
                                None => std::ptr::write_bytes(to, value, k),
                            }
                        }
                    }
                }
                views::changed(i);
            }
            None => all = false,
        }
        done += k;
    }
    all
}

/// A CPU pointer to the byte at `address` when a page is mapped there, for reading (pages move: write with
/// `store_at`).
pub fn resolve(address: u64) -> Option<u64> {
    let i = *PAGES.lock().as_ref()?.mapped.get(&(address / TILE))?;
    views::settle(i);
    cpu(i).map(|p| p as u64 + address % TILE)
}

/// We wrote physical page `number`: its RAM copy is out of date.
pub fn wrote_page(number: u64) {
    let i = PAGES.lock().as_ref().and_then(|p| index(p, number));
    if let Some(i) = i {
        views::changed(i);
    }
}

/// `[address, address + size)` of a page window was written (by the GPU, or by us): the pages' RAM copies are
/// out of date. A page moved shortly before may have been written in the tile it left: counted, and logged.
pub fn wrote(address: u64, size: u64) {
    let pages: Vec<u32> = {
        let mut guard = PAGES.lock();
        let Some(p) = guard.as_mut() else { return };
        let pages: Vec<u32> = (address / TILE..(address + size.max(1)).div_ceil(TILE)).filter_map(|t| p.mapped.get(&t).copied()).collect();
        let late = pages.iter().filter(|i| p.moved.get(i).is_some_and(|at| at.elapsed() < SETTLE)).count() as u64;
        if late > 0 {
            p.counts.gpu_writes_after_move += late;
            tally("written soon after a move (the write may have gone to the tile they left)", p.counts.gpu_writes_after_move, &format!("{size:#x} bytes at {address:#x}"));
        }
        p.moved.retain(|_, at| at.elapsed() < SETTLE);
        pages
    };
    for i in pages {
        views::changed(i);
    }
}

/// The stores for the frame rate line: MiB of pages in each, moves so far.
pub fn summary() -> String {
    let guard = PAGES.lock();
    let Some(p) = guard.as_ref() else { return String::new() };
    let mib = |s: Store| (p.used[s.index()] * TILE) >> 20;
    let c = &p.counts;
    format!(
        "pages {} MiB video, {} MiB system, {} MiB CPU cached ({} moved there, {} back, kept: {} shared, {} queued, {} no room; {} late writes)",
        mib(Store::Video),
        mib(Store::System),
        mib(Store::Readable),
        c.demoted,
        c.promoted,
        c.kept_shared,
        c.kept_queued,
        c.no_room,
        c.gpu_writes_after_move
    )
}

/// The store page `number` is in (tests).
pub fn store_of(number: u64) -> Option<Store> {
    let guard = PAGES.lock();
    let p = guard.as_ref()?;
    index(p, number).map(|i| p.store_of(i))
}

/// Moves page `number` to `to` (tests).
pub fn relocate(number: u64, to: Store) -> bool {
    let mut guard = PAGES.lock();
    let Some(p) = guard.as_mut() else { return false };
    index(p, number).is_some_and(|i| p.relocate(i, to))
}
