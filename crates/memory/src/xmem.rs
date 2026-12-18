//! `xmem.dll`, the PC way:
//! - plain allocations: the Windows heap, or `VirtualAlloc` for large pages and non-heap memory types;
//! - committed graphics memory: a region (`regions`): video memory at an address that is its own GPU address;
//! - address space reserved for physical pages: a page window (`pages`), filled by `XMemMapPhysicalPages`;
//! - physical pages: tiles of video memory.
//!
//! The game frees what XMemVirtualAlloc gave with `VirtualFree`: that import is hooked so regions and page
//! windows are freed our way.

use std::ffi::c_void;

use base::{guard, hooks, log};

use crate::{pages, regions};

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;
const MEM_PRESERVE_PLACEHOLDER: u32 = 0x2;
const MEM_RESET: u32 = 0x8_0000;
const MEM_TOP_DOWN: u32 = 0x10_0000;
const MEM_PHYSICAL: u32 = 0x40_0000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOMBINE: u32 = 0x400;
const PAGE_GRAPHICS_NOCACHE: u32 = 0x4_0000;

const XMEM_GRAPHICS: u64 = 3;
const XMEM_GRAPHICS_32BIT_ADDRESS: u64 = 7;
const PAGE_SIZE_4K: u64 = 0;

/// Low graphics allocations' sizes, for their release.
static LOW_SIZES: base::sync::Lock<std::collections::BTreeMap<u64, u64>> = base::sync::Lock::new(std::collections::BTreeMap::new());
const MEMORY_TYPE_HEAP: u64 = 0;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
}

unsafe extern "C" {
    fn _aligned_malloc(size: usize, alignment: usize) -> *mut c_void;
    fn _aligned_free(p: *mut c_void);
}

/// `XALLOC_ATTRIBUTES`: object type 14 bits, page size 2, allocator 8, alignment 5, memory type 4.
struct Attributes(u64);

impl Attributes {
    fn page_size(&self) -> u64 {
        self.0 >> 14 & 3
    }

    fn alignment(&self) -> usize {
        match self.0 >> 24 & 0x1F {
            a @ 4..=30 => 1 << a,
            _ => 16,
        }
    }

    fn memory_type(&self) -> u64 {
        self.0 >> 29 & 0xF
    }

    /// Whole pages from `VirtualAlloc` (large pages or graphics memory), else the heap.
    fn pages(&self) -> bool {
        self.page_size() != PAGE_SIZE_4K || self.memory_type() != MEMORY_TYPE_HEAP
    }
}

