//! The GPU's view of console addresses. Console address `va` is byte `va & 0xFFFF_FFFF` of window `va >> 32`:
//! a 4 GiB reserved D3D12 buffer whose 64 KiB tiles are mapped to the video memory behind the address (a
//! region's heap, or a physical page). Unmapped tiles read zero. Every compiled program reaches memory this
//! way (`shader_compiler::emit::abi`: window `k` is the raw view at heap index `MEMORY_BASE + k`), and so does
//! the runtime for vertex, index and indirect data and for copies.
//!
//! Each window's raw view is kept in a CPU-side descriptor heap (`views`, one slot per window); graphics
//! copies them into its shader-visible heap when `generation` changes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use base::sync::Lock;
use base::{gpu::gpu, log};

pub const TILE: u64 = 64 << 10;
pub const SHIFT: u32 = 32;
pub const SIZE: u64 = 1 << SHIFT;
/// Windows of the 44-bit address space a process has.
pub const COUNT: u32 = 1 << (44 - SHIFT);

struct State {
    windows: HashMap<u32, ID3D12Resource>,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
    views: ID3D12DescriptorHeap,
}

// SAFETY: D3D12 objects are free-threaded; the state is behind a mutex.
unsafe impl Send for State {}

static GENERATION: AtomicU64 = AtomicU64::new(0);

fn make() -> windows::core::Result<State> {
    let d = &gpu().ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?.device;
    // SAFETY: plain D3D12 creation calls.
    unsafe {
        let queue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() })?;
        let fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let views: ID3D12DescriptorHeap = d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: COUNT, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE, NodeMask: 0 })?;
        let start = views.GetCPUDescriptorHandleForHeapStart();
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        for k in 0..COUNT as usize {
            d.CreateUnorderedAccessView(None, None, Some(&raw_view()), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + k * step });
        }
        Ok(State { windows: HashMap::new(), queue, fence, value: 0, views })
    }
}

/// The windows' state, or None when there is no GPU (graphics memory is then plain memory, see `regions`).
fn state() -> Option<&'static Lock<State>> {
    static S: OnceLock<Option<Lock<State>>> = OnceLock::new();
    S.get_or_init(|| match make() {
        Ok(s) => Some(Lock::new(s)),
        Err(e) => {
            log::line(&format!("memory: no memory windows: {e}"));
            None
        }
    })
    .as_ref()
}

fn raw_view() -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (SIZE / 4) as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW } },
    }
}

fn window(s: &mut State, k: u32) -> Option<ID3D12Resource> {
    if let Some(w) = s.windows.get(&k) {
        return Some(w.clone());
    }
    let d = &gpu()?.device;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: SIZE,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut w: Option<ID3D12Resource> = None;
    // SAFETY: a reserved buffer, and its raw view in the window's slot.
    unsafe {
        if let Err(e) = d.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut w) {
            log::once(&format!("window {k}"), &format!("memory: window {k:#x} refused: {e}"));
            return None;
        }
        let w = w.as_ref()?;
        let _ = w.SetName(&windows::core::HSTRING::from(format!("window {k:#x}")));
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let slot = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: s.views.GetCPUDescriptorHandleForHeapStart().ptr + k as usize * step };
        d.CreateUnorderedAccessView(w, None, Some(&raw_view()), slot);
    }
    let w = w?;
    s.windows.insert(k, w.clone());
    GENERATION.fetch_add(1, Ordering::Release);
    log::line(&format!("memory: window {k:#x} ({:#x}..{:#x})", (k as u64) << SHIFT, ((k as u64) + 1) << SHIFT));
    Some(w)
}

/// Where the tiles of `[va, va + size)` come from: a heap and its first tile, or nothing (unmapped).
pub type Source<'a> = Option<(&'a ID3D12Heap, u32)>;

/// How long a mapping may take before we go on without waiting (a hung GPU must not hang the game here).
const MAP_WAIT_MS: u32 = 10_000;

/// Maps the tiles of `[va, va + size)` (64 KiB aligned) to `source`'s consecutive tiles, and waits until the
/// GPU has the mapping; false when it could not be made.
pub fn map(va: u64, size: u64, source: Source) -> bool {
    map_on(None, va, size, source)
}

