//! Console descriptor heaps and the views written into them. A console heap is an address range (below 4 GiB:
//! programs read descriptor tables through 32-bit pointers) with the console's descriptor sizes; each of its
//! slots has PC views where the compiled programs look for them (`shader_compiler::emit::abi`):
//! - shader-visible resource heaps: two ranges of the PC view heap, the first (`RESOURCE_INDEX`, `RAW_VIEWS`)
//!   holding a texture's shader resource view or a buffer's raw view, the second (`UAV_INDEX`,
//!   `CONSTANT_VIEWS`) a texture's unordered access view or a buffer's constant buffer view;
//! - shader-visible sampler heaps: a range of the PC sampler heap;
//! - other heaps (staging, render targets, depth): CPU-only PC heaps, copied from as the game copies.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use base::sync::Lock;
use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY};
use crate::resources::{self, Resource};
use crate::{formats, heap, tables};

pub const KIND: Kind = Kind { interface: "ID3D12DescriptorHeap", table: "D3D12DescriptorHeap", slots: tables::D3D12_DESCRIPTOR_HEAP };

/// The console's descriptor sizes, by heap type (views, samplers, render targets, depth stencils).
pub const SIZES: [u32; 4] = [32, 16, 112, 128];
pub const RESOURCE_SHIFT: u32 = 5;
pub const SAMPLER_SHIFT: u32 = 4;

pub enum Pc {
    /// Slots in the shader-visible heaps from `first` (resource heaps: a second range from `second`), for the
    /// console heap's first `covered` slots (all of them unless it is bigger than the PC heap has room for).
    Visible { first: u32, second: u32, covered: u32 },
    /// A CPU-only heap (resource heaps: the second range after the first `count`).
    Cpu(ID3D12DescriptorHeap),
}

pub struct Info {
    pub desc: D3D12_DESCRIPTOR_HEAP_DESC,
    pub address: u64,
    pub pc: Pc,
    /// The next slot of a shader-visible heap's table area (`table`).
    ring: std::sync::atomic::AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Info {}
// SAFETY: as above; `Info` does not change after it is made.
unsafe impl Sync for Info {}

impl Info {
    /// The slots that have PC views.
    fn covered(&self) -> u32 {
        match self.pc {
            Pc::Visible { covered, .. } => covered,
            Pc::Cpu(_) => self.desc.NumDescriptors,
        }
    }

    /// Slots after the covered ones that hold tables of the game's own memory (`table`).
    fn tables(&self) -> u32 {
        if self.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER { SAMPLER_TABLES } else { VIEW_TABLES }
    }

    fn size(&self) -> u32 {
        SIZES.get(self.desc.Type.0 as usize).copied().unwrap_or(32)
    }

    fn end(&self) -> u64 {
        self.address + self.desc.NumDescriptors as u64 * self.size() as u64
    }

    /// Writes slot `slot`'s first (or second) view with `f` at its CPU handle, then publishes it.
    fn write(&self, slot: u32, second: bool, f: impl FnOnce(D3D12_CPU_DESCRIPTOR_HANDLE)) {
        if let Some(at) = self.handle(slot, second) {
            f(at);
            self.publish(slot, second, 1);
            self.mark(slot);
        }
    }

    /// The console memory of slot `slot` (None past the heap).
    fn bytes(&self, slot: u32) -> Option<*mut u8> {
        (slot < self.desc.NumDescriptors).then(|| (self.address + slot as u64 * self.size() as u64) as *mut u8)
    }

    /// Leaves a token in the console memory of slot `slot` naming it (`Token`, in the slot's second 16 bytes): the
    /// game copies descriptors as bytes into tables of its own memory, and the token is how such a table finds its
    /// views again.
    fn mark(&self, slot: u32) {
        if slot >= self.desc.NumDescriptors || self.size() < 16 || self.size() > 32 {
            return;
        }
        if crate::inspect::on() && std::env::var("LARP_SLOT").is_ok_and(|v| v == format!("{:x}:{slot:x}", self.address)) {
            let ours: Vec<String> = format!("{}", std::backtrace::Backtrace::force_capture()).lines().filter(|l| l.contains("graphics::")).take(6).map(|l| l.trim().to_string()).collect();
            log::line(&format!("inspect: slot {slot:#x} of heap {:#x} written by {}", self.address, ours.join(" < ")));
        }
        let token = Token { magic: TOKEN, heap: self.address as u32, slot, kind: self.desc.Type.0 as u32 };
        // SAFETY: the slot's second 16 bytes in our heap's committed memory.
        unsafe { ((self.address + slot as u64 * self.size() as u64 + token_offset(self.size() as u64)) as *mut Token).write_unaligned(token) };
    }

    /// Copies `count` written shadow slots from `slot` (first or second views) to the shader-visible heap.
    fn publish(&self, slot: u32, second: bool, count: u32) {
        if let Pc::Visible { first, second: s, .. } = self.pc {
            let at = if second { s } else { first } + slot;
            let sampler = self.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
            heap::with(|h| if sampler { h.samplers.publish(at, count) } else { h.views.publish(at, count) });
        }
    }

