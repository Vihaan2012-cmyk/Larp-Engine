//! Physical pages: 64 KiB tiles of video memory heaps (chunks of `CHUNK` pages), numbered as the console numbers
//! them, in 4 KiB frames (steps of 16: the game rounds page numbers down to a multiple of 16). Mapping pages at
//! an address maps that address's window tiles to them, so the GPU reads them there. The address ranges the
//! game maps pages into (its page windows) are reserved with no CPU access: our own writes into mapped pages
//! (DirectStorage, movies) go through `resolve`.

use std::collections::{BTreeMap, HashMap};

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Heap, ID3D12Resource};

use base::log;
use base::sync::Lock;

use crate::regions::{self, Kind};
use crate::views;
use crate::windows::{self as win, TILE};

/// Pages a chunk holds (64 MiB).
const CHUNK: u32 = views::CHUNK;
/// Page numbers step by this many 4 KiB frames.
const STEP: u64 = 16;

struct Chunk {
    heap: ID3D12Heap,
    _buffer: ID3D12Resource,
    address: u64,
}

#[derive(Default)]
struct Pages {
    chunks: Vec<Chunk>,
    free: Vec<u32>,
    /// Page by mapped 64 KiB address.
    mapped: HashMap<u64, u32>,
    /// Mapped 64 KiB addresses by page (a page may be mapped at several).
    places: HashMap<u32, Vec<u64>>,
    /// Page windows: start → size.
    windows: BTreeMap<u64, u64>,
    /// Address space the game reserved to place page windows in: start and size.
    containers: BTreeMap<u64, u64>,
}

// SAFETY: D3D12 objects are free-threaded; the pages are behind a lock.
unsafe impl Send for Pages {}

static PAGES: Lock<Option<Pages>> = Lock::new(None);

fn grow(p: &mut Pages) -> bool {
    let first = p.chunks.len() as u32 * CHUNK;
    for kind in [Kind::Video, Kind::System] {
        match regions::heap(CHUNK as u64 * TILE, kind) {
            Ok((heap, buffer, address)) => {
                p.chunks.push(Chunk { heap, _buffer: buffer, address });
                views::chunk(address);
                p.free.extend((first..first + CHUNK).rev());
                log::line(&format!("memory: physical pages {first}..{} in {kind:?} memory", first + CHUNK));
                return true;
            }
            Err(e) => log::line(&format!("memory: {CHUNK} physical pages of {kind:?} memory refused: {e}")),
        }
    }
    false
}

/// `count` free pages' numbers, or None (and nothing taken) when memory ran out.
pub fn allocate(count: usize) -> Option<Vec<u64>> {
    let mut guard = PAGES.lock();
    let p = guard.get_or_insert_with(Pages::default);
    while p.free.len() < count {
        if !grow(p) {
            return None;
        }
    }
    let at = p.free.len() - count;
    Some(p.free.drain(at..).rev().map(|i| i as u64 * STEP).collect())
}

fn index(p: &Pages, number: u64) -> Option<u32> {
    let i = number / STEP;
    (number % STEP == 0 && i < (p.chunks.len() as u64 * CHUNK as u64)).then_some(i as u32)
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

/// Reserves a page window: `size` bytes of address space at `base` or anywhere (0). At a `base` inside a
/// container the address space is already reserved: the window is only recorded. A window the CPU may touch
/// (`cpu`) shows its pages from RAM copies (`views`); the others are for the GPU only (no CPU access).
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

/// As `scatter`, the GPU's side on `queue` when given (see `windows::map_on`).
pub fn scatter_on(queue: Option<&ID3D12CommandQueue>, addresses: &[u64], numbers: &[u64]) -> bool {
    // Runs of consecutive addresses on consecutive tiles of one chunk: (address, tiles, chunk, first tile).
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
        for (a, i) in pages {
            if let Some(old) = p.mapped.insert(a / TILE, i) {
                forget(p, old, a / TILE);
            }
            p.places.entry(i).or_default().push(a / TILE);
            let (chunk, tile) = (i / CHUNK, i % CHUNK);
            match runs.last_mut() {
                Some((start, tiles, c, first)) if *c == chunk && *start + *tiles * TILE == a && *first as u64 + *tiles == tile as u64 => *tiles += 1,
                _ => runs.push((a, 1, chunk, tile)),
            }
        }
        heaps = p.chunks.iter().map(|c| c.heap.clone()).collect();
    }
    for (&a, &n) in addresses.iter().zip(numbers) {
        if views::cpu(a) {
            views::map(a, (n / STEP) as u32);
        }
    }
    runs.into_iter().all(|(a, tiles, chunk, first)| win::map_on(queue, a, tiles * TILE, Some((&heaps[chunk as usize], first))))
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

/// A CPU pointer to physical page `number`'s first byte in video memory (DirectStorage reads and writes pages
/// by number; after a write, `wrote_page`).
pub fn pointer(number: u64) -> Option<u64> {
    let (i, at) = {
        let guard = PAGES.lock();
        let p = guard.as_ref()?;
        let i = index(p, number)?;
        let chunk = p.chunks.get((i / CHUNK) as usize)?;
        (i, chunk.address + (i % CHUNK) as u64 * TILE)
    };
    views::settle(i);
    Some(at)
}

/// A CPU pointer to the byte at `address` in video memory when a page is mapped there (after a write,
/// `wrote`).
pub fn resolve(address: u64) -> Option<u64> {
    let (i, at) = {
        let guard = PAGES.lock();
        let p = guard.as_ref()?;
        let &i = p.mapped.get(&(address / TILE))?;
        let chunk = p.chunks.get((i / CHUNK) as usize)?;
        (i, chunk.address + (i % CHUNK) as u64 * TILE + address % TILE)
    };
    views::settle(i);
    Some(at)
}

/// We wrote physical page `number` in video memory: its RAM copy is out of date.
pub fn wrote_page(number: u64) {
    let i = PAGES.lock().as_ref().and_then(|p| index(p, number));
    if let Some(i) = i {
        views::changed(i);
    }
}

/// We wrote `[address, address + size)` of a page window in video memory: the pages' RAM copies are out of date.
pub fn wrote(address: u64, size: u64) {
    let pages: Vec<u32> = {
        let guard = PAGES.lock();
        let Some(p) = guard.as_ref() else { return };
        (address / TILE..(address + size.max(1)).div_ceil(TILE)).filter_map(|t| p.mapped.get(&t).copied()).collect()
    };
    for i in pages {
        views::changed(i);
    }
}