/// As `map`, on `queue` when given: the mapping then takes effect in order with that queue's work, as the
/// console's queue-side page mappings do, and nothing waits for it.
pub fn map_on(queue: Option<&ID3D12CommandQueue>, va: u64, size: u64, source: Source) -> bool {
    if va % TILE != 0 || size % TILE != 0 || va.checked_add(size).is_none_or(|end| end > (COUNT as u64) << SHIFT) {
        log::line(&format!("memory: map of {size:#x} bytes at {va:#x} refused: not whole 64 KiB tiles of the address space"));
        return false;
    }
    let Some(s) = state() else { return false };
    let mut s = s.lock();
    let mut at = va;
    let mut first = source.map_or(0, |(_, t)| t);
    while at < va + size {
        let k = (at >> SHIFT) as u32;
        if k == 0 && crate::low::made().is_some() {
            log::once("window 0 is low", "memory: page mapping below 4 GiB refused: window 0 is the low block");
            return false;
        }
        let end = (((k as u64) + 1) << SHIFT).min(va + size);
        let tiles = ((end - at) / TILE) as u32;
        let Some(w) = window(&mut s, k) else { return false };
        let q = queue.unwrap_or(&s.queue);
        let start = D3D12_TILED_RESOURCE_COORDINATE { X: ((at & (SIZE - 1)) / TILE) as u32, ..Default::default() };
        let region = D3D12_TILE_REGION_SIZE { NumTiles: tiles, UseBox: false.into(), ..Default::default() };
        // SAFETY: tiles of our reserved window to tiles of a live heap (or to nothing).
        unsafe {
            match source {
                Some((heap, _)) => {
                    let flags = D3D12_TILE_RANGE_FLAG_NONE;
                    q.UpdateTileMappings(&w, 1, Some(&start), Some(&region), heap, 1, Some(&flags), Some(&first), Some(&tiles), D3D12_TILE_MAPPING_FLAG_NONE);
                }
                None => {
                    let flags = D3D12_TILE_RANGE_FLAG_NULL;
                    q.UpdateTileMappings(&w, 1, Some(&start), Some(&region), None, 1, Some(&flags), None, Some(&tiles), D3D12_TILE_MAPPING_FLAG_NONE);
                }
            }
        }
        first += tiles;
        at = end;
    }
    if queue.is_some() {
        return true;
    }
    drop(s);
    settle(&format!("mapping {size:#x} bytes at {va:#x}"))
}

/// Maps single tiles, `(address, heap, tile)` each, on our queue, then waits once for all of them.
pub fn map_tiles(tiles: &[(u64, &ID3D12Heap, u32)]) -> bool {
    let Some(s) = state() else { return false };
    let queue = s.lock().queue.clone();
    let mut all = true;
    for &(va, heap, tile) in tiles {
        all &= map_on(Some(&queue), va, TILE, Some((heap, tile)));
    }
    settle(&format!("mapping {} single tiles", tiles.len())) && all
}

/// Waits (a while at most) for our queue to pass the mappings given it so far.
fn settle(what: &str) -> bool {
    let Some(s) = state() else { return false };
    let mut s = s.lock();
    s.value += 1;
    let (value, queue, fence) = (s.value, s.queue.clone(), s.fence.clone());
    drop(s);
    // SAFETY: waits (a while at most) for the queue to pass the mappings.
    unsafe {
        if queue.Signal(&fence, value).is_err() {
            return false;
        }
        if fence.GetCompletedValue() < value {
            let Ok(event) = CreateEventW(None, false, false, None) else { return false };
            if fence.SetEventOnCompletion(value, event).is_ok() && WaitForSingleObject(event, MAP_WAIT_MS) != WAIT_OBJECT_0 {
                log::line(&format!("memory: {what} took over {} s; going on", MAP_WAIT_MS / 1000));
            }
            let _ = CloseHandle(event);
        }
    }
    true
}