    /// The PC CPU handle of slot `slot`'s first (or second) view (in the CPU-only shadow for shader-visible
    /// heaps: `publish` after writing there).
    fn handle(&self, slot: u32, second: bool) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        let n = self.desc.NumDescriptors;
        if slot >= n {
            return None;
        }
        match &self.pc {
            Pc::Visible { first, second: s, covered } => {
                if slot >= *covered {
                    log::once(&format!("uncovered {:#x}", self.address), &format!("graphics: descriptor slot {slot} of a heap covered up to {covered} (dropped)"));
                    return None;
                }
                let at = if second { *s } else { *first } + slot;
                heap::with(|h| if self.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER { h.samplers.shadow(at) } else { h.views.shadow(at) })
            }
            Pc::Cpu(heap) => {
                let g = gpu()?;
                // SAFETY: plain queries.
                let (start, step) = unsafe { (heap.GetCPUDescriptorHandleForHeapStart().ptr, g.device.GetDescriptorHandleIncrementSize(self.desc.Type)) };
                let at = if second { n + slot } else { slot };
                Some(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + at as usize * step as usize })
            }
        }
    }
}

impl Drop for Info {
    fn drop(&mut self) {
        if let Pc::Visible { first, second, covered } = self.pc {
            let n = covered + self.tables() + 1;
            heap::with(|h| {
                if self.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER {
                    h.samplers.ranges.give(first, n);
                } else {
                    h.views.ranges.give(first, n);
                    h.views.ranges.give(second, n);
                }
            });
        }
        low::free(self.address);
    }
}

/// What a slot's console bytes hold: `TOKEN`, the heap's address, the slot and the heap type.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub magic: u32,
    pub heap: u32,
    pub slot: u32,
    pub kind: u32,
}

pub const TOKEN: u32 = 0x4450_524C;

/// The token of the slot whose console bytes start at `at`, if one is there.
pub fn token_at(at: u64) -> Option<Token> {
    token_in(at, 32)
}

/// Where a slot's token lies: views (32 bytes) keep it in their second half, past the buffer descriptor;
/// samplers (16 bytes) are all token (programs never read a sampler's bytes).
fn token_offset(size: u64) -> u64 {
    if size >= 32 { 16 } else { 0 }
}

/// The token of the `size`-byte slot whose console bytes start at `at`, if one is there.
fn token_in(at: u64, size: u64) -> Option<Token> {
    let p = memory::resolve(at + token_offset(size))?;
    // SAFETY: mapped memory, as `resolve` found.
    let t = unsafe { (p as *const Token).read_unaligned() };
    (t.magic == TOKEN).then_some(t)
}

/// Every console heap by address.
static HEAPS: Lock<BTreeMap<u64, Arc<Info>>> = Lock::new(BTreeMap::new());

/// The heap holding console handle `handle`, and its slot there.
pub fn find(handle: u64) -> Option<(Arc<Info>, u32)> {
    let heaps = HEAPS.lock();
    let (_, info) = heaps.range(..=handle).next_back()?;
    if handle >= info.end() {
        return None;
    }
    let size = info.size() as u64;
    let offset = handle - info.address;
    if offset % size != 0 {
        log::once(&format!("odd handle {}", info.desc.Type.0), &format!("graphics: descriptor written at {offset:#x} into a heap of {size}-byte descriptors (two share a slot)"));
    }
    Some((info.clone(), (offset / size) as u32))
}

/// Address space below 4 GiB for heaps.
mod low {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    const FIRST: u64 = 0x1000_0000;
    const LAST: u64 = 0xF000_0000;
    const STEP: u64 = 1 << 20;