fn allocate(size: usize, attributes: u64) -> *mut c_void {
    let a = Attributes(attributes);
    if a.pages() {
        // SAFETY: fresh committed memory.
        return unsafe { VirtualAlloc(std::ptr::null_mut(), size.max(1), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    }
    // SAFETY: an aligned heap block, freed by `free` with the same attributes.
    unsafe { _aligned_malloc(size.max(1), a.alignment()) }
}

fn free(p: *mut c_void, attributes: u64) {
    if p.is_null() {
        return;
    }
    // SAFETY: `p` came from `allocate` with these attributes, which pick the same path.
    unsafe {
        if Attributes(attributes).pages() {
            VirtualFree(p, 0, MEM_RELEASE);
        } else {
            _aligned_free(p);
        }
    }
}

#[unsafe(export_name = "XMemAlloc")]
extern "system" fn alloc(size: usize, attributes: u64) -> *mut c_void {
    guard("XMemAlloc", std::ptr::null_mut(), || allocate(size, attributes))
}

#[unsafe(export_name = "XMemAllocDefault")]
extern "system" fn alloc_default(size: usize, attributes: u64) -> *mut c_void {
    guard("XMemAllocDefault", std::ptr::null_mut(), || allocate(size, attributes))
}

#[unsafe(export_name = "XMemFree")]
extern "system" fn xfree(p: *mut c_void, attributes: u64) {
    guard("XMemFree", (), || free(p, attributes))
}

#[unsafe(export_name = "XMemFreeDefault")]
extern "system" fn free_default(p: *mut c_void, attributes: u64) {
    guard("XMemFreeDefault", (), || free(p, attributes))
}

fn plain(base: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void {
    let kind = kind & (MEM_COMMIT | MEM_RESERVE | MEM_RESET | MEM_TOP_DOWN);
    let protect = match protect & 0xFF {
        0 => PAGE_READWRITE,
        p => p,
    };
    // SAFETY: the game's own request, without the console-only page size and cache flags.
    unsafe { VirtualAlloc(base, size, kind, protect) }
}

fn virtual_alloc_inner(base: *mut c_void, size: usize, kind: u32, flags: u64, protect: u32) -> *mut c_void {
    let graphics = flags & XMEM_GRAPHICS == XMEM_GRAPHICS;
    let what = format!("{size:#x} bytes at {base:?}, type {kind:#x}, flags {flags:#x}, protect {protect:#x}");
    if kind & MEM_PHYSICAL != 0 && kind & MEM_RESERVE != 0 && kind & MEM_COMMIT == 0 {
        log::line(&format!("xmem: page window: {what}, from {}", base::place::here(4)));
        let cpu = !matches!(protect & 0xFF, 0 | PAGE_NOACCESS);
        return pages::reserve(base as u64, size as u64, cpu) as *mut c_void;
    }
    if !graphics {
        return plain(base, size, kind, protect);
    }
    if flags & XMEM_GRAPHICS_32BIT_ADDRESS == XMEM_GRAPHICS_32BIT_ADDRESS {
        if !base.is_null() && crate::low::contains(base as u64) {
            return base;
        }
        if base.is_null() && kind & MEM_COMMIT == 0 {
            return match crate::low::reserve(size as u64) {
                Some(at) => {
                    log::line(&format!("xmem: low address space: {what} -> {at:#x}, from {}", base::place::here(6)));
                    at as *mut c_void
                }
                None => {
                    log::line(&format!("xmem: no low address space left for {what}"));
                    std::ptr::null_mut()
                }
            };
        }
        return match crate::low::take(size as u64) {
            Some(at) => {
                log::line(&format!("xmem: low graphics memory: {what} -> {at:#x}"));
                LOW_SIZES.lock().insert(at, size as u64);
                at as *mut c_void
            }
            None => {
                log::line(&format!("xmem: no low graphics memory left for {what}"));
                std::ptr::null_mut()
            }
        };
    }
    if !base.is_null() {
        if let Some((start, length)) = regions::find(base as u64)
            && base as u64 + size as u64 <= start + length
        {
            return base;
        }
        log::line(&format!("xmem: graphics memory at a chosen address cannot be video memory: {what} (plain memory, the GPU will not see it)"));
        return plain(base, size, kind, protect);
    }
    if kind & MEM_COMMIT == 0 {
        log::line(&format!("xmem: graphics address space reserved before use: {what} (made video memory now)"));
    }
    let cached = protect & (PAGE_WRITECOMBINE | PAGE_GRAPHICS_NOCACHE) == 0;
    let made = if cached { regions::commit_cached(size as u64, &what) } else { regions::commit(size as u64, &what) };
    match made {
        Some(address) => address as *mut c_void,
        None => {
            log::line(&format!("xmem: no video or system memory for {what}: plain memory, the GPU will not see it"));
            plain(base, size, kind | MEM_COMMIT | MEM_RESERVE, protect)
        }
    }
}

#[unsafe(export_name = "XMemVirtualAlloc")]
extern "system" fn virtual_alloc(base: *mut c_void, size: usize, kind: u32, flags: u64, protect: u32) -> *mut c_void {
    guard("XMemVirtualAlloc", std::ptr::null_mut(), || virtual_alloc_inner(base, size, kind, flags, protect))
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadFile(file: *mut c_void, buffer: *mut c_void, size: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
}

/// `ReadFile` as the game calls it: the buffer is made writable first where it is a RAM copy of physical pages
/// and kept so until the read is done (Windows would fail the read there instead of faulting into our handler).
extern "system" fn read_file(file: *mut c_void, buffer: *mut c_void, size: u32, read: *mut u32, overlapped: *mut c_void) -> i32 {
    let pinned = base::error::kept(|| crate::views::pin(buffer as u64, size as u64));
    // SAFETY: Windows' own call with the game's arguments.
    let done = unsafe { ReadFile(file, buffer, size, read, overlapped) };
    let e = base::error::get();
    base::error::kept(|| {
        if done == 0 && e != 997 && e != 38 && log::once(&format!("read failed {e}"), &format!("files: a ReadFile of {size} bytes into {buffer:p} failed: error {e}")) {
            log::line(&format!("files: that buffer ({} pages held open): {}", pinned.len(), crate::views::describe(buffer as u64, size as u64)));
        }
        drop(pinned);
    });
    done
}

/// `VirtualFree` as the game calls it: our regions and page windows are freed our way.
extern "system" fn virtual_free(address: *mut c_void, size: usize, kind: u32) -> i32 {
    guard("VirtualFree", 0, || {
        let a = address as u64;
        if crate::low::contains(a) {
            if kind & MEM_RELEASE != 0 {
                LOW_SIZES.lock().remove(&a).map(|n| crate::low::give(a, n));
            }
            return 1;
        }
        if regions::find(a).is_some() {
            if kind & MEM_RELEASE != 0 {
                return regions::release(a) as i32;
            }
            // Decommitting video memory changes nothing the game can rely on: it stays as it was.
            return (kind & MEM_DECOMMIT != 0) as i32;
        }
        if pages::window(a).is_some() {
            if kind & MEM_RELEASE != 0 {
                if pages::release_window(a) == Some(true) || pages::container(a).is_some() {
                    return 1;
                }
            } else {
                pages::unmap(a, (size as u64).div_ceil(crate::windows::TILE));
                return 1;
            }
        }
        if let Some((start, _)) = pages::container(a) {
            // The game splits and joins its reserved space as placeholders to put page windows in: ours is one
            // plain reservation, and page windows are placed in it as they come.
            if kind & (MEM_PRESERVE_PLACEHOLDER | MEM_COALESCE_PLACEHOLDERS) != 0 || start != a {
                return 1;
            }
            if kind & MEM_RELEASE != 0 {
                return pages::release_container(a) as i32;
            }
        }
        // SAFETY: Windows' own call with the game's arguments.
        unsafe { VirtualFree(address, size, kind) }
    })
}

/// `XMEM_WORKING_SET_STATISTICS`, filled with a Series X title's budget.
#[repr(C)]
struct WorkingSet {
    game_limit: usize,
    game_used: usize,
    tools_limit: usize,
    tools_used: usize,
    stack_used: u32,
    physical_pages: u32,
    optimal_limit: usize,
    optimal_used: usize,
    tools_optimal_limit: usize,
    tools_optimal_used: usize,
    kernel_pool_used: u32,
    kernel_pool_limit: u32,
    direct_storage_used: u32,
    frame_preserve: u32,
    game_used_peak: usize,
    gpu_page_table: u32,
    cpu_page_table: u32,
    reserved: [usize; 2],
}

#[unsafe(export_name = "XMemGetWorkingSetStatistics")]
extern "system" fn working_set(_flags: u32, out: *mut WorkingSet) -> i32 {
    guard("XMemGetWorkingSetStatistics", 0, || {
        // SAFETY: the game passes its statistics structure.
        let Some(s) = (unsafe { out.as_mut() }) else { return 0 };
        // SAFETY: plain data; zero is a valid value for every field.
        *s = unsafe { std::mem::zeroed() };
        s.game_limit = 13_824 << 20;
        s.optimal_limit = 10 << 30;
        s.kernel_pool_limit = 64 << 20;
        1
    })
}

#[unsafe(export_name = "XMemIsToolsMemAvailable")]
extern "system" fn tools_memory() -> i32 {
    0
}

#[unsafe(export_name = "XMemTransferMemory")]
extern "system" fn transfer(_kind: u32, _size: usize) -> i32 {
    1
}

/// The game's page array of `count` entries (None if it passed none).
///
/// # Safety
/// `pages` must be null or point at `count` readable entries.
unsafe fn numbers<'a>(pages: *const usize, count: usize) -> Option<&'a [usize]> {
    // SAFETY: as the caller promises.
    (!pages.is_null() && count < 1 << 28).then(|| unsafe { std::slice::from_raw_parts(pages, count) })
}

#[unsafe(export_name = "XMemAllocatePhysicalPages")]
extern "system" fn allocate_physical(flags: u64, count: *mut usize, out: *mut usize) -> i32 {
    guard("XMemAllocatePhysicalPages", 0, || {
        // SAFETY: the game's count, then room for that many page numbers.
        unsafe {
            let Some(n) = count.as_ref().copied() else { return 0 };
            if out.is_null() || n >= 1 << 28 {
                return 0;
            }
            match pages::allocate(n) {
                Some(got) => {
                    std::ptr::copy_nonoverlapping(got.as_ptr() as *const usize, out, n);
                    1
                }
                None => {
                    log::line(&format!("xmem: {n} physical pages (flags {flags:#x}) refused: out of memory"));
                    *count = 0;
                    0
                }
            }
        }
    })
}

#[unsafe(export_name = "XMemFreePhysicalPages")]
extern "system" fn free_physical(count: usize, list: *const usize) -> i32 {
    guard("XMemFreePhysicalPages", 0, || {
        // SAFETY: the game's page array.
        let Some(list) = (unsafe { numbers(list, count) }) else { return 0 };
        pages::free(&list.iter().map(|&n| n as u64).collect::<Vec<_>>()) as i32
    })
}

#[unsafe(export_name = "XMemMapPhysicalPages")]
extern "system" fn map_physical(address: *mut c_void, count: usize, list: *const usize) -> *mut c_void {
    guard("XMemMapPhysicalPages", std::ptr::null_mut(), || {
        let a = address as u64;
        // SAFETY: the game's page array (none: unmap).
        let ok = match unsafe { numbers(list, count) } {
            Some(list) => pages::map(a, &list.iter().map(|&n| n as u64).collect::<Vec<_>>()),
            None => pages::unmap(a, count as u64),
        };
        if ok { address } else { std::ptr::null_mut() }
    })
}

#[unsafe(export_name = "XMemMapPhysicalPagesScatter")]
extern "system" fn map_physical_scatter(addresses: *const *mut c_void, count: usize, list: *const usize) -> i32 {
    guard("XMemMapPhysicalPagesScatter", 0, || {
        // SAFETY: the game's address array.
        let Some(at) = (unsafe { numbers(addresses as *const usize, count) }) else { return 0 };
        let at: Vec<u64> = at.iter().map(|&a| a as u64).collect();
        // SAFETY: the game's page array (none: unmap).
        match unsafe { numbers(list, count) } {
            Some(list) => pages::scatter(&at, &list.iter().map(|&n| n as u64).collect::<Vec<_>>()) as i32,
            None => at.iter().all(|&a| pages::unmap(a, 1)) as i32,
        }
    })
}

pub fn install() {
    hooks::import("VirtualFree", virtual_free as *const () as usize);
    hooks::import("ReadFile", read_file as *const () as usize);
}