/// Gives window `k` to `buffer` (which starts at the window's first address, `size` bytes): its view, and what
/// `locate` answers there. False when the window is already in use.
pub fn own(k: u32, buffer: &ID3D12Resource, size: u64) -> bool {
    let (Some(s), Some(g)) = (state(), gpu()) else { return false };
    let mut s = s.lock();
    if k == 0 || k >= COUNT || s.windows.contains_key(&k) {
        return false;
    }
    let mut desc = raw_view();
    desc.Anonymous.Buffer.NumElements = (size / 4) as u32;
    // SAFETY: a view of the caller's buffer in window k's slot.
    unsafe {
        let step = g.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let slot = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: s.views.GetCPUDescriptorHandleForHeapStart().ptr + k as usize * step };
        g.device.CreateUnorderedAccessView(buffer, None, Some(&desc), slot);
    }
    s.windows.insert(k, buffer.clone());
    GENERATION.fetch_add(1, Ordering::Release);
    true
}

/// Takes window `k` back from what `own` gave it to: a null view again.
pub fn disown(k: u32) {
    let (Some(s), Some(g)) = (state(), gpu()) else { return };
    let mut s = s.lock();
    if s.windows.remove(&k).is_none() {
        return;
    }
    // SAFETY: a null view in window k's slot.
    unsafe {
        let step = g.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let slot = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: s.views.GetCPUDescriptorHandleForHeapStart().ptr + k as usize * step };
        g.device.CreateUnorderedAccessView(None, None, Some(&raw_view()), slot);
    }
    GENERATION.fetch_add(1, Ordering::Release);
}

/// Whether window `k` has something behind it.
pub fn used(k: u32) -> bool {
    state().is_some_and(|s| s.lock().windows.contains_key(&k))
}

/// Window 0's view: the low block's buffer (`low`), viewed from its start.
pub fn set_low(buffer: &ID3D12Resource, size: u64) {
    let (Some(s), Some(g)) = (state(), gpu()) else { return };
    let s = s.lock();
    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (size / 4) as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW } },
    };
    // SAFETY: a view of the low block's buffer in window 0's slot.
    unsafe { g.device.CreateUnorderedAccessView(buffer, None, Some(&desc), s.views.GetCPUDescriptorHandleForHeapStart()) };
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The window resource holding console address `va`, and `va`'s offset in it.
pub fn locate(va: u64) -> Option<(ID3D12Resource, u64)> {
    if va >> SHIFT >= COUNT as u64 {
        return None;
    }
    if va >> SHIFT == 0
        && let Some(l) = crate::low::made()
    {
        return crate::low::contains(va).then(|| (l.buffer.clone(), va - l.base));
    }
    let mut s = state()?.lock();
    Some((window(&mut s, (va >> SHIFT) as u32)?, va & (SIZE - 1)))
}

/// The bytes from console address `va` to the end of the resource the GPU reads it through (a reserved window
/// reads zeros past its mappings; a window given to a buffer of its own, or the low block, ends with it): 0
/// where the GPU does not see `va`. GPU views and copies are cut to this, so none reads past an allocation.
pub fn room(va: u64) -> u64 {
    // SAFETY: a plain query on our resource.
    locate(va).map_or(0, |(w, offset)| unsafe { w.GetDesc() }.Width.saturating_sub(offset))
}

/// The PC GPU address of `[va, va + size)` and its size cut to `room` (0, 0 where the GPU does not see it).
pub fn pc_range(va: u64, size: u64) -> (u64, u64) {
    let pc = pc_address(va);
    if pc == 0 { (0, 0) } else { (pc, size.min(room(va))) }
}

/// The PC GPU address of console address `va` (0 when there is none).
pub fn pc_address(va: u64) -> u64 {
    // SAFETY: a plain query on our window.
    locate(va).map_or(0, |(w, offset)| unsafe { w.GetGPUVirtualAddress() } + offset)
}

/// The windows' raw views (CPU-side, one slot per window, null views where none) and how often they changed.
pub fn views() -> Option<(ID3D12DescriptorHeap, u64)> {
    let s = state()?.lock();
    Some((s.views.clone(), GENERATION.load(Ordering::Acquire)))
}