    pub fn take(size: u64) -> u64 {
        let size = size.max(1).next_multiple_of(64 << 10);
        let mut at = FIRST;
        while at + size <= LAST {
            // SAFETY: asks for fresh memory at a free spot, or gets null.
            let got = unsafe { VirtualAlloc(Some(at as *const _), size as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
            if got != 0 {
                return got;
            }
            at += STEP.max(size.next_multiple_of(STEP) / 4);
        }
        // SAFETY: anywhere, as a last resort (programs reading tables through 32-bit pointers then miss).
        unsafe { VirtualAlloc(None, size as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as u64 }
    }

    pub fn free(address: u64) {
        // SAFETY: memory `take` gave.
        unsafe {
            let _ = VirtualFree(address as *mut _, 0, MEM_RELEASE);
        }
    }
}

/// A console heap object's state: its heap, listed in `HEAPS` while the object lives.
pub struct Handle(Arc<Info>);

impl Drop for Handle {
    fn drop(&mut self) {
        HEAPS.lock().remove(&self.0.address);
    }
}

fn heap_info<'a>(this: *mut Object<Handle>) -> Option<&'a Arc<Info>> {
    object::cast::<Handle>(this as *mut c_void, &KIND).map(|h| &h.0)
}

extern "system" fn get_desc(this: *mut Object<Handle>, out: *mut D3D12_DESCRIPTOR_HEAP_DESC) {
    guard("ID3D12DescriptorHeap::GetDesc", (), || {
        // SAFETY: the caller's out pointer.
        if let (Some(i), Some(o)) = (heap_info(this), unsafe { out.as_mut() }) {
            *o = i.desc;
        }
    })
}

extern "system" fn get_cpu_start(this: *mut Object<Handle>) -> u64 {
    guard("ID3D12DescriptorHeap::GetCPUDescriptorHandleForHeapStart", 0, || heap_info(this).map_or(0, |i| i.address))
}

extern "system" fn get_gpu_start(this: *mut Object<Handle>) -> u64 {
    guard("ID3D12DescriptorHeap::GetGPUDescriptorHandleForHeapStart", 0, || heap_info(this).map_or(0, |i| i.address))
}

extern "system" fn get_border_colors(_this: *mut Object<Handle>) -> u32 {
    0
}

/// Slots of each shader-visible heap's table area: copies of the views a table in the game's own memory names
/// (`table`), handed out round a ring (a frame's tables use some hundreds).
const VIEW_TABLES: u32 = 16 << 10;
const SAMPLER_TABLES: u32 = 256;

/// A descriptor table the game put in its own memory, by copying the console bytes of heap slots there (each
/// slot's bytes hold our `Token`), staged for programs: its views are copied into the table area of `bound` (the
/// heap of that kind bound now), followed by a null view.
pub struct Staged {
    /// PC heap index of the copies of the table's first slot (first views, and second views).
    pub first: u32,
    pub second: u32,
    /// Slots staged (a program reading a slot at or past it gets the null view after them).
    pub count: u32,
}

/// Stages the table at `address` (None when it holds no token, or the bound heap has no table area).
pub fn stage(address: u64, bound: &Info) -> Option<Staged> {
    let Pc::Visible { first, second, covered } = bound.pc else { return None };
    let size = bound.size() as u64;
    let mut tokens = Vec::new();
    let mut misses = 0;
    for k in 0..64u64 {
        match token_in(address + k * size, size).filter(|t| t.kind == bound.desc.Type.0 as u32) {
            Some(t) => {
                tokens.extend(std::iter::repeat_n(None, misses));
                tokens.push(Some(t));
                misses = 0;
            }
            None if tokens.is_empty() && k >= 8 => return None,
            None => {
                misses += 1;
                if misses > 8 {
                    break;
                }
            }
        }
    }
    if tokens.is_empty() {
        return None;
    }
    let n = tokens.len() as u32;
    let area = bound.tables();
    let mut pos = bound.ring.fetch_add(n + 1, std::sync::atomic::Ordering::Relaxed) % area;
    if pos + n + 1 > area {
        pos = 0;
    }
    let g = gpu()?;
    let sampler = bound.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
    let halves: &[bool] = if sampler { &[false] } else { &[false, true] };
    // The views' handles first (a heap's `handle` takes the PC heap's lock, so not inside `heap::with`).
    let sources: Vec<Vec<Option<D3D12_CPU_DESCRIPTOR_HANDLE>>> = {
        let heaps = HEAPS.lock();
        tokens.iter().chain([None].iter()).map(|t| halves.iter().map(|&half| t.and_then(|t| heaps.get(&(t.heap as u64))?.handle(t.slot, half))).collect()).collect()
    };
    let kind = if sampler { D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER } else { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV };
    heap::with(|h| {
        let space = if sampler { &h.samplers } else { &h.views };
        let nulls = if sampler { [h.null_sampler, h.null_sampler] } else { [h.null_view, h.null_unordered] };
        for (k, srcs) in sources.iter().enumerate() {
            let slot = covered + pos + k as u32;
            for (i, (&half, src)) in halves.iter().zip(srcs).enumerate() {
                let base = if half { second } else { first };
                let src = src.unwrap_or_else(|| space.shadow(nulls[i]));
                // SAFETY: one descriptor between CPU handles of ours.
                unsafe { g.device.CopyDescriptorsSimple(1, space.shadow(base + slot), src, kind) };
            }
        }
        space.publish(first + covered + pos, n + 1);
        if !sampler {
            space.publish(second + covered + pos, n + 1);
        }
    });
    log::once("table staged", &format!("graphics: a table of the game's memory at {address:#x} ({n} slots: {:?}) staged", tokens.iter().map(|t| t.map(|t| (t.heap, t.slot))).collect::<Vec<_>>()));
    Some(Staged { first: first + covered + pos, second: second + covered + pos, count: n })
}

/// `ID3D12Device::CreateDescriptorHeap`.
/// PC view slots left for other heaps when a console heap is too big to cover whole.
const SPARE_VIEWS: u32 = 64 << 10;

pub fn create(desc: *const D3D12_DESCRIPTOR_HEAP_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let Some(&d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    let n = d.NumDescriptors;
    if n == 0 || n > 1 << 24 || !(0..=3).contains(&d.Type.0) {
        return E_INVALIDARG;
    }
    let visible = d.Flags.0 & D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE.0 != 0 && (d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV || d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
    let pc = if visible {
        let got = heap::with(|h| {
            // One more slot than covered in each range: the last stays null (programs reading a slot past the
            // covered ones land there: `abi::RESOURCE_COUNT`).
            if d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER {
                let covered = n.min(h.samplers.ranges.largest().saturating_sub(SAMPLER_TABLES + 1));
                h.samplers.ranges.take(covered + SAMPLER_TABLES + 1).map(|first| (first, 0, covered))
            } else {
                let covered = n.min(h.views.ranges.largest().saturating_sub(SPARE_VIEWS) / 2 - 1 - VIEW_TABLES);
                if covered < n {
                    log::line(&format!("graphics: shader-visible heap of {n} descriptors is bigger than the PC heap has room for: its first {covered} slots are kept"));
                }
                if covered == 0 {
                    return None;
                }
                let first = h.views.ranges.take(covered + VIEW_TABLES + 1)?;
                match h.views.ranges.take(covered + VIEW_TABLES + 1) {
                    Some(second) => {
                        h.views.clear(first, covered + VIEW_TABLES + 1, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, false);
                        h.views.clear(second, covered + VIEW_TABLES + 1, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, true);
                        Some((first, second, covered))
                    }
                    None => {
                        h.views.ranges.give(first, covered + VIEW_TABLES + 1);
                        None
                    }
                }
            }
        });
        match got.flatten() {
            Some((first, second, covered)) => Pc::Visible { first, second, covered },
            None => {
                log::line(&format!("graphics: shader-visible heap of {n} descriptors (type {}) does not fit the PC heap", d.Type.0));
                return E_OUTOFMEMORY;
            }
        }
    } else {
        let Some(g) = gpu() else { return E_FAIL };
        let count = if d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV { 2 * n } else { n };
        // SAFETY: plain D3D12 creation.
        match unsafe { g.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC { Type: d.Type, NumDescriptors: count, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE, NodeMask: 0 }) } {
            Ok(h) => {
                // SAFETY: plain queries on our heap.
                let (start, step) = unsafe { (h.GetCPUDescriptorHandleForHeapStart().ptr, g.device.GetDescriptorHandleIncrementSize(d.Type) as usize) };
                for k in 0..count as usize {
                    let unordered = d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV && k >= n as usize;
                    heap::null_into(d.Type, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + k * step }, unordered);
                }
                Pc::Cpu(h)
            }
            Err(e) => return e.code().0,
        }
    };
    // Shader-visible heaps' memory also holds their table areas (past the covered slots: `table`).
    let slots = match pc {
        Pc::Visible { covered, .. } => n.max(covered + if d.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER { SAMPLER_TABLES } else { VIEW_TABLES } + 1),
        Pc::Cpu(_) => n,
    };
    let size = slots as u64 * SIZES[d.Type.0 as usize] as u64;
    let address = low::take(size);
    if address == 0 {
        return E_OUTOFMEMORY;
    }
    let info = Arc::new(Info { desc: d, address, pc, ring: std::sync::atomic::AtomicU32::new(0) });
    HEAPS.lock().insert(address, info.clone());
    log::line(&format!("graphics: descriptor heap type {} of {n} at {address:#x}{}", d.Type.0, if visible { ", shader visible" } else { "" }));
    let ours = methods!(D3D12DescriptorHeap {
        GetDesc => get_desc,
        GetCPUDescriptorHandleForHeapStart => get_cpu_start,
        GetGPUDescriptorHandleForHeapStart => get_gpu_start,
        GetSamplerBorderColorTableX => get_border_colors,
    });
    let o = object::new(&KIND, &ours, Handle(info));
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

/// The console heap behind a heap pointer the game passed (to `SetDescriptorHeaps`).
pub fn of(p: *mut c_void) -> Option<Arc<Info>> {
    object::cast::<Handle>(p, &KIND).map(|h| h.0.clone())
}

/// A raw view over `[address, address + size)` of console memory, at `at`.
pub fn raw_view(at: D3D12_CPU_DESCRIPTOR_HANDLE, address: u64, size: u64) {
    let Some(g) = gpu() else { return };
    let Some((window, offset)) = memory::windows::locate(address) else { return };
    let size = size.min(memory::windows::room(address));
    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV { FirstElement: offset / 4, NumElements: (size / 4).max(1) as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW } },
    };
    // SAFETY: a view of our window at a CPU handle of ours.
    unsafe { g.device.CreateUnorderedAccessView(&window, None, Some(&desc), at) };
}

/// A constant buffer view of `[address, address + size)` (at most 64 KiB), at `at`; a null one when the
/// address is not 256-byte aligned, as PC constant buffers must be.
pub fn constant_view(at: D3D12_CPU_DESCRIPTOR_HANDLE, address: u64, size: u64) {
    let Some(g) = gpu() else { return };
    let (pc, room) = memory::windows::pc_range(address, 64 << 10);
    let bytes = size.clamp(256, 64 << 10).next_multiple_of(256).min(room / 256 * 256);
    let desc = if pc != 0 && address % 256 == 0 && bytes != 0 {
        D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: pc, SizeInBytes: bytes as u32 }
    } else {
        log::once("cbv unaligned", &format!("graphics: constant buffer at {address:#x} is not 256-byte aligned (programs read it through memory)"));
        D3D12_CONSTANT_BUFFER_VIEW_DESC::default()
    };
    // SAFETY: a view at a CPU handle of ours.
    unsafe { g.device.CreateConstantBufferView(Some(&desc), at) };
}

/// A buffer's two views at console slot `handle`.
fn buffer_views(handle: u64, address: u64, size: u64, stride: u32) {
    buffer_views_as(handle, address, size, stride, false)
}

/// `buffer_views`, the console descriptor's records counted in bytes when `bytes` (a constant buffer: rows of
/// 16 bytes that programs also index, bounded by its size).
fn buffer_views_as(handle: u64, address: u64, size: u64, stride: u32, bytes: bool) {
    let Some((info, slot)) = find(handle) else {
        log::once("view outside heaps", &format!("graphics: a view written at {handle:#x}, outside every heap"));
        return;
    };
    info.write(slot, false, |h| raw_view(h, address, size));
    info.write(slot, true, |h| constant_view(h, address, size));
    // The console's buffer descriptor in the slot's first 16 bytes: programs that read a descriptor from memory
    // (a table the game copied the slot's bytes into) follow it to the buffer itself.
    if let Some(at) = info.bytes(slot) {
        // Raw (byte records, out-of-range mode 3) or structured and typed (element records of `stride` bytes,
        // index-checked mode 1), as the console's views are.
        let words = if stride == 0 || bytes {
            [address as u32, (address >> 32) as u32 & 0xFFFF | (stride & 0x3FFF) << 16, size.min(u32::MAX as u64) as u32, 3 << 28]
        } else {
            [address as u32, (address >> 32) as u32 & 0xFFFF | (stride & 0x3FFF) << 16, (size / stride as u64).min(u32::MAX as u64) as u32, 1 << 28]
        };
        // SAFETY: the slot's first 16 bytes in our heap's committed memory.
        unsafe { (at as *mut [u32; 4]).write_unaligned(words) };
    }
    if crate::inspect::on() {
        BUFFERS.lock().insert((info.address, slot), (address, size));
    }
}

/// `LARP_INSPECT`: the buffer each view slot was last made for, by heap address and slot.
pub static BUFFERS: Lock<BTreeMap<(u64, u32), (u64, u64)>> = Lock::new(BTreeMap::new());

/// `CreateConstantBufferView`.
pub fn constant_buffer(desc: *const D3D12_CONSTANT_BUFFER_VIEW_DESC, handle: u64) {
    // SAFETY: the game's description.
    let Some(d) = (unsafe { desc.as_ref() }) else { return };
    buffer_views_as(handle, d.BufferLocation, d.SizeInBytes as u64, 16, true);
}

fn texture_srv(r: &Resource, desc: Option<&D3D12_SHADER_RESOURCE_VIEW_DESC>, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let (Some(g), Some(t)) = (gpu(), r.texture()) else { return };
    // SAFETY: a plain query on our texture.
    let whole = unsafe { t.GetDesc() };
    let made = whole.Format;
    let desc = desc.map(|d| {
        let mut d = *d;
        fit_view(&mut d, whole.MipLevels as u32, whole.DepthOrArraySize as u32);
        d.Format = formats::depth_read(formats::view(d.Format, made));
        if formats::stencil(d.Format) {
            match d.ViewDimension {
                D3D12_SRV_DIMENSION_TEXTURE2D => d.Anonymous.Texture2D.PlaneSlice = 1,
                D3D12_SRV_DIMENSION_TEXTURE2DARRAY => d.Anonymous.Texture2DArray.PlaneSlice = 1,
                _ => {}
            }
        }
        d
    });
    let fallback = (formats::typeless_depth(made).is_some() || made != formats::depth_read(made)).then(|| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: formats::depth_read(made),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: u32::MAX, ..Default::default() } },
    });
    // SAFETY: a view of our texture at a CPU handle of ours.
    unsafe { g.device.CreateShaderResourceView(t, desc.or(fallback).as_ref().map(|d| d as *const _), at) };
}

/// Keeps a view's mip and slice ranges inside the texture made for it (the console reads past them; the PC refuses
/// the view): a range that runs past the end covers everything from its first.
fn fit_view(d: &mut D3D12_SHADER_RESOURCE_VIEW_DESC, mips: u32, slices: u32) {
    let fit = |first: &mut u32, count: &mut u32, total: u32| {
        *first = (*first).min(total.saturating_sub(1));
        if *count != u32::MAX && first.saturating_add(*count) > total {
            *count = u32::MAX;
        }
    };
    // SAFETY: each arm reads the part of the union its view dimension selects.
    unsafe {
        let a = &mut d.Anonymous;
        match d.ViewDimension {
            D3D12_SRV_DIMENSION_TEXTURE1D => fit(&mut a.Texture1D.MostDetailedMip, &mut a.Texture1D.MipLevels, mips),
            D3D12_SRV_DIMENSION_TEXTURE1DARRAY => {
                let v = &mut a.Texture1DArray;
                fit(&mut v.MostDetailedMip, &mut v.MipLevels, mips);
                fit(&mut v.FirstArraySlice, &mut v.ArraySize, slices);
            }
            D3D12_SRV_DIMENSION_TEXTURE2D => fit(&mut a.Texture2D.MostDetailedMip, &mut a.Texture2D.MipLevels, mips),
            D3D12_SRV_DIMENSION_TEXTURE2DARRAY => {
                let v = &mut a.Texture2DArray;
                fit(&mut v.MostDetailedMip, &mut v.MipLevels, mips);
                fit(&mut v.FirstArraySlice, &mut v.ArraySize, slices);
            }
            D3D12_SRV_DIMENSION_TEXTURE2DMSARRAY => {
                let v = &mut a.Texture2DMSArray;
                fit(&mut v.FirstArraySlice, &mut v.ArraySize, slices);
            }
            D3D12_SRV_DIMENSION_TEXTURE3D => fit(&mut a.Texture3D.MostDetailedMip, &mut a.Texture3D.MipLevels, mips),
            D3D12_SRV_DIMENSION_TEXTURECUBE => fit(&mut a.TextureCube.MostDetailedMip, &mut a.TextureCube.MipLevels, mips),
            D3D12_SRV_DIMENSION_TEXTURECUBEARRAY => {
                let v = &mut a.TextureCubeArray;
                fit(&mut v.MostDetailedMip, &mut v.MipLevels, mips);
                v.First2DArrayFace = v.First2DArrayFace.min(slices.saturating_sub(6));
                v.NumCubes = v.NumCubes.min((slices - v.First2DArrayFace) / 6).max(1);
            }
            _ => {}
        }
    }
}

fn texture_uav(r: &Resource, desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let (Some(g), Some(t)) = (gpu(), r.texture()) else { return };
    // SAFETY: a plain query on our texture.
    let made = unsafe { t.GetDesc() };
    if made.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        return;
    }
    if made.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 != 0 && formats::depth(made.Format) {
        log::once("depth uav", "graphics: a shader-written view of a depth texture left empty (the PC has none)");
        return;
    }
    let desc = desc.map(|d| {
        let mut d = *d;
        d.Format = formats::view(d.Format, made.Format);
        d
    });
    // SAFETY: a view of our texture at a CPU handle of ours.
    unsafe { g.device.CreateUnorderedAccessView(t, None, desc.as_ref().map(|d| d as *const _), at) };
}

/// The byte range a buffer view covers.
fn buffer_range(r: &Resource, first: u64, count: u32, stride: u32, format: DXGI_FORMAT, raw: bool) -> (u64, u64, u32) {
    range_at(r.address, r.size, first, count, stride, format, raw)
}

/// A buffer view's bytes and its element stride (0 for a raw view).
fn range_at(base: u64, whole: u64, first: u64, count: u32, stride: u32, format: DXGI_FORMAT, raw: bool) -> (u64, u64, u32) {
    let element = if raw { 4 } else if stride != 0 { stride as u64 } else { format_bytes(format).max(1) };
    let start = base + first * element;
    let size = if count == 0 { whole.saturating_sub(first * element) } else { count as u64 * element };
    (start, size, if raw { 0 } else { element as u32 })
}

fn format_bytes(f: DXGI_FORMAT) -> u64 {
    match f {
        DXGI_FORMAT_R32G32B32A32_FLOAT | DXGI_FORMAT_R32G32B32A32_UINT | DXGI_FORMAT_R32G32B32A32_SINT => 16,
        DXGI_FORMAT_R32G32B32_FLOAT | DXGI_FORMAT_R32G32B32_UINT => 12,
        DXGI_FORMAT_R32G32_FLOAT | DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_UINT => 8,
        DXGI_FORMAT_R16_FLOAT | DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R16_UNORM => 2,
        DXGI_FORMAT_R8_UINT | DXGI_FORMAT_R8_UNORM => 1,
        _ => 4,
    }
}

/// `CreateShaderResourceView`.
pub fn shader_resource(resource: *mut c_void, desc: *const D3D12_SHADER_RESOURCE_VIEW_DESC, handle: u64) {
    // SAFETY: the game's description, if any.
    let d = unsafe { desc.as_ref() };
    let Some(r) = resources::of(resource) else {
        return;
    };
    if r.is_buffer() {
        let (address, size, stride) = match d {
            // SAFETY: a buffer view's description holds its buffer part.
            Some(d) if d.ViewDimension == D3D12_SRV_DIMENSION_BUFFER => unsafe {
                let b = d.Anonymous.Buffer;
                buffer_range(r, b.FirstElement, b.NumElements, b.StructureByteStride, d.Format, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0)
            },
            _ => (r.address, r.size, 0),
        };
        return buffer_views(handle, address, size, stride);
    }
    let Some((info, slot)) = find(handle) else { return };
    info.write(slot, false, |h| texture_srv(r, d, h));
    if crate::inspect::on() {
        TEXTURE_VIEWS.lock().insert((info.address, slot), (r.address, r.desc.Width, r.desc.Height, r.desc.Format.0));
    }
}

/// `LARP_INSPECT`: the texture each view slot was last made for: console address, width, height, format.
pub static TEXTURE_VIEWS: Lock<BTreeMap<(u64, u32), (u64, u64, u32, i32)>> = Lock::new(BTreeMap::new());

/// `CreatePlaced(Raw)ShaderResourceViewX`: a view of memory at `location` laid out as `d` (a buffer, or a
/// texture made for it).
pub fn placed_shader_resource(d: &D3D12_RESOURCE_DESC, location: u64, desc: Option<&D3D12_SHADER_RESOURCE_VIEW_DESC>, handle: u64) {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        if crate::inspect::on()
            && let Some(v) = desc
        {
            // SAFETY: a buffer view's description holds its buffer part.
            let b = unsafe { v.Anonymous.Buffer };
            log::once(&format!("inspect placed srv {} {} {}", v.Format.0, b.StructureByteStride, b.Flags.0), &format!("inspect: placed buffer view: dimension {} format {} first {} elements {} stride {} flags {} (buffer {} bytes)", v.ViewDimension.0, v.Format.0, b.FirstElement, b.NumElements, b.StructureByteStride, b.Flags.0, d.Width));
        }
        let (address, size, stride) = match desc {
            // SAFETY: a buffer view's description holds its buffer part.
            Some(v) if v.ViewDimension == D3D12_SRV_DIMENSION_BUFFER => unsafe {
                let b = v.Anonymous.Buffer;
                range_at(location, d.Width, b.FirstElement, b.NumElements, b.StructureByteStride, v.Format, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0)
            },
            _ => (location, d.Width, 0),
        };
        return buffer_views(handle, address, size, stride);
    }
    let Some(texture) = resources::view_texture(location, d) else { return };
    shader_resource(texture, desc.map_or(std::ptr::null(), |v| v as *const _), handle);
}

/// `CreatePlaced(Raw)UnorderedAccessViewX`.
pub fn placed_unordered_access(d: &D3D12_RESOURCE_DESC, location: u64, desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>, handle: u64) {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        let (address, size, stride) = match desc {
            // SAFETY: a buffer view's description holds its buffer part.
            Some(v) if v.ViewDimension == D3D12_UAV_DIMENSION_BUFFER => unsafe {
                let b = v.Anonymous.Buffer;
                range_at(location, d.Width, b.FirstElement, b.NumElements, b.StructureByteStride, v.Format, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0)
            },
            _ => (location, d.Width, 0),
        };
        return buffer_views(handle, address, size, stride);
    }
    let Some(texture) = resources::view_texture(location, d) else { return };
    unordered_access(texture, desc.map_or(std::ptr::null(), |v| v as *const _), handle);
}

/// `CreateUnorderedAccessView`.
pub fn unordered_access(resource: *mut c_void, desc: *const D3D12_UNORDERED_ACCESS_VIEW_DESC, handle: u64) {
    // SAFETY: the game's description, if any.
    let d = unsafe { desc.as_ref() };
    let Some(r) = resources::of(resource) else { return };
    if r.is_buffer() {
        let (address, size, stride) = match d {
            // SAFETY: a buffer view's description holds its buffer part.
            Some(d) if d.ViewDimension == D3D12_UAV_DIMENSION_BUFFER => unsafe {
                let b = d.Anonymous.Buffer;
                buffer_range(r, b.FirstElement, b.NumElements, b.StructureByteStride, d.Format, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0)
            },
            _ => (r.address, r.size, 0),
        };
        return buffer_views(handle, address, size, stride);
    }
    let Some((info, slot)) = find(handle) else { return };
    info.write(slot, false, |h| texture_srv(r, None, h));
    info.write(slot, true, |h| texture_uav(r, d, h));
}

/// `CreateRenderTargetView`.
pub fn render_target(resource: *mut c_void, desc: *const D3D12_RENDER_TARGET_VIEW_DESC, handle: u64) {
    let (Some(g), Some(r)) = (gpu(), resources::of(resource)) else { return };
    let (Some(t), Some((info, slot))) = (r.texture(), find(handle)) else { return };
    let Some(at) = info.handle(slot, false) else { return };
    // SAFETY: the game's description, if any; a plain query on our texture.
    let (desc, made) = unsafe { (desc.as_ref().copied(), t.GetDesc().Format) };
    let desc = desc.map(|mut d| {
        d.Format = formats::view(d.Format, made);
        d
    });
    crate::inspect::target_made(handle, r);
    // SAFETY: a view of our texture at a CPU handle of ours.
    unsafe { g.device.CreateRenderTargetView(t, desc.as_ref().map(|d| d as *const _), at) };
}

/// `CreateDepthStencilView`.
pub fn depth_stencil(resource: *mut c_void, desc: *const D3D12_DEPTH_STENCIL_VIEW_DESC, handle: u64) {
    let (Some(g), Some(r)) = (gpu(), resources::of(resource)) else { return };
    let (Some(t), Some((info, slot))) = (r.texture(), find(handle)) else { return };
    let Some(at) = info.handle(slot, false) else { return };
    // SAFETY: the game's description, if any; a plain query on our texture.
    let (desc, made) = unsafe { (desc.as_ref().copied(), t.GetDesc().Format) };
    let mut d = desc.unwrap_or(D3D12_DEPTH_STENCIL_VIEW_DESC { ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D, ..Default::default() });
    let asked = d.Format;
    d.Format = formats::depth_target(if d.Format == DXGI_FORMAT_UNKNOWN { made } else { formats::view(d.Format, made) });
    if crate::inspect::on() {
        log::once(&format!("inspect dsv {:?}", (asked.0, made.0, d.Format.0, r.desc.Format.0)), &format!("inspect: depth view: game resource format {} view asked {} our texture {} view made {} ({}x{})", r.desc.Format.0, asked.0, made.0, d.Format.0, r.desc.Width, r.desc.Height));
    }
    // SAFETY: a view of our texture at a CPU handle of ours.
    unsafe { g.device.CreateDepthStencilView(t, Some(&d), at) };
}

/// `CreateSampler`.
pub fn sampler(desc: &D3D12_SAMPLER_DESC, handle: u64) {
    let (Some(g), d) = (gpu(), desc) else { return };
    let Some((info, slot)) = find(handle) else { return };
    // SAFETY: a sampler at a CPU handle of ours.
    info.write(slot, false, |at| unsafe { g.device.CreateSampler(d, at) });
}

/// `D3D12XBOX_SAMPLER_DESC` (the fields a PC sampler has).
#[repr(C)]
pub struct SamplerX {
    flags: u32,
    filter_mag: u32,
    filter_min: u32,
    filter_mip: u32,
    filter_z: u32,
    filter_mode: u32,
    address: [D3D12_TEXTURE_ADDRESS_MODE; 3],
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    bias_secondary: f32,
    max_anisotropy: u32,
    anisotropy_bias: f32,
    anisotropy_threshold: u32,
    comparison: D3D12_COMPARISON_FUNC,
    border: [f32; 4],
}

/// The PC sampler for a console sampler description.
pub fn sampler_x_desc(x: &SamplerX) -> D3D12_SAMPLER_DESC {
    let linear = |f: u32| f == 1 || f == 3;
    let anisotropic = x.max_anisotropy > 1 && (x.filter_min >= 2 || x.filter_mag >= 2);
    let compare = x.comparison.0 > D3D12_COMPARISON_FUNC_NEVER.0 && x.comparison.0 < D3D12_COMPARISON_FUNC_ALWAYS.0 + 1 && x.comparison != D3D12_COMPARISON_FUNC_NONE;
    let reduction = match (compare, x.filter_mode) {
        (true, _) => 1,
        (false, 1) => 2,
        (false, 2) => 3,
        _ => 0,
    };
    let filter = if anisotropic {
        D3D12_FILTER_ANISOTROPIC.0 | reduction << 7
    } else {
        (linear(x.filter_min) as i32) << 4 | (linear(x.filter_mag) as i32) << 2 | (x.filter_mip == 2) as i32 | reduction << 7
    };
    D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER(filter),
        AddressU: x.address[0],
        AddressV: x.address[1],
        AddressW: x.address[2],
        MipLODBias: x.bias.clamp(-16.0, 15.99),
        MaxAnisotropy: x.max_anisotropy.clamp(1, 16),
        ComparisonFunc: if compare { x.comparison } else { D3D12_COMPARISON_FUNC_NEVER },
        BorderColor: x.border,
        MinLOD: x.min_lod,
        MaxLOD: if x.filter_mip == 0 { x.min_lod } else { x.max_lod },
    }
}

/// `CreateSamplerX`.
pub fn sampler_x(desc: *const SamplerX, handle: u64) {
    // SAFETY: the game's description.
    let Some(x) = (unsafe { desc.as_ref() }) else { return };
    sampler(&sampler_x_desc(x), handle);
}

/// A view slot's PC handles for a clear: the shader-visible GPU handle and the CPU handle of the same view in a
/// CPU-only heap.
pub fn clear_handles(gpu_handle: u64, cpu_handle: u64) -> Option<(D3D12_GPU_DESCRIPTOR_HANDLE, D3D12_CPU_DESCRIPTOR_HANDLE)> {
    let (vi, vs) = find(gpu_handle)?;
    let (ci, cs) = find(cpu_handle)?;
    let Pc::Visible { second, covered, .. } = vi.pc else { return None };
    if vs >= covered {
        return None;
    }
    let gpu = heap::with(|h| h.views.gpu(second + vs))?;
    Some((gpu, ci.handle(cs, true)?))
}

/// `CopyDescriptorsSimple`: both views of each slot.
pub fn copy(count: u32, dst: u64, src: u64, kind: D3D12_DESCRIPTOR_HEAP_TYPE) {
    let Some(g) = gpu() else { return };
    let (Some((di, ds)), Some((si, ss))) = (find(dst), find(src)) else {
        log::once("copy outside heaps", "graphics: descriptors copied from or to outside every heap");
        return;
    };
    let count = count.min(di.covered().saturating_sub(ds)).min(si.covered().saturating_sub(ss));
    if count == 0 {
        return;
    }
    let views = kind == D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    let pc_kind = if kind.0 > 3 { D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER } else { kind };
    // The console bytes go along (what the game reads back or copies on into its own tables), then each slot's
    // token names its new place.
    let size = di.size().min(si.size()) as usize;
    for k in 0..count {
        if let (Some(d), Some(s)) = (di.bytes(ds + k), si.bytes(ss + k)) {
            // SAFETY: one slot's bytes between our heaps' committed memories.
            unsafe { std::ptr::copy(s, d, size) };
        }
        di.mark(ds + k);
    }
    if crate::inspect::on() {
        let mut b = BUFFERS.lock();
        for k in 0..count {
            match b.get(&(si.address, ss + k)).copied() {
                Some(v) => b.insert((di.address, ds + k), v),
                None => b.insert((di.address, ds + k), (u64::MAX, 0)),
            };
        }
        let mut t = TEXTURE_VIEWS.lock();
        for k in 0..count {
            match t.get(&(si.address, ss + k)).copied() {
                Some(v) => t.insert((di.address, ds + k), v),
                None => t.remove(&(di.address, ds + k)),
            };
        }
    }
    for second in if views { &[false, true][..] } else { &[false][..] } {
        if let (Some(d), Some(s)) = (di.handle(ds, *second), si.handle(ss, *second)) {
            // SAFETY: copies between CPU handles of ours, `count` slots each.
            unsafe { g.device.CopyDescriptorsSimple(count, d, s, pc_kind) };
            di.publish(ds, *second, count);
        }
    }
}

/// The PC heap indices a bound console heap's slot 0 has: (first range, second range).
/// The PC heap indices a bound console heap's slot 0 has (first range, second range) and how many slots are
/// covered (the null slot is the next).
pub fn bound(info: &Info) -> Option<(u32, u32, u32)> {
    match info.pc {
        Pc::Visible { first, second, covered } => Some((first, second, covered + info.tables())),
        Pc::Cpu(_) => None,
    }
}

/// The PC CPU handle of a render target or depth view at console handle `handle`.
pub fn target(handle: u64) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
    let (info, slot) = find(handle)?;
    info.handle(slot, false)
}
