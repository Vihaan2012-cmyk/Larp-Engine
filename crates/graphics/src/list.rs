//! Command lists, recorded straight into PC command lists on the game's own threads. The console's list
//! object keeps its inline fields where the header's inline code reads them (the put pointers, all null so
//! every call comes here; the CPU state; the root packet headers; the pipeline shadow). Each draw and dispatch
//! hands its programs the console's user data as each stage sees it, and the runtime's words (`abi`).
//!
//! Synchronisation: buffers are console memory (the memory windows), reached by every kind of work, so the
//! game's barriers become global barriers; textures keep the layouts the game's barriers give them.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use base::{gpu::gpu, guard, log};
use shader_compiler::emit::abi;

use crate::bindings::{self, Signature, Value, Visibility};
use crate::descriptors::{self, Info};
use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::pipelines::{self, Stage};
use crate::{allocator, heap, resources, tables};

pub const KIND: Kind = Kind { interface: "ID3D12GraphicsCommandList8", table: "D3D12GraphicsCommandList8", slots: tables::D3D12_GRAPHICS_COMMAND_LIST8 };

/// The console's list fields, then ours.
#[repr(C)]
pub struct List {
    kind: D3D12_COMMAND_LIST_TYPE,
    _pad: u32,
    putter: [usize; 5],
    reserved: [u32; 64],
    cpu_state: [u8; 4],
    graphics_headers: [u32; 128],
    compute_headers: [u32; 128],
    pso_shadow: [u32; 8],
    pub rec: Recorder,
}

#[derive(Default)]
struct Bindings {
    sig: Option<Arc<Signature>>,
    values: HashMap<u32, Value>,
}

pub struct Recorder {
    pc: ID3D12GraphicsCommandList7,
    open: bool,
    /// What this recording records into (`arena`), its list type, and the GPU's progress on its last submission.
    memory: crate::arena::Memory,
    kind: D3D12_COMMAND_LIST_TYPE,
    last: crate::arena::Done,
    graphics: Bindings,
    compute: Bindings,
    heaps: [Option<Arc<Info>>; 2],
    pipeline: Option<(Stage, Arc<pipelines::Built>, [u32; 2])>,
    bound_pipeline: usize,
    /// The game's pipeline object set last (for its name in markers).
    pipeline_object: usize,
    topology: D3D_PRIMITIVE_TOPOLOGY,
    exchange_epoch: u32,
    /// Ranges this recording writes in page windows the CPU also sees (their RAM copies are read again once
    /// the GPU has run it).
    writes: Vec<(u64, u64)>,
    /// This list's slot in the trail (`trail`).
    trail: Option<u32>,
    /// This recording's GPU timestamps (`timing`).
    marks: crate::timing::Marks,
    /// Values this recording writes to memory (address, value), which other queues' lists may wait for.
    signals: Vec<(u64, u64)>,
    /// Waits on memory in this recording: address, comparison, reference.
    waits: Vec<(u64, D3D12_COMPARISON_FUNC, u64)>,
    /// The game's render target handles bound now (`inspect`).
    targets: Vec<u64>,
    /// The first viewport and scissor rectangle set (`inspect`).
    viewport: Option<D3D12_VIEWPORT>,
    scissor: Option<RECT>,
    painted: bool,
    /// The game's first vertex buffer view (`inspect`).
    vertex_view: Option<D3D12_VERTEX_BUFFER_VIEW>,
    /// The game's depth target handle bound now (`inspect`).
    depth: Option<u64>,
    /// The game's index buffer view (`inspect`).
    index_view: Option<D3D12_INDEX_BUFFER_VIEW>,
}

/// The view heap slots for views of descriptors held in user dwords, handed out round the ring.
mod inline {
    use base::sync::Lock;

    const RING: u32 = 1 << 17;
    static NEXT: Lock<Option<(u32, u32)>> = Lock::new(None);

    /// `count` consecutive slots of the ring.
    pub fn take(count: u32) -> Option<u32> {
        let mut n = NEXT.lock();
        if n.is_none() {
            *n = Some((crate::heap::with(|h| h.views.ranges.take(RING)).flatten()?, 0));
        }
        let (base, at) = n.as_mut()?;
        if *at + count > RING {
            *at = 0;
        }
        let slot = *base + *at;
        *at += count;
        Some(slot)
    }
}

/// The wave64 exchange buffer the compiled group programs trade lanes through, and its view.
mod exchange {
    use std::sync::OnceLock;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;

    const RECORDS: u32 = 1 << 15;

    pub struct Exchange {
        _buffer: ID3D12Resource,
        pub slot: u32,
        pub mask: u32,
    }

    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Exchange {}
    // SAFETY: as above.
    unsafe impl Sync for Exchange {}

    pub fn get() -> Option<&'static Exchange> {
        static E: OnceLock<Option<Exchange>> = OnceLock::new();
        E.get_or_init(|| {
            let g = base::gpu::gpu()?;
            let bytes = RECORDS as u64 * shader_compiler::emit::EXCHANGE_RECORD as u64;
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut b: Option<ID3D12Resource> = None;
            // SAFETY: a plain buffer and its raw view.
            unsafe {
                g.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &memory::regions::buffer_desc(bytes), D3D12_RESOURCE_STATE_COMMON, None, &mut b).ok()?;
                let b = b?;
                let slot = crate::heap::with(|h| h.views.ranges.take(1)).flatten()?;
                let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (bytes / 4) as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW } },
                };
                crate::heap::with(|h| g.device.CreateUnorderedAccessView(&b, None, Some(&desc), h.views.cpu(slot)));
                Some(Exchange { _buffer: b, slot, mask: RECORDS - 1 })
            }
        })
        .as_ref()
    }
}

fn list<'a>(this: *mut Object<List>) -> Option<&'a mut Recorder> {
    object::cast::<List>(this as *mut c_void, &KIND).map(|l| &mut l.rec)
}

/// Runs `f` on an open list's recorder (nothing on a closed or foreign one).
fn with(this: *mut Object<List>, name: &str, f: impl FnOnce(&mut Recorder)) {
    guard(name, (), || {
        if let Some(r) = list(this)
            && r.open
        {
            f(r)
        }
    })
}

/// The values a closed list of ours writes to memory, and the memory waits in it.
pub fn sync(p: *mut c_void) -> (Vec<(u64, u64)>, Vec<(u64, D3D12_COMPARISON_FUNC, u64)>) {
    object::cast::<List>(p, &KIND).map_or_else(Default::default, |l| (l.rec.signals.clone(), l.rec.waits.clone()))
}

/// A closed list of ours was submitted: the GPU is done with it once `fence` reaches `value`.
/// Waits (up to two seconds) until the GPU has finished a closed list's previous submission: the console runs a
/// list again while it still runs, a PC queue must not (the debug layer refuses it; without it the GPU hangs).
pub fn finish_previous(p: *mut c_void) {
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let Some((fence, value)) = object::cast::<List>(p, &KIND).and_then(|l| l.rec.last.clone()) else { return };
    // SAFETY: plain fence queries and a wait on an event of ours, closed after.
    unsafe {
        if fence.GetCompletedValue() >= value {
            return;
        }
        let Ok(event) = CreateEventW(None, false, false, None) else { return };
        if fence.SetEventOnCompletion(value, event).is_ok() {
            WaitForSingleObject(event, 2000);
        }
        let _ = windows::Win32::Foundation::CloseHandle(event);
    }
    log::once("list rerun", "graphics: a list was run again while its last run was on the GPU (waited for it)");
}

pub fn submitted(p: *mut c_void, fence: &ID3D12Fence, value: u64) {
    if let Some(l) = object::cast::<List>(p, &KIND) {
        l.rec.last = Some((fence.clone(), value));
    }
}

/// A closed list's GPU timings, counted once its queue (ticking `frequency` a second) has run it.
pub fn timings(p: *mut c_void, frequency: u64) -> Option<impl FnOnce() + Send + 'static> {
    object::cast::<List>(p, &KIND)?.rec.marks.take(frequency)
}

/// What a closed list of ours writes where the CPU also sees memory (see `Recorder::writes`).
pub fn writes(p: *mut c_void) -> Vec<(u64, u64)> {
    object::cast::<List>(p, &KIND).map_or_else(Vec::new, |l| l.rec.writes.clone())
}

/// The PC list of a closed list of ours, for `ExecuteCommandLists`.
pub fn closed(p: *mut c_void) -> Option<ID3D12CommandList> {
    let l = object::cast::<List>(p, &KIND)?;
    if l.rec.open {
        log::once("execute open list", "graphics: a list was executed while still open (left out)");
        return None;
    }
    l.rec.pc.cast().ok()
}

impl Drop for Recorder {
    fn drop(&mut self) {
        std::mem::take(&mut self.memory).retire(self.last.take());
    }
}

impl Recorder {
    /// The pipeline's name as a marker, so a removed device's report names the program it stopped in.
    fn marker(&self) {
        if !base::gpu::dred() {
            return;
        }
        let Some(p) = pipelines::of(self.pipeline_object as *mut c_void) else { return };
        let text: Vec<u16> = p.name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a unicode marker string on our open list.
        unsafe { self.pc.SetMarker(0, Some(text.as_ptr() as *const c_void), (text.len() * 2) as u32) };
    }

    /// Marks the start of a draw or dispatch in the trail; `finish` marks its end.
    fn begin(&mut self, what: &'static str, sizes: [u32; 3]) -> u32 {
        self.marks.begin(&self.pc, self.pipeline_object);
        crate::trail::begin(&self.pc, self.trail, crate::trail::Work { what, sizes, pipeline: self.pipeline_object })
    }

    fn finish(&mut self, id: u32) {
        self.marks.end(&self.pc);
        crate::trail::end(&self.pc, self.trail, id);
    }

    /// Notes a GPU write of `[address, address + size)`.
    fn wrote(&mut self, address: u64, size: u64) {
        if address != 0 && memory::views::cpu(address) {
            self.writes.push((address, size));
        }
    }

    fn global_barrier(&self) {
        let g = D3D12_GLOBAL_BARRIER { SyncBefore: D3D12_BARRIER_SYNC_ALL, SyncAfter: D3D12_BARRIER_SYNC_ALL, AccessBefore: D3D12_BARRIER_ACCESS_COMMON, AccessAfter: D3D12_BARRIER_ACCESS_COMMON };
        let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &g } };
        // SAFETY: a barrier on our open list.
        unsafe { self.pc.Barrier(&[group]) };
    }

    fn start(&mut self) {
        let Some(s) = pipelines::service() else { return };
        if self.kind == D3D12_COMMAND_LIST_TYPE_COPY {
            self.bound_pipeline = 0;
            return;
        }
        heap::with(|h| {
            // SAFETY: binds our heaps and root signatures on our open list.
            unsafe {
                self.pc.SetDescriptorHeaps(&[Some(h.views.heap.clone()), Some(h.samplers.heap.clone())]);
            }
        });
        // SAFETY: as above.
        unsafe {
            self.pc.SetComputeRootSignature(&s.driver.root);
            if self.kind == D3D12_COMMAND_LIST_TYPE_DIRECT || self.kind == D3D12_COMMAND_LIST_TYPE_BUNDLE {
                self.pc.SetGraphicsRootSignature(&s.driver.graphics_root);
            }
        }
        self.bound_pipeline = 0;
    }

    /// The runtime's words and the stage's user data, as the programs read them (`abi`).
    fn root(&mut self, compute: bool, stage: Visibility, reads: u32) -> [u32; abi::ROOT_DWORDS as usize] {
        let mut w = [0u32; abi::ROOT_DWORDS as usize];
        let b = if compute { &self.compute } else { &self.graphics };
        let heaps = [self.heaps[0].as_ref().map_or(0, |h| h.address), self.heaps[1].as_ref().map_or(0, |h| h.address)];
        let mut staged: [Option<(u64, descriptors::Staged)>; 2] = [None, None];
        let reserved = if compute { bindings::COMPUTE_RESERVED } else { bindings::GRAPHICS_RESERVED };
        if let Some(sig) = &b.sig {
            // A table in the game's own memory (its bytes copied from heap slots) is staged: its views are copied
            // into the bound heap's table area, and the program's heap words are moved so that the table's own
            // address indexes them (buffers it follows through the bytes, which the GPU reads where the game
            // put them).
            let outside: Vec<u64> = b.values.values().filter_map(|v| match v {
                Value::Table(a) if descriptors::find(*a).is_none() => Some(*a),
                _ => None,
            }).collect();
            let inside = b.values.values().any(|v| matches!(v, Value::Table(a) if descriptors::find(*a).is_some()));
            if !inside {
                for &a in &outside {
                    for (k, h) in self.heaps.iter().enumerate() {
                        let Some(h) = h else { continue };
                        if staged[k].is_some() {
                            continue;
                        }
                        if let Some(st) = descriptors::stage(a, h) {
                            staged[k] = Some((a, st));
                        }
                    }
                }
            } else if !outside.is_empty() {
                log::once("mixed tables", "graphics: a draw binds tables in heaps and in the game's own memory (the latter read as null)");
            }
            let values = &b.values;
            let (user, end) = bindings::user_data(sig, values, reserved, stage, heaps);
            if reads as usize > end + 2 {
                log::once(&format!("reads {reads} > {end}"), &format!("graphics: a program reads {reads} user dwords, its root signature lays out {end} (+2 heap addresses)"));
            }
            w[..bindings::USER_DWORDS].copy_from_slice(&user);
            let buffers = bindings::constant_buffers(sig, reserved, stage);
            if let (Some(first), Some(last)) = (buffers.first(), buffers.last())
                && let Some(base) = inline::take(2 * (last.1 - first.1 + 1) as u32)
            {
                let inline_base = base as i64 - 2 * first.1 as i64;
                w[abi::INLINE_VIEWS as usize] = inline_base as u32;
                heap::with(|h| {
                    for &(param, at) in &buffers {
                        if let Some(Value::View(address)) = values.get(&param) {
                            let slot = (inline_base + 2 * at as i64) as u32;
                            descriptors::constant_view(h.views.cpu(slot), *address, 64 << 10);
                            descriptors::raw_view(h.views.cpu(slot + 1), *address, 64 << 10);
                        }
                    }
                });
            }
        }
        w[abi::MEMORY_BASE as usize] = 0;
        w[abi::LOW_BASE as usize] = memory::low::base() as u32;
        w[abi::MEMORY_WINDOWS as usize] = heap::WINDOWS;
        w[abi::RESOURCE_HEAP as usize] = heaps[0] as u32;
        w[abi::SAMPLER_HEAP as usize] = heaps[1] as u32;
        w[abi::RESOURCE_SHIFT as usize] = descriptors::RESOURCE_SHIFT;
        w[abi::SAMPLER_SHIFT as usize] = descriptors::SAMPLER_SHIFT;
        let nulls = heap::with(|h| (h.null_view, h.null_unordered, h.null_sampler)).unwrap_or_default();
        let (first, second, covered) = self.heaps[0].as_deref().and_then(descriptors::bound).unwrap_or((nulls.0, nulls.1, 0));
        w[abi::RESOURCE_INDEX as usize] = first;
        w[abi::RAW_VIEWS as usize] = first;
        w[abi::CONSTANT_VIEWS as usize] = second;
        w[abi::UAV_INDEX as usize] = second;
        w[abi::RESOURCE_COUNT as usize] = covered;
        let (first, _, covered) = self.heaps[1].as_deref().and_then(descriptors::bound).unwrap_or((nulls.2, 0, 0));
        w[abi::SAMPLER_INDEX as usize] = first;
        w[abi::SAMPLER_COUNT as usize] = covered;
        if let Some((at, st)) = &staged[0] {
            w[abi::RESOURCE_HEAP as usize] = *at as u32;
            w[abi::RESOURCE_INDEX as usize] = st.first;
            w[abi::RAW_VIEWS as usize] = st.first;
            w[abi::CONSTANT_VIEWS as usize] = st.second;
            w[abi::UAV_INDEX as usize] = st.second;
            w[abi::RESOURCE_COUNT as usize] = st.count;
        }
        if let Some((at, st)) = &staged[1] {
            w[abi::SAMPLER_HEAP as usize] = *at as u32;
            w[abi::SAMPLER_INDEX as usize] = st.first;
            w[abi::SAMPLER_COUNT as usize] = st.count;
        }
        w[abi::LITERAL_SAMPLERS as usize] = crate::samplers::literal_base();
        if let Some(e) = exchange::get() {
            self.exchange_epoch = self.exchange_epoch.wrapping_add(1);
            w[abi::EXCHANGE as usize] = e.slot;
            w[abi::EPOCH as usize] = self.exchange_epoch;
            w[abi::EXCHANGE_MASK as usize] = e.mask;
        }
        w
    }

    /// Sets the pipeline and every stage's words before a draw; false when the draw cannot run.
    /// `LARP_INSPECT` with `LARP_STATS`: the first indexed draws of a counted pipeline, their indices and the
    /// vertices they name (the 16-byte UI layout: positions at byte 8), as the CPU sees them.
    fn show_indexed(&self, count: u32, first: u32, base: i32) {
        static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let name = self.pipeline_name();
        if !crate::inspect::stats::wanted(&name) || SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 40 {
            return;
        }
        let (Some(ib), Some(vb)) = (self.index_view, self.vertex_view) else {
            log::line(&format!("inspect: {name} indexed {count} from {first} base {base}: index buffer {:?} vertex buffer {:?}", self.index_view.map(|v| v.BufferLocation), self.vertex_view.map(|v| v.BufferLocation)));
            return;
        };
        let wide = ib.Format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;
        let step = if wide { 4 } else { 2 };
        let n = count.min(12) as u64;
        let Some(at) = memory::resolve(ib.BufferLocation + first as u64 * step) else { return };
        // SAFETY: the game's index memory as the CPU sees it (mapped, as `resolve` found).
        let idx: Vec<u32> = (0..n).map(|k| unsafe { if wide { *((at + 4 * k) as *const u32) } else { *((at + 2 * k) as *const u16) as u32 } }).collect();
        let verts: Vec<String> = idx
            .iter()
            .map(|&i| {
                let v = vb.BufferLocation + (base as i64 + i as i64) as u64 * vb.StrideInBytes as u64;
                match memory::resolve(v + 8) {
                    // SAFETY: as above, for vertex memory.
                    Some(p) => unsafe { format!("({:.0},{:.0})", *(p as *const f32), *((p + 4) as *const f32)) },
                    None => "?".into(),
                }
            })
            .collect();
        log::line(&format!("inspect: {name} indexed {count} from {first} base {base}: ib {:#x} vb {:#x} stride {} indices {idx:?} positions {}", ib.BufferLocation, vb.BufferLocation, vb.StrideInBytes, verts.join(" ")));
    }

    /// `LARP_INSPECT` with `LARP_STATS`: the first draws of a counted pipeline and the positions of their first
    /// vertices (the 16-byte UI layout: positions at byte 8), as the CPU sees them.
    fn show_vertices(&self, count: u32, first: u32) {
        static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let name = self.pipeline_name();
        if !crate::inspect::stats::wanted(&name) || SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 60 {
            return;
        }
        let Some(vb) = self.vertex_view else { return };
        let verts: Vec<String> = (0..count.min(12) as u64)
            .map(|k| {
                let v = vb.BufferLocation + (first as u64 + k) * vb.StrideInBytes as u64;
                match memory::resolve(v + 8) {
                    // SAFETY: the game's vertex memory as the CPU sees it (mapped, as `resolve` found).
                    Some(p) => unsafe { format!("({:.0},{:.0})", *(p as *const f32), *((p + 4) as *const f32)) },
                    None => "?".into(),
                }
            })
            .collect();
        log::line(&format!("inspect: {name} draws {count} from {first}: vb {:#x} stride {} positions {}", vb.BufferLocation, vb.StrideInBytes, verts.join(" ")));
    }

    /// A UI fill draw's vertices (`icons`), as the CPU sees them; None past 64K of them.
    fn fill_vertices(&self, count: u32, first: u32, base: i32, indexed: bool) -> Option<Vec<crate::icons::Vertex>> {
        let vb = self.vertex_view?;
        if count > 1 << 16 || vb.StrideInBytes != 16 {
            return None;
        }
        let index = |k: u64| -> Option<u64> {
            if !indexed {
                return Some(first as u64 + k);
            }
            let ib = self.index_view?;
            let wide = ib.Format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;
            let at = memory::resolve(ib.BufferLocation + (first as u64 + k) * if wide { 4 } else { 2 })?;
            // SAFETY: the game's index memory as the CPU sees it (mapped, as `resolve` found).
            let i = unsafe { if wide { *(at as *const u32) as i64 } else { *(at as *const u16) as i64 } };
            Some((i + base as i64) as u64)
        };
        (0..count as u64)
            .map(|k| {
                let at = memory::resolve(vb.BufferLocation + index(k)? * 16)?;
                // SAFETY: the game's vertex memory as the CPU sees it (mapped, as `resolve` found).
                Some(crate::icons::Vertex::read(unsafe { std::slice::from_raw_parts(at as *const u8, 16) }))
            })
            .collect()
    }

    /// A UI fill draw's shape entries (`icons`): four float4s a shape in the buffer its first root parameter names.
    fn fill_entries(&self) -> impl Fn(u32) -> Option<crate::icons::Entries> + use<> {
        let buffer = match self.graphics.values.get(&0) {
            Some(bindings::Value::View(a)) => Some(*a),
            Some(bindings::Value::Table(a)) => memory::resolve(*a).map(|p| {
                // SAFETY: the table's first view as the CPU sees it.
                let w = unsafe { std::slice::from_raw_parts(p as *const u32, 4) };
                w[0] as u64 | ((w[1] & 0xFFFF) as u64) << 32
            }),
            _ => None,
        };
        move |shape: u32| {
            let at = memory::resolve(buffer? + shape as u64 * 64)?;
            // SAFETY: the shape's four entries as the CPU sees them.
            let f = unsafe { std::slice::from_raw_parts(at as *const f32, 16) };
            Some(std::array::from_fn(|r| [f[4 * r], f[4 * r + 1], f[4 * r + 2], f[4 * r + 3]]))
        }
    }

    /// A UI fill draw with button icons while the keyboard is in use: the draw without the icons' triangles, then
    /// a key cap in each one's place (`icons`). False when the draw is to be made as it is.
    fn draw_caps(&mut self, count: u32, instances: u32, first: u32, base: i32, indexed: bool, first_instance: u32) -> bool {
        if crate::icons::probe_on() {
            if self.pipeline_name().contains(crate::icons::FILL)
                && let Some(v) = self.fill_vertices(count, first, base, indexed)
            {
                crate::icons::probe(&v, self.fill_entries());
            }
            return false;
        }
        if !crate::icons::active() || instances != 1 || self.topology != D3D_PRIMITIVE_TOPOLOGY(4) {
            return false;
        }
        let Some(caps) = pipelines::of(self.pipeline_object as *mut c_void).and_then(|p| p.pc.caps()) else { return false };
        let Some(v) = self.fill_vertices(count, first, base, indexed) else { return false };
        let Some(plan) = crate::icons::plan(&v, self.fill_entries()) else { return false };
        let Some(art) = crate::icons::art::get() else { return false };
        let words: Vec<u64> = plan
            .caps
            .iter()
            .map(|c| {
                let at = self.memory.take(size_of::<crate::icons::Words>() as u64, 256);
                if at == 0 {
                    return 0;
                }
                // SAFETY: allocator memory of ours, the size of the words.
                unsafe { (at as *mut crate::icons::Words).write(crate::icons::Words::of(c, art)) };
                memory::windows::pc_address(at)
            })
            .collect();
        if words.contains(&0) {
            return false;
        }
        // SAFETY: draws on our open list: the game's, in parts, then ours with its own pipeline and words (the
        // next draw sets the game's pipeline and words again).
        unsafe {
            for &(s, n) in &plan.keep {
                if indexed {
                    self.pc.DrawIndexedInstanced(n, 1, first + s, base, first_instance);
                } else {
                    self.pc.DrawInstanced(n, 1, first + s, first_instance);
                }
            }
            self.pc.SetPipelineState(&caps);
            self.bound_pipeline = caps.as_raw() as usize;
            for &w in &words {
                self.pc.SetGraphicsRootConstantBufferView(0, w);
                self.pc.SetGraphicsRootConstantBufferView(2, w);
                self.pc.DrawInstanced(6, 1, 0, 0);
            }
        }
        true
    }

    fn pipeline_name(&self) -> String {
        pipelines::of(self.pipeline_object as *mut c_void).map_or_else(|| format!("{:#x}", self.pipeline_object), |p| p.name.clone())
    }

    /// Logs, once per pipeline and reason, a draw or dispatch the PC cannot run, and counts them all.
    fn left_out(&self, why: &str) {
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let name = pipelines::of(self.pipeline_object as *mut c_void).map_or_else(|| format!("{:#x}", self.pipeline_object), |p| p.name.clone());
        log::once(&format!("left out {why} {name}"), &format!("graphics: work left out ({why}): pipeline {name} ({n} left out so far)"));
    }

    fn draw_state(&mut self) -> bool {
        if self.pipeline.as_ref().is_some_and(|(_, built, _)| built.building()) {
            static WAITED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = WAITED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                log::line(&format!("graphics: {n} draws left out while their pipelines build"));
            }
            return false;
        }
        let (mesh, pso, reads) = match self.pipeline.clone().map(|(stage, built, reads)| (stage, built.pc(), reads)) {
            Some((Stage::Graphics { mesh }, Some(pso), reads)) => (mesh, pso, reads),
            Some((Stage::Graphics { .. }, None, _)) => {
                self.left_out("pipeline not built");
                return false;
            }
            Some(_) => {
                self.left_out("a compute pipeline set for a draw");
                return false;
            }
            None => {
                self.left_out("no pipeline");
                return false;
            }
        };
        if self.graphics.sig.is_none() {
            self.left_out("no root signature");
            return false;
        }
        crate::inspect::drawn(&self.targets, self.pipeline_object);
        if crate::inspect::on() {
            let name = pipelines::of(self.pipeline_object as *mut c_void).map_or_else(|| format!("{:#x}", self.pipeline_object), |p| p.name.clone());
            let v = self.viewport.map(|v| format!("{}x{} at {},{} depth {}-{}", v.Width, v.Height, v.TopLeftX, v.TopLeftY, v.MinDepth, v.MaxDepth));
            let sc = self.scissor.map(|r| format!("{},{}-{},{}", r.left, r.top, r.right, r.bottom));
            if crate::inspect::skip(&name) {
                return false;
            }
            if !self.painted && crate::inspect::paint(&name) {
                self.painted = true;
                for &h in &self.targets {
                    if let Some(at) = descriptors::target(h) {
                        // SAFETY: a clear of a bound target of ours.
                        unsafe { self.pc.ClearRenderTargetView(at, &[1.0, 0.0, 0.0, 1.0], None) };
                    }
                }
            }
            if let (Some(v), true) = (self.vertex_view, crate::inspect::stats::wanted(&name)) {
                let mut bytes = [0u8; 96];
                if let Some(at) = memory::resolve(v.BufferLocation) {
                    // SAFETY: the game's vertex memory as the CPU sees it (mapped, as `resolve` found).
                    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), 96) };
                }
                let window = memory::windows::locate(v.BufferLocation).map(|(w, o)| format!("window {w:?} +{o:#x}"));
                log::once(&format!("inspect vb {:#x}", v.BufferLocation), &format!("inspect: {name} vertices at {:#x} ({} bytes, stride {}) {window:?}: {:02x?}", v.BufferLocation, v.SizeInBytes, v.StrideInBytes, bytes));
            }
            if crate::inspect::stats::wanted(&name) {
                if let Some(sig) = &self.graphics.sig {
                    let mut parts = Vec::new();
                    for (i, (param, seen)) in sig.params.iter().enumerate() {
                        let value = match self.graphics.values.get(&(i as u32)) {
                            Some(bindings::Value::View(a)) => {
                                let mut f = [0f32; 16];
                                if let Some(at) = memory::resolve(*a) {
                                    // SAFETY: the game's constants as the CPU sees them (mapped, as `resolve` found).
                                    unsafe { std::ptr::copy_nonoverlapping(at as *const f32, f.as_mut_ptr(), 16) };
                                }
                                format!("view {a:#x} {:?}", memory::windows::locate(*a).map(|(_, o)| o)) + &format!(" {f:?}")
                            }
                            Some(bindings::Value::Constants(w)) => format!("constants {:x?}", &w[..w.len().min(8)]),
                            Some(bindings::Value::Table(a)) => {
                                let mut w = [0u32; 32];
                                if let Some(at) = memory::resolve(*a) {
                                    // SAFETY: the game's table memory as the CPU sees it (mapped, as `resolve` found).
                                    unsafe { std::ptr::copy_nonoverlapping(at as *const u32, w.as_mut_ptr(), 32) };
                                }
                                let heap = descriptors::find(*a).map(|(i, slot)| format!("heap {:#x} type {} count {} slot {slot}", i.address, i.desc.Type.0, i.desc.NumDescriptors));
                                let bound = self.heaps[0].as_ref().map(|h| format!("{:#x}..+{}", h.address, h.desc.NumDescriptors));
                                let mut cbs = String::new();
                                for k in 0..4u64 {
                                    if let Some(t) = descriptors::token_at(*a + 32 * k) {
                                        if let Some(&(ba, bs)) = descriptors::BUFFERS.lock().get(&(t.heap as u64, t.slot)) {
                                            let mut f = [0f32; 8];
                                            let mut g = [0f32; 16];
                                            if let Some(at) = memory::resolve(ba) {
                                                // SAFETY: the game's constants as the CPU sees them (mapped, as `resolve` found).
                                                unsafe {
                                                    std::ptr::copy_nonoverlapping(at as *const f32, f.as_mut_ptr(), 8);
                                                    if bs >= 0x1a0 {
                                                        std::ptr::copy_nonoverlapping((at + 0x160) as *const f32, g.as_mut_ptr(), 16);
                                                    }
                                                }
                                            }
                                            cbs += &format!(" | slot {k}: buffer {ba:#x} ({bs} bytes) {f:?} @0x160 {g:?}");
                                        }
                                        if let Some(&(ta, w, h, f)) = descriptors::TEXTURE_VIEWS.lock().get(&(t.heap as u64, t.slot)) {
                                            // How much of the texture's console memory the CPU sees non-zero (data the game wrote
                                            // there itself).
                                            let mut nonzero = 0usize;
                                            if let Some(p) = memory::resolve(ta) {
                                                let n = (w as usize * h as usize).min(4 << 20);
                                                // SAFETY: the texture's console memory as the CPU sees it (mapped, as `resolve` found).
                                                nonzero = unsafe { std::slice::from_raw_parts(p as *const u8, n) }.iter().filter(|&&b| b != 0).count();
                                            }
                                            cbs += &format!(" | slot {k}: texture {ta:#x} {w}x{h} format {f} ({nonzero} non-zero bytes in its memory)");
                                        }
                                    }
                                }
                                format!("table {a:#x} in {heap:?} (bound heap {bound:?}) {w:08x?}{cbs}")
                            }
                            None => "unset".into(),
                        };
                        parts.push(format!("{i}: {param:?}/{seen:?} {value}"));
                    }
                    log::once(&format!("inspect root {name}"), &format!("inspect: {name} root: {}", parts.join("; ")));
                }
            }
            log::once(&format!("inspect draw {name} {v:?} {sc:?}"), &format!("inspect: {name} draws with viewport {v:?}, scissor {sc:?}, topology {}, {} targets, depth target {:?}", self.topology.0, self.targets.len(), self.depth.map(|d| descriptors::target(d).is_some())));
        }
        if self.bound_pipeline != pso.as_raw() as usize {
            // SAFETY: our pipeline on our open list.
            unsafe { self.pc.SetPipelineState(&pso) };
            self.bound_pipeline = pso.as_raw() as usize;
            self.marker();
        }
        let first = if mesh { Visibility::MESH } else { Visibility::VERTEX };
        let a = self.root(false, first, reads[0]);
        let b = self.root(false, Visibility::PIXEL, reads[1]);
        // Each stage's words are a root constant buffer (`pipelines::driver::graphics_root_signature`), written
        // into the list's allocator memory.
        for (param, words) in [(if mesh { 1 } else { 0 }, &a), (2, &b)] {
            let at = self.memory.take(abi::ROOT_DWORDS as u64 * 4, 256);
            let pc = memory::windows::pc_address(at);
            if at == 0 || pc == 0 {
                log::once("root words", "graphics: no memory for a draw's words (draw left out)");
                return false;
            }
            // SAFETY: allocator memory of ours, the size of the words; then its GPU address as a root constant
            // buffer of our graphics root signature.
            unsafe {
                std::ptr::copy_nonoverlapping(words.as_ptr(), at as *mut u32, words.len());
                self.pc.SetGraphicsRootConstantBufferView(param, pc);
            }
        }
        true
    }

    /// Indirect work whose records also change root arguments: our pre-pass writes each command's words and PC
    /// record (`indirect`), then the PC signature executes them.
    fn indirect_with_roots(&mut self, sig: &crate::indirect::Signature, max: u32, args: u64, count: Option<u64>) {
        use crate::indirect::Root;
        let (Some(t), Some(s)) = (crate::uploads::tools(), pipelines::service()) else { return };
        let Some(prepass) = t.indirect.clone() else { return };
        let graphics = sig.work.graphics();
        let mesh = matches!(self.pipeline, Some((Stage::Graphics { mesh: true }, _, _)));
        let Some(pc_sig) = sig.pre_pass(mesh) else { return };
        let ready = if graphics { self.draw_state() } else { self.dispatch_state(0, 0) };
        if !ready || max == 0 {
            return;
        }
        let (stages, reserved): (Vec<Visibility>, usize) = if graphics {
            (vec![if mesh { Visibility::MESH } else { Visibility::VERTEX }, Visibility::PIXEL], bindings::GRAPHICS_RESERVED)
        } else {
            (vec![Visibility::ALL], bindings::COMPUTE_RESERVED)
        };
        let reads = self.pipeline.as_ref().map_or([0, 0], |p| p.2);
        let templates: Vec<[u32; abi::ROOT_DWORDS as usize]> = stages.iter().enumerate().map(|(k, &st)| self.root(!graphics, st, reads[k.min(1)])).collect();
        let b = if graphics { &self.graphics } else { &self.compute };
        let Some(root_sig) = b.sig.clone() else { return };
        // Patches: (record offset, stage | kind << 8, user dword, count).
        let mut patches: Vec<[u32; 4]> = Vec::new();
        for (k, &st) in stages.iter().enumerate() {
            for root in &sig.roots {
                let (offset, param, kind, dest, n) = match *root {
                    Root::Constants { offset, param, dest, count } => (offset, param, 0, dest, count),
                    Root::ConstantBuffer { offset, param } => (offset, param, 1, 0, 4),
                    Root::View { offset, param } => (offset, param, 0, 0, 2),
                };
                if let Some(at) = bindings::position(&root_sig, reserved, st, param) {
                    let at = at as u32 + dest;
                    if at + n <= bindings::USER_DWORDS as u32 {
                        patches.push([offset, k as u32 | kind << 8, at, n]);
                    }
                }
            }
            if !graphics {
                patches.push([sig.work_offset, k as u32, abi::GROUPS_X, 1]);
                patches.push([sig.work_offset + 4, k as u32, abi::GROUPS_Y, 1]);
            }
        }
        let n_stages = stages.len() as u32;
        let words_bytes = if graphics { max as u64 * n_stages as u64 * 256 } else { 0 };
        let record_stride = sig.record_stride() as u64;
        let template_bytes = (n_stages * abi::ROOT_DWORDS * 4) as u64;
        let patch_bytes = (patches.len() * 16) as u64;
        let total = 256 + template_bytes.next_multiple_of(256) + patch_bytes.next_multiple_of(256) + words_bytes + max as u64 * record_stride;
        let base = self.memory.take(total, 256);
        if base == 0 || (base >> 32) != ((base + total - 1) >> 32) {
            log::once("indirect memory", "graphics: no memory for an indirect pre-pass (left out)");
            return;
        }
        let template_at = base;
        let patch_at = template_at + template_bytes.next_multiple_of(256);
        let words_at = patch_at + patch_bytes.next_multiple_of(256);
        let records_at = words_at + words_bytes;
        // SAFETY: allocator memory of ours, `total` bytes from `base`.
        unsafe {
            for (k, t) in templates.iter().enumerate() {
                std::ptr::copy_nonoverlapping(t.as_ptr(), (template_at as *mut u32).add(k * abi::ROOT_DWORDS as usize), t.len());
            }
            std::ptr::copy_nonoverlapping(patches.as_ptr() as *const u32, patch_at as *mut u32, patches.len() * 4);
        }
        let words_va = memory::windows::pc_address(words_at);
        let window = |address: u64| (address >> 32) as u32;
        let low = |address: u64| address as u32;
        let params: [u32; 20] = [
            window(args), low(args), sig.stride, count.map_or(0, window), count.map_or(0, low), max, count.is_some() as u32,
            window(base), low(template_at), low(patch_at), patches.len() as u32, n_stages, low(words_at), low(records_at), record_stride as u32,
            sig.work_offset, sig.work.dwords(), graphics as u32, words_va as u32, (words_va >> 32) as u32,
        ];
        let Some((records, records_offset)) = memory::windows::locate(records_at) else { return };
        let counted = count.and_then(memory::windows::locate);
        // SAFETY: our pre-pass over our windows, then the PC signature over its records, on our open list.
        unsafe {
            self.global_barrier();
            self.pc.SetComputeRootSignature(&t.root);
            self.pc.SetPipelineState(&prepass);
            self.pc.SetComputeRoot32BitConstants(0, 20, params.as_ptr() as *const c_void, 0);
            self.pc.Dispatch(max.div_ceil(64), 1, 1);
            self.global_barrier();
            self.pc.SetComputeRootSignature(&s.driver.root);
            self.bound_pipeline = 0;
            let ready = if graphics { self.draw_state() } else { self.dispatch_state(0, 0) };
            if ready {
                let id = self.begin("indirect with roots, up to", [max, 1, 1]);
                self.pc.ExecuteIndirect(&pc_sig, max, &records, records_offset, counted.as_ref().map(|(c, _)| c), counted.as_ref().map_or(0, |(_, o)| *o));
                self.finish(id);
            }
        }
    }

    fn dispatch_state(&mut self, x: u32, y: u32) -> bool {
        let (pso, reads) = match self.pipeline.clone().map(|(stage, built, reads)| (stage, built.pc(), reads)) {
            Some((Stage::Compute, Some(pso), reads)) => (pso, reads),
            Some((Stage::Compute, None, _)) => {
                self.left_out("compute pipeline not built");
                return false;
            }
            Some(_) => {
                self.left_out("a graphics pipeline set for a dispatch");
                return false;
            }
            None => {
                self.left_out("no compute pipeline");
                return false;
            }
        };
        if self.compute.sig.is_none() {
            self.left_out("no compute root signature");
            return false;
        }
        if self.bound_pipeline != pso.as_raw() as usize {
            // SAFETY: our pipeline on our open list.
            unsafe { self.pc.SetPipelineState(&pso) };
            self.bound_pipeline = pso.as_raw() as usize;
            self.marker();
        }
        let mut w = self.root(true, Visibility::ALL, reads[0]);
        w[abi::GROUPS_X as usize] = x;
        w[abi::GROUPS_Y as usize] = y;
        // SAFETY: root constants of our compute root signature.
        unsafe { self.pc.SetComputeRoot32BitConstants(0, abi::ROOT_DWORDS, w.as_ptr() as *const c_void, 0) };
        true
    }
}

extern "system" fn get_type(this: *mut Object<List>) -> D3D12_COMMAND_LIST_TYPE {
    guard("GetType", D3D12_COMMAND_LIST_TYPE_DIRECT, || object::cast::<List>(this as *mut c_void, &KIND).map_or(D3D12_COMMAND_LIST_TYPE_DIRECT, |l| l.kind))
}

extern "system" fn close(this: *mut Object<List>) -> i32 {
    guard("ID3D12GraphicsCommandList::Close", E_FAIL, || {
        let Some(r) = list(this) else { return E_INVALIDARG };
        if !r.open {
            return E_FAIL;
        }
        r.open = false;
        r.marks.resolve(&r.pc);
        // SAFETY: closes our open list.
        unsafe { r.pc.Close() }.map_or_else(|e| {
            log::line(&format!("graphics: a list did not close: {e}"));
            e.code().0
        }, |_| 0)
    })
}

fn reset_to(r: &mut Recorder, allocator: *mut c_void, pipeline: *mut c_void) -> i32 {
    if allocator::of(allocator).is_none() {
        return E_INVALIDARG;
    }
    if r.open {
        // SAFETY: closes our list before it is reset (D3D12 refuses a reset of an open list).
        let _ = unsafe { r.pc.Close() };
    }
    let old = std::mem::replace(&mut r.memory, crate::arena::Memory::fresh(r.kind));
    old.retire(r.last.take());
    let Some(pc) = r.memory.pc.clone() else { return E_FAIL };
    // SAFETY: resets our list on a command allocator of its own.
    if let Err(e) = unsafe { r.pc.Reset(&pc, None) } {
        log::line(&format!("graphics: a list reset was refused: {e}"));
        return e.code().0;
    }
    r.open = true;
    r.graphics = Bindings::default();
    r.compute = Bindings::default();
    r.heaps = [None, None];
    r.writes.clear();
    r.signals.clear();
    r.waits.clear();
    r.marks = crate::timing::Marks::fresh();
    r.pipeline = pipelines::of(pipeline).map(|p| (p.stage, p.pc.clone(), p.user));
    r.pipeline_object = pipeline as usize;
    r.painted = false;
    r.start();
    0
}

extern "system" fn reset(this: *mut Object<List>, allocator: *mut c_void, pipeline: *mut c_void) -> i32 {
    guard("ID3D12GraphicsCommandList::Reset", E_FAIL, || list(this).map_or(E_INVALIDARG, |r| reset_to(r, allocator, pipeline)))
}

extern "system" fn reset_x(this: *mut Object<List>, allocator: *mut c_void, pipeline: *mut c_void, _flags: u32) -> i32 {
    reset(this, allocator, pipeline)
}

extern "system" fn clear_state(_this: *mut Object<List>, _pipeline: *mut c_void) {}

extern "system" fn draw_instanced(this: *mut Object<List>, vertices: u32, instances: u32, first_vertex: u32, first_instance: u32) {
    with(this, "DrawInstanced", |r| {
        if r.draw_state() {
            if crate::inspect::on() {
                r.show_vertices(vertices, first_vertex);
            }
            let id = r.begin("draw vertices x instances", [vertices, instances, 1]);
            let q = crate::inspect::on().then(|| crate::inspect::stats::begin(&r.pc, &r.pipeline_name())).flatten();
            if !r.draw_caps(vertices, instances, first_vertex, 0, false, first_instance) {
                // SAFETY: a draw on our open list.
                unsafe { r.pc.DrawInstanced(vertices, instances, first_vertex, first_instance) };
            }
            crate::inspect::stats::end(&r.pc, q);
            r.finish(id);
        }
    })
}

extern "system" fn draw_indexed_instanced(this: *mut Object<List>, indices: u32, instances: u32, first_index: u32, base_vertex: i32, first_instance: u32) {
    with(this, "DrawIndexedInstanced", |r| {
        if r.draw_state() {
            if crate::inspect::on() {
                r.show_indexed(indices, first_index, base_vertex);
            }
            let id = r.begin("draw indices x instances", [indices, instances, 1]);
            let q = crate::inspect::on().then(|| crate::inspect::stats::begin(&r.pc, &r.pipeline_name())).flatten();
            if !r.draw_caps(indices, instances, first_index, base_vertex, true, first_instance) {
                // SAFETY: a draw on our open list.
                unsafe { r.pc.DrawIndexedInstanced(indices, instances, first_index, base_vertex, first_instance) };
            }
            crate::inspect::stats::end(&r.pc, q);
            r.finish(id);
        }
    })
}

extern "system" fn dispatch(this: *mut Object<List>, x: u32, y: u32, z: u32) {
    with(this, "Dispatch", |r| {
        if x.max(y).max(z) > 65535 {
            log::once("dispatch size", &format!("graphics: dispatch of {x}x{y}x{z} groups left out (over the PC's limit)"));
            return;
        }
        if r.dispatch_state(x, y) {
            let id = r.begin("dispatch", [x, y, z]);
            // SAFETY: a dispatch on our open list.
            unsafe { r.pc.Dispatch(x, y, z) };
            r.finish(id);
        }
    })
}

extern "system" fn dispatch_x(this: *mut Object<List>, x: u32, y: u32, z: u32, _flags: u32) {
    dispatch(this, x, y, z)
}

extern "system" fn dispatch_mesh(this: *mut Object<List>, x: u32, y: u32, z: u32) {
    with(this, "DispatchMesh", |r| {
        if r.draw_state() {
            let id = r.begin("mesh dispatch", [x, y, z]);
            // SAFETY: a mesh dispatch on our open list.
            unsafe { r.pc.DispatchMesh(x, y, z) };
            r.finish(id);
        }
    })
}

/// A buffer resource's PC window and offset (`offset` bytes into it).
fn buffer_at(resource: *mut c_void, offset: u64) -> Option<(ID3D12Resource, u64)> {
    let r = resources::of(resource)?;
    if !r.is_buffer() {
        return None;
    }
    memory::windows::locate(r.address + offset)
}

extern "system" fn copy_buffer_region(this: *mut Object<List>, dst: *mut c_void, dst_offset: u64, src: *mut c_void, src_offset: u64, bytes: u64) {
    with(this, "CopyBufferRegion", |r| {
        let (Some((d, dof)), Some((s, sof))) = (buffer_at(dst, dst_offset), buffer_at(src, src_offset)) else { return };
        let (Some(dr), Some(sr)) = (resources::of(dst), resources::of(src)) else { return };
        let bytes = bytes.min(memory::windows::room(dr.address + dst_offset)).min(memory::windows::room(sr.address + src_offset));
        r.wrote(dr.address + dst_offset, bytes);
        r.global_barrier();
        // SAFETY: a copy between our windows on our open list.
        unsafe { r.pc.CopyBufferRegion(&d, dof, &s, sof, bytes) };
        r.global_barrier();
    })
}

extern "system" fn copy_memory(this: *mut Object<List>, dst: u64, src: u64, bytes: u64, _flags: u32) {
    with(this, "CopyMemoryToMemoryX", |r| {
        let (Some((d, dof)), Some((s, sof))) = (memory::windows::locate(dst), memory::windows::locate(src)) else { return };
        let bytes = bytes.min(memory::windows::room(dst)).min(memory::windows::room(src));
        r.wrote(dst, bytes);
        r.global_barrier();
        // SAFETY: a copy between our windows on our open list.
        unsafe { r.pc.CopyBufferRegion(&d, dof, &s, sof, bytes) };
        r.global_barrier();
    })
}

/// Fills `bytes` at console address `dst` with `pattern` repeated: the pattern is written into the list's
/// allocator memory by the CPU and copied there by the GPU.
fn fill(r: &mut Recorder, dst: u64, bytes: u64, pattern: &[u8]) {
    r.wrote(dst, bytes);
    let mut done = 0;
    while done < bytes {
        let chunk = (bytes - done).min(4 << 20).min(memory::windows::room(dst + done));
        if chunk == 0 {
            return;
        }
        let staging = r.memory.take(chunk, 256);
        if staging == 0 {
            return;
        }
        // SAFETY: allocator memory of `chunk` bytes, ours until the allocator is reset.
        let s = unsafe { std::slice::from_raw_parts_mut(staging as *mut u8, chunk as usize) };
        for (k, b) in s.iter_mut().enumerate() {
            *b = pattern[(done as usize + k) % pattern.len()];
        }
        let (Some((d, dof)), Some((src, sof))) = (memory::windows::locate(dst + done), memory::windows::locate(staging)) else { return };
        // SAFETY: a copy between our windows on our open list.
        unsafe { r.pc.CopyBufferRegion(&d, dof, &src, sof, chunk) };
        done += chunk;
    }
}

extern "system" fn fill32(this: *mut Object<List>, dst: u64, bytes: u64, value: u32, _flags: u32) {
    with(this, "FillMemoryWith32BitValueX", |r| {
        r.global_barrier();
        fill(r, dst, bytes, &value.to_le_bytes());
        r.global_barrier();
    })
}

extern "system" fn fill64(this: *mut Object<List>, dst: u64, bytes: u64, value: u64, _flags: u32) {
    with(this, "FillMemoryWith64BitValueX", |r| {
        r.global_barrier();
        fill(r, dst, bytes, &value.to_le_bytes());
        r.global_barrier();
    })
}

fn write_immediate(r: &mut Recorder, address: u64, words: &[u32]) {
    let params: Vec<D3D12_WRITEBUFFERIMMEDIATE_PARAMETER> = words.iter().enumerate().map(|(k, &v)| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: memory::windows::pc_address(address + 4 * k as u64), Value: v }).collect();
    if params.iter().any(|p| p.Dest == 0) {
        return;
    }
    r.wrote(address, 4 * words.len() as u64);
    let modes = vec![D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT; params.len()];
    // SAFETY: immediate writes into our windows on our open list.
    unsafe { r.pc.WriteBufferImmediate(params.len() as u32, params.as_ptr(), Some(modes.as_ptr())) };
}

extern "system" fn write32_bottom(this: *mut Object<List>, address: u64, value: u32, _flush: u32, _flags: u32) {
    with(this, "Write32BitValueBottomOfPipeX", |r| {
        r.signals.push((address, value as u64));
        write_immediate(r, address, &[value])
    })
}

extern "system" fn write64_bottom(this: *mut Object<List>, address: u64, value: u64, _flush: u32, _flags: u32) {
    with(this, "Write64BitValueBottomOfPipeX", |r| {
        r.signals.push((address, value));
        write_immediate(r, address, &[value as u32, (value >> 32) as u32])
    })
}

extern "system" fn write32_top(this: *mut Object<List>, address: u64, value: u32, _flags: u32) {
    with(this, "Write32BitValueTopOfPipeX", |r| write_immediate(r, address, &[value]))
}

extern "system" fn write64_top(this: *mut Object<List>, address: u64, value: u64, _flags: u32) {
    with(this, "Write64BitValueTopOfPipeX", |r| write_immediate(r, address, &[value as u32, (value >> 32) as u32]))
}

/// A GPU wait on memory: noted for the queue, which waits (on the fence after the submission that writes the
/// value) before the list runs (`queue::execute`). Never a shader spinning on memory: that froze the PC.
fn wait_memory(r: &mut Recorder, address: u64, func: D3D12_COMPARISON_FUNC, reference: u64) {
    r.waits.push((address, func, reference));
    r.global_barrier();
}

extern "system" fn wait32(this: *mut Object<List>, address: u64, func: D3D12_COMPARISON_FUNC, reference: u32, mask: u32, _flags: u32) {
    with(this, "Wait32BitValueX", |r| wait_memory(r, address, func, (reference & mask) as u64))
}

extern "system" fn wait64(this: *mut Object<List>, address: u64, func: D3D12_COMPARISON_FUNC, reference: u64, _flags: u32) {
    with(this, "Wait64BitValueX", |r| wait_memory(r, address, func, reference))
}

extern "system" fn flush_pipeline(this: *mut Object<List>, _flush: u32, _address: u64, _size: usize) {
    with(this, "FlushPipelineX", |r| r.global_barrier())
}

extern "system" fn sync_pipe(this: *mut Object<List>, _flags: u32, _control: u32, _address: u64, _size: usize) {
    with(this, "SyncX", |r| r.global_barrier())
}

extern "system" fn topology(this: *mut Object<List>, t: D3D_PRIMITIVE_TOPOLOGY) {
    with(this, "IASetPrimitiveTopology", |r| {
        // Rectangle lists draw as triangle lists: their pipelines' geometry program adds each fourth corner.
        let pc = if t.0 == 17 { windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST } else { t };
        r.topology = pc;
        // SAFETY: on our open list.
        unsafe { r.pc.IASetPrimitiveTopology(pc) };
    })
}

extern "system" fn viewports(this: *mut Object<List>, count: u32, v: *const D3D12_VIEWPORT) {
    with(this, "RSSetViewports", |r| {
        if v.is_null() || count == 0 || count > 16 {
            return;
        }
        // SAFETY: the game's viewports.
        r.viewport = Some(unsafe { *v });
        // SAFETY: the game's viewports.
        unsafe { r.pc.RSSetViewports(std::slice::from_raw_parts(v, count as usize)) };
    })
}

extern "system" fn scissors(this: *mut Object<List>, count: u32, v: *const RECT) {
    with(this, "RSSetScissorRects", |r| {
        if v.is_null() || count == 0 || count > 16 {
            return;
        }
        // SAFETY: the game's rectangles.
        r.scissor = Some(unsafe { *v });
        // SAFETY: the game's rectangles.
        unsafe { r.pc.RSSetScissorRects(std::slice::from_raw_parts(v, count as usize)) };
    })
}

extern "system" fn blend_factor(this: *mut Object<List>, f: *const f32) {
    with(this, "OMSetBlendFactor", |r| {
        // SAFETY: the game's four floats, or none.
        let f = if f.is_null() { None } else { Some(unsafe { &*(f as *const [f32; 4]) }) };
        // SAFETY: on our open list.
        unsafe { r.pc.OMSetBlendFactor(f) };
    })
}

extern "system" fn stencil_ref(this: *mut Object<List>, value: u32) {
    // SAFETY: on our open list.
    with(this, "OMSetStencilRef", |r| unsafe { r.pc.OMSetStencilRef(value) })
}

extern "system" fn stencil_refs(this: *mut Object<List>, front: u32, _back: u32) {
    stencil_ref(this, front)
}

extern "system" fn depth_bounds(this: *mut Object<List>, min: f32, max: f32) {
    // SAFETY: on our open list.
    with(this, "OMSetDepthBounds", |r| unsafe { r.pc.OMSetDepthBounds(min, max) })
}

extern "system" fn set_pipeline_state(this: *mut Object<List>, pipeline: *mut c_void) {
    with(this, "SetPipelineState", |r| {
        r.pipeline = pipelines::of(pipeline).map(|p| (p.stage, p.pc.clone(), p.user));
        r.pipeline_object = pipeline as usize;
    })
}

extern "system" fn set_descriptor_heaps(this: *mut Object<List>, count: u32, heaps: *const *mut c_void) {
    with(this, "SetDescriptorHeaps", |r| {
        if heaps.is_null() || count > 2 {
            return;
        }
        // SAFETY: the game's array of heaps.
        for &h in unsafe { std::slice::from_raw_parts(heaps, count as usize) } {
            if let Some(info) = descriptors::of(h) {
                let k = if info.desc.Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER { 1 } else { 0 };
                r.heaps[k] = Some(info);
            }
        }
    })
}

fn set_root(this: *mut Object<List>, compute: bool, root: *mut c_void) {
    with(this, "SetRootSignature", |r| {
        let b = if compute { &mut r.compute } else { &mut r.graphics };
        b.sig = pipelines::root_of(root);
        b.values.clear();
    })
}

extern "system" fn set_compute_root_signature(this: *mut Object<List>, root: *mut c_void) {
    set_root(this, true, root)
}

extern "system" fn set_graphics_root_signature(this: *mut Object<List>, root: *mut c_void) {
    set_root(this, false, root)
}

fn set_value(this: *mut Object<List>, compute: bool, index: u32, value: Value) {
    with(this, "SetRoot", |r| {
        let b = if compute { &mut r.compute } else { &mut r.graphics };
        b.values.insert(index, value);
    })
}

fn set_constants(this: *mut Object<List>, compute: bool, index: u32, count: u32, data: *const u32, offset: u32) {
    with(this, "SetRoot32BitConstants", |r| {
        if data.is_null() || count > 64 || offset > 64 {
            return;
        }
        let b = if compute { &mut r.compute } else { &mut r.graphics };
        // SAFETY: the game's `count` constants.
        let new = unsafe { std::slice::from_raw_parts(data, count as usize) };
        let e = b.values.entry(index).or_insert(Value::Constants(Vec::new()));
        if !matches!(e, Value::Constants(_)) {
            *e = Value::Constants(Vec::new());
        }
        if let Value::Constants(c) = e {
            let end = (offset + count) as usize;
            if c.len() < end {
                c.resize(end, 0);
            }
            c[offset as usize..end].copy_from_slice(new);
        }
    })
}

extern "system" fn compute_table(this: *mut Object<List>, index: u32, handle: u64) {
    set_value(this, true, index, Value::Table(handle))
}

extern "system" fn graphics_table(this: *mut Object<List>, index: u32, handle: u64) {
    set_value(this, false, index, Value::Table(handle))
}

extern "system" fn compute_constant(this: *mut Object<List>, index: u32, value: u32, offset: u32) {
    set_constants(this, true, index, 1, &value, offset)
}

extern "system" fn graphics_constant(this: *mut Object<List>, index: u32, value: u32, offset: u32) {
    set_constants(this, false, index, 1, &value, offset)
}

extern "system" fn compute_constants(this: *mut Object<List>, index: u32, count: u32, data: *const c_void, offset: u32) {
    set_constants(this, true, index, count, data as *const u32, offset)
}

extern "system" fn graphics_constants(this: *mut Object<List>, index: u32, count: u32, data: *const c_void, offset: u32) {
    set_constants(this, false, index, count, data as *const u32, offset)
}

extern "system" fn compute_view(this: *mut Object<List>, index: u32, address: u64) {
    set_value(this, true, index, Value::View(address))
}

extern "system" fn graphics_view(this: *mut Object<List>, index: u32, address: u64) {
    set_value(this, false, index, Value::View(address))
}

extern "system" fn index_buffer(this: *mut Object<List>, view: *const D3D12_INDEX_BUFFER_VIEW) {
    with(this, "IASetIndexBuffer", |r| {
        // SAFETY: the game's view, or none.
        r.index_view = unsafe { view.as_ref() }.copied();
        // SAFETY: the game's view, or none.
        let v = unsafe { view.as_ref() }.map(|v| {
            let (pc, size) = memory::windows::pc_range(v.BufferLocation, v.SizeInBytes as u64);
            D3D12_INDEX_BUFFER_VIEW { BufferLocation: pc, SizeInBytes: size as u32, ..*v }
        });
        // SAFETY: on our open list.
        unsafe { r.pc.IASetIndexBuffer(v.as_ref().map(|v| v as *const _)) };
    })
}

extern "system" fn vertex_buffers(this: *mut Object<List>, start: u32, count: u32, views: *const D3D12_VERTEX_BUFFER_VIEW) {
    with(this, "IASetVertexBuffers", |r| {
        if count == 0 || count > 32 || start >= 32 {
            return;
        }
        if start == 0 && !views.is_null() {
            // SAFETY: the game's views.
            r.vertex_view = Some(unsafe { *views });
        }
        let pc: Option<Vec<D3D12_VERTEX_BUFFER_VIEW>> = (!views.is_null()).then(|| {
            // SAFETY: the game's views.
            unsafe { std::slice::from_raw_parts(views, count as usize) }
                .iter()
                .map(|v| {
                    let (pc, size) = memory::windows::pc_range(v.BufferLocation, v.SizeInBytes as u64);
                    D3D12_VERTEX_BUFFER_VIEW { BufferLocation: pc, SizeInBytes: size as u32, ..*v }
                })
                .collect()
        });
        // SAFETY: on our open list.
        unsafe { r.pc.IASetVertexBuffers(start, pc.as_deref()) };
    })
}

extern "system" fn render_targets(this: *mut Object<List>, count: u32, targets: *const u64, single: i32, depth: *const u64) {
    with(this, "OMSetRenderTargets", |r| {
        if count > 8 {
            return;
        }
        let rtv: Vec<D3D12_CPU_DESCRIPTOR_HANDLE> = (0..count as usize)
            .filter_map(|k| {
                if targets.is_null() {
                    return None;
                }
                // SAFETY: the game's handles (one, or `count` in a row when not `single`).
                let h = unsafe { if single != 0 { *targets + k as u64 * descriptors::SIZES[2] as u64 } else { *targets.add(k) } };
                descriptors::target(h)
            })
            .collect();
        // SAFETY: the game's depth handle, if any.
        let dsv = unsafe { depth.as_ref() }.and_then(|&h| descriptors::target(h));
        if rtv.len() != count as usize {
            log::once("rtv unknown", "graphics: render targets outside every heap (left out)");
        }
        r.depth = unsafe { depth.as_ref() }.copied();
        r.targets = (0..count as usize)
            .filter(|_| !targets.is_null())
            // SAFETY: the game's handles, as read above.
            .map(|k| unsafe { if single != 0 { *targets + k as u64 * descriptors::SIZES[2] as u64 } else { *targets.add(k) } })
            .collect();
        // SAFETY: on our open list.
        unsafe { r.pc.OMSetRenderTargets(rtv.len() as u32, (!rtv.is_empty()).then_some(rtv.as_ptr()), false, dsv.as_ref().map(|d| d as *const _)) };
    })
}

extern "system" fn clear_rtv(this: *mut Object<List>, handle: u64, color: *const f32, count: u32, rects: *const RECT) {
    with(this, "ClearRenderTargetView", |r| {
        let (Some(h), false) = (descriptors::target(handle), color.is_null()) else { return };
        // SAFETY: the game's color and rectangles.
        unsafe {
            let rects = (!rects.is_null() && count > 0 && count < 1024).then(|| std::slice::from_raw_parts(rects, count as usize));
            r.pc.ClearRenderTargetView(h, &*(color as *const [f32; 4]), rects);
        }
    })
}

extern "system" fn clear_dsv(this: *mut Object<List>, handle: u64, flags: D3D12_CLEAR_FLAGS, depth: f32, stencil: u8, count: u32, rects: *const RECT) {
    with(this, "ClearDepthStencilView", |r| {
        let Some(h) = descriptors::target(handle) else { return };
        // SAFETY: the game's rectangles.
        unsafe {
            let rects = (!rects.is_null() && count > 0 && count < 1024).then(|| std::slice::from_raw_parts(rects, count as usize));
            r.pc.ClearDepthStencilView(h, flags, depth, stencil, rects);
        }
    })
}

/// A legacy barrier array: textures' transitions become layout changes, everything else a global barrier.
extern "system" fn resource_barrier(this: *mut Object<List>, count: u32, barriers: *const D3D12_RESOURCE_BARRIER) -> u32 {
    with(this, "ResourceBarrier", |r| {
        if barriers.is_null() || count > 4096 {
            return;
        }
        // SAFETY: the game's barriers.
        let given = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        let mut textures = Vec::new();
        for b in given {
            if b.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
                // SAFETY: a transition barrier's union part.
                let t = unsafe { &b.Anonymous.Transition };
                let resource = t.pResource.as_ref().map_or(std::ptr::null_mut(), |p| p.as_raw());
                if let Some(res) = resources::of(resource)
                    && let Some(tex) = res.texture().cloned()
                {
                    let (before, after) = (resources::layout_of(t.StateBefore), resources::layout_of(t.StateAfter));
                    res.set_layout(after);
                    if before != after {
                        textures.push(texture_barrier(tex, before, after, t.Subresource));
                    }
                }
            }
        }
        r.global_barrier();
        if !textures.is_empty() {
            let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: textures.len() as u32, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr() } };
            // SAFETY: our textures' barriers on our open list.
            unsafe { r.pc.Barrier(&[group]) };
        }
    });
    0
}

extern "system" fn resource_barrier_x(this: *mut Object<List>, count: u32, barriers: *const D3D12_RESOURCE_BARRIER, _shared: u32, _summary: *mut c_void) {
    resource_barrier(this, count, barriers);
}

fn texture_barrier(t: ID3D12Resource, before: D3D12_BARRIER_LAYOUT, after: D3D12_BARRIER_LAYOUT, subresource: u32) -> D3D12_TEXTURE_BARRIER {
    let undefined = before == D3D12_BARRIER_LAYOUT_UNDEFINED;
    D3D12_TEXTURE_BARRIER {
        SyncBefore: if undefined { D3D12_BARRIER_SYNC_NONE } else { D3D12_BARRIER_SYNC_ALL },
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: if undefined { D3D12_BARRIER_ACCESS_NO_ACCESS } else { D3D12_BARRIER_ACCESS_COMMON },
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        LayoutBefore: before,
        LayoutAfter: after,
        pResource: std::mem::ManuallyDrop::new(Some(t)),
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: subresource, NumMipLevels: 0, FirstArraySlice: 0, NumArraySlices: 0, FirstPlane: 0, NumPlanes: 0 },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    }
}

/// Enhanced barriers: textures' layout changes kept (with our textures), the rest a global barrier.
extern "system" fn barrier(this: *mut Object<List>, count: u32, groups: *const D3D12_BARRIER_GROUP) {
    with(this, "Barrier", |r| {
        if groups.is_null() || count > 64 {
            return;
        }
        let mut textures = Vec::new();
        // SAFETY: the game's groups and their barriers.
        for g in unsafe { std::slice::from_raw_parts(groups, count as usize) } {
            if g.Type != D3D12_BARRIER_TYPE_TEXTURE || g.NumBarriers > 4096 {
                continue;
            }
            // SAFETY: a texture group's barriers.
            for t in unsafe { std::slice::from_raw_parts(g.Anonymous.pTextureBarriers, g.NumBarriers as usize) } {
                let resource = t.pResource.as_ref().map_or(std::ptr::null_mut(), |p| p.as_raw());
                if let Some(res) = resources::of(resource)
                    && let Some(tex) = res.texture().cloned()
                    && t.LayoutBefore != t.LayoutAfter
                {
                    res.set_layout(t.LayoutAfter);
                    let mut b = texture_barrier(tex, t.LayoutBefore, t.LayoutAfter, 0);
                    b.Subresources = t.Subresources;
                    b.Flags = t.Flags;
                    textures.push(b);
                }
            }
        }
        r.global_barrier();
        if !textures.is_empty() {
            let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: textures.len() as u32, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr() } };
            // SAFETY: our textures' barriers on our open list.
            unsafe { r.pc.Barrier(&[group]) };
        }
    })
}

extern "system" fn execute_indirect(this: *mut Object<List>, signature: *mut c_void, max: u32, args: *mut c_void, args_offset: u64, count: *mut c_void, count_offset: u64) {
    with(this, "ExecuteIndirect", |r| {
        let Some(sig) = crate::indirect::of(signature) else { return };
        if sig.stride == 0 {
            return;
        }
        let Some((a, aof)) = buffer_at(args, args_offset) else { return };
        let room = resources::of(args).map_or(0, |res| memory::windows::room(res.address + args_offset));
        let max = max.min((room / sig.stride.max(1) as u64).min(u32::MAX as u64) as u32);
        if max == 0 {
            return;
        }
        let counted = buffer_at(count, count_offset);
        if let Some(pc_sig) = sig.pc.clone() {
            let ready = if sig.work.graphics() { r.draw_state() } else { r.dispatch_state(0, 0) };
            if ready {
                r.global_barrier();
                let id = r.begin("indirect, up to", [max, 1, 1]);
                // SAFETY: an indirect execution on our open list, its arguments in our windows.
                unsafe { r.pc.ExecuteIndirect(&pc_sig, max, &a, aof, counted.as_ref().map(|(c, _)| c), counted.as_ref().map_or(0, |(_, o)| *o)) };
                r.finish(id);
            }
            return;
        }
        let Some(game_args) = resources::of(args) else { return };
        let game_count = if count.is_null() { None } else { resources::of(count).map(|c| c.address + count_offset) };
        r.indirect_with_roots(sig, max.min(1 << 20), game_args.address + args_offset, game_count);
    })
}

extern "system" fn clear_uav_uint(this: *mut Object<List>, gpu_handle: u64, cpu_handle: u64, resource: *mut c_void, values: *const [u32; 4], count: u32, rects: *const RECT) {
    with(this, "ClearUnorderedAccessViewUint", |r| {
        let (Some((g, c)), Some(v)) = (descriptors::clear_handles(gpu_handle, cpu_handle), unsafe { values.as_ref() }) else { return };
        let Some(t) = resources::of(resource).and_then(|res| res.texture().cloned()) else {
            log::once("clear uav buffer", "graphics: a buffer's unordered access clear (left out)");
            return;
        };
        // SAFETY: the game's rectangles; a clear of our texture's view on our open list.
        unsafe {
            let rects = (!rects.is_null() && count > 0 && count < 1024).then(|| std::slice::from_raw_parts(rects, count as usize)).unwrap_or(&[]);
            r.pc.ClearUnorderedAccessViewUint(g, c, &t, v, rects);
        }
    })
}

extern "system" fn clear_uav_float(this: *mut Object<List>, gpu_handle: u64, cpu_handle: u64, resource: *mut c_void, values: *const [f32; 4], count: u32, rects: *const RECT) {
    with(this, "ClearUnorderedAccessViewFloat", |r| {
        let (Some((g, c)), Some(v)) = (descriptors::clear_handles(gpu_handle, cpu_handle), unsafe { values.as_ref() }) else { return };
        let Some(t) = resources::of(resource).and_then(|res| res.texture().cloned()) else {
            log::once("clear uav buffer", "graphics: a buffer's unordered access clear (left out)");
            return;
        };
        // SAFETY: as above.
        unsafe {
            let rects = (!rects.is_null() && count > 0 && count < 1024).then(|| std::slice::from_raw_parts(rects, count as usize)).unwrap_or(&[]);
            r.pc.ClearUnorderedAccessViewFloat(g, c, &t, v, rects);
        }
    })
}

/// A console copy location as the PC's: a texture subresource, or a placed footprint in a buffer's window.
fn location(l: &D3D12_TEXTURE_COPY_LOCATION) -> Option<D3D12_TEXTURE_COPY_LOCATION> {
    let resource = l.pResource.as_ref().map_or(std::ptr::null_mut(), |p| p.as_raw());
    let r = resources::of(resource)?;
    if l.Type == D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX {
        let t = r.texture()?.clone();
        // SAFETY: a subresource location's union part.
        let sub = unsafe { l.Anonymous.SubresourceIndex };
        return Some(D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(t)), Type: l.Type, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub } });
    }
    // SAFETY: a footprint location's union part.
    let mut f = unsafe { l.Anonymous.PlacedFootprint };
    let (w, offset) = memory::windows::locate(r.address + f.Offset)?;
    f.Offset = offset;
    Some(D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(w)), Type: l.Type, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f } })
}

extern "system" fn copy_texture_region(this: *mut Object<List>, dst: *const D3D12_TEXTURE_COPY_LOCATION, x: u32, y: u32, z: u32, src: *const D3D12_TEXTURE_COPY_LOCATION, b: *const D3D12_BOX) {
    with(this, "CopyTextureRegion", |r| {
        // SAFETY: the game's locations and box.
        let (Some(d), Some(s)) = (unsafe { dst.as_ref() }.and_then(location), unsafe { src.as_ref() }.and_then(location)) else {
            log::once("copy texture", "graphics: a texture copy between resources not ours (left out)");
            return;
        };
        r.global_barrier();
        // SAFETY: a copy between our resources on our open list.
        unsafe { r.pc.CopyTextureRegion(&d, x, y, z, &s, (!b.is_null()).then_some(b)) };
        r.global_barrier();
    })
}

extern "system" fn copy_texture_region_x(this: *mut Object<List>, dst: *const D3D12_TEXTURE_COPY_LOCATION, x: u32, y: u32, z: u32, src: *const D3D12_TEXTURE_COPY_LOCATION, b: *const D3D12_BOX, _flags: u32) {
    copy_texture_region(this, dst, x, y, z, src, b)
}

extern "system" fn copy_resource(this: *mut Object<List>, dst: *mut c_void, src: *mut c_void) {
    with(this, "CopyResource", |r| {
        let (Some(d), Some(s)) = (resources::of(dst), resources::of(src)) else { return };
        r.global_barrier();
        match (d.texture().cloned(), s.texture().cloned()) {
            // SAFETY: copies between our resources on our open list.
            (Some(dt), Some(st)) => unsafe { r.pc.CopyResource(&dt, &st) },
            (None, None) => {
                let bytes = d.size.min(s.size).min(memory::windows::room(d.address)).min(memory::windows::room(s.address));
                r.wrote(d.address, bytes);
                if let (Some((dw, dof)), Some((sw, sof))) = (memory::windows::locate(d.address), memory::windows::locate(s.address)) {
                    // SAFETY: as above.
                    unsafe { r.pc.CopyBufferRegion(&dw, dof, &sw, sof, bytes) };
                }
            }
            _ => {
                log::once("copy resource mixed", "graphics: CopyResource between a buffer and a texture (left out)");
            }
        }
        r.global_barrier();
    })
}

extern "system" fn copy_resource_x(this: *mut Object<List>, dst: *mut c_void, src: *mut c_void, _flags: u32) {
    copy_resource(this, dst, src)
}

extern "system" fn begin_query(this: *mut Object<List>, heap: *mut c_void, kind: D3D12_QUERY_TYPE, index: u32) {
    with(this, "BeginQuery", |r| {
        if let Some(q) = crate::queries::of(heap) {
            // SAFETY: on our open list.
            unsafe { r.pc.BeginQuery(&q.pc, kind, index) };
        }
    })
}

extern "system" fn end_query(this: *mut Object<List>, heap: *mut c_void, kind: D3D12_QUERY_TYPE, index: u32) {
    with(this, "EndQuery", |r| {
        if let Some(q) = crate::queries::of(heap) {
            // SAFETY: on our open list.
            unsafe { r.pc.EndQuery(&q.pc, kind, index) };
        }
    })
}

extern "system" fn resolve_query_data(this: *mut Object<List>, heap: *mut c_void, kind: D3D12_QUERY_TYPE, start: u32, count: u32, dst: *mut c_void, offset: u64) {
    with(this, "ResolveQueryData", |r| {
        let (Some(q), Some((w, o))) = (crate::queries::of(heap), buffer_at(dst, offset)) else { return };
        let Some(res) = resources::of(dst) else { return };
        let each = if kind == D3D12_QUERY_TYPE_PIPELINE_STATISTICS { std::mem::size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>() as u64 } else { 8 };
        if memory::windows::room(res.address + offset) < count as u64 * each {
            log::once("resolve past", "graphics: query results that would land past their buffer (left out)");
            return;
        }
        r.wrote(res.address + offset, count as u64 * each);
        // SAFETY: on our open list, into our window.
        unsafe { r.pc.ResolveQueryData(&q.pc, kind, start, count, &w, o) };
    })
}

extern "system" fn allocate_from_allocator(this: *mut Object<List>, size: u32, alignment: u32) -> *mut c_void {
    guard("AllocateFromCommandAllocatorX", std::ptr::null_mut(), || {
        let Some(r) = list(this) else { return std::ptr::null_mut() };
        r.memory.take(size as u64, alignment as u64) as *mut c_void
    })
}

extern "system" fn marker(_this: *mut Object<List>, _metadata: u32, _data: *const c_void, _size: u32) {}
extern "system" fn gpu_marker(_this: *mut Object<List>, _kind: u8, _data: *const c_void, _size: u32) {}
extern "system" fn timing_marker(_this: *mut Object<List>, _kind: u8) {}
extern "system" fn end_event(_this: *mut Object<List>) {}
extern "system" fn nothing(_this: *mut Object<List>) {}
extern "system" fn nop(_this: *mut Object<List>, _count: u32) {}
extern "system" fn flag(_this: *mut Object<List>, _on: i32) {}
extern "system" fn sample_mask(_this: *mut Object<List>, _mask: u64) {}
extern "system" fn discard(_this: *mut Object<List>, _resource: *mut c_void, _region: *const c_void) {}
extern "system" fn shading_rate(_this: *mut Object<List>, _rate: D3D12_SHADING_RATE, _combiners: *const c_void) {}
extern "system" fn shading_rate_x(_this: *mut Object<List>, _settings: *const c_void) {}
extern "system" fn shader_limits(_this: *mut Object<List>, _limits: *const c_void) {}

/// `D3D12XBOX_COMMAND_LIST_DESC`.
#[repr(C)]
pub struct ListX {
    kind: D3D12_COMMAND_LIST_TYPE,
    flags: u32,
    node: u32,
    batch: u32,
}

fn make(kind: D3D12_COMMAND_LIST_TYPE, allocator: *mut c_void, pipeline: *mut c_void, out: *mut *mut c_void) -> i32 {
    let (Some(g), Some(_)) = (gpu(), allocator::of(allocator)) else { return E_INVALIDARG };
    let memory = crate::arena::Memory::fresh(kind);
    let Some(a) = memory.pc.clone() else { return E_FAIL };
    // SAFETY: a plain D3D12 creation on a command allocator of the list's own.
    let pc: ID3D12GraphicsCommandList7 = match unsafe { g.device.CreateCommandList::<_, _, ID3D12GraphicsCommandList7>(0, kind, &a, None) } {
        Ok(l) => l,
        Err(e) => {
            log::line(&format!("graphics: command list of type {} refused: {e}", kind.0));
            return e.code().0;
        }
    };
    static LISTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = LISTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: a debug name for DRED reports.
    let _ = unsafe { pc.SetName(&windows::core::HSTRING::from(format!("list {n} type {}", kind.0))) };
    let ours = methods!(D3D12GraphicsCommandList8 {
        GetType => get_type,
        Close => close,
        Reset => reset,
        ResetX => reset_x,
        ClearState => clear_state,
        DrawInstanced => draw_instanced,
        DrawIndexedInstanced => draw_indexed_instanced,
        Dispatch => dispatch,
        DispatchX => dispatch_x,
        DispatchMesh => dispatch_mesh,
        CopyBufferRegion => copy_buffer_region,
        CopyMemoryToMemoryX => copy_memory,
        FillMemoryWith32BitValueX => fill32,
        FillMemoryWith64BitValueX => fill64,
        Write32BitValueBottomOfPipeX => write32_bottom,
        Write64BitValueBottomOfPipeX => write64_bottom,
        Write32BitValueTopOfPipeX => write32_top,
        Write64BitValueTopOfPipeX => write64_top,
        Wait32BitValueX => wait32,
        Wait64BitValueX => wait64,
        FlushPipelineX => flush_pipeline,
        SyncTopOfPipeX => sync_pipe,
        SyncBottomOfPipeX => sync_pipe,
        IASetPrimitiveTopology => topology,
        RSSetViewports => viewports,
        RSSetScissorRects => scissors,
        OMSetBlendFactor => blend_factor,
        OMSetStencilRef => stencil_ref,
        OMSetFrontAndBackStencilRef => stencil_refs,
        OMSetDepthBounds => depth_bounds,
        OMSetDepthBoundsX => depth_bounds,
        SetPipelineState => set_pipeline_state,
        SetDescriptorHeaps => set_descriptor_heaps,
        SetComputeRootSignature => set_compute_root_signature,
        SetGraphicsRootSignature => set_graphics_root_signature,
        SetComputeRootDescriptorTable => compute_table,
        SetGraphicsRootDescriptorTable => graphics_table,
        SetComputeRoot32BitConstant => compute_constant,
        SetGraphicsRoot32BitConstant => graphics_constant,
        SetComputeRoot32BitConstants => compute_constants,
        SetGraphicsRoot32BitConstants => graphics_constants,
        SetComputeRootConstantBufferView => compute_view,
        SetGraphicsRootConstantBufferView => graphics_view,
        SetComputeRootShaderResourceView => compute_view,
        SetGraphicsRootShaderResourceView => graphics_view,
        SetComputeRootUnorderedAccessView => compute_view,
        SetGraphicsRootUnorderedAccessView => graphics_view,
        IASetIndexBuffer => index_buffer,
        IASetVertexBuffers => vertex_buffers,
        OMSetRenderTargets => render_targets,
        ClearRenderTargetView => clear_rtv,
        ClearDepthStencilView => clear_dsv,
        ResourceBarrier => resource_barrier,
        ResourceBarrierX => resource_barrier_x,
        Barrier => barrier,
        AllocateFromCommandAllocatorX => allocate_from_allocator,
        ExecuteIndirect => execute_indirect,
        ClearUnorderedAccessViewUint => clear_uav_uint,
        ClearUnorderedAccessViewFloat => clear_uav_float,
        CopyTextureRegion => copy_texture_region,
        CopyTextureRegionX => copy_texture_region_x,
        CopyResource => copy_resource,
        CopyResourceX => copy_resource_x,
        BeginQuery => begin_query,
        EndQuery => end_query,
        ResolveQueryData => resolve_query_data,
        DiscardResource => discard,
        SetMarker => marker,
        BeginEvent => marker,
        EndEvent => end_event,
        InsertGpuMarker => gpu_marker,
        InsertTimingMarker => timing_marker,
        KickoffX => nothing,
        DeferredPrimitiveBreakBatchX => nothing,
        NopX => nop,
        SetPixelShaderDepthForceZOrderX => flag,
        SetPerfectOcclusionQueriesX => flag,
        OMSetSampleMaskX => sample_mask,
        RSSetShadingRate => shading_rate,
        RSSetShadingRateX => shading_rate_x,
        SetComputeShaderLimitsX => shader_limits,
    });
    let state = List {
        kind,
        _pad: 0,
        putter: [0; 5],
        reserved: [0; 64],
        cpu_state: [0; 4],
        graphics_headers: [0; 128],
        compute_headers: [0; 128],
        pso_shadow: [0; 8],
        rec: Recorder {
            pc,
            open: true,
            memory,
            kind,
            last: None,
            graphics: Bindings::default(),
            compute: Bindings::default(),
            heaps: [None, None],
            pipeline: pipelines::of(pipeline).map(|p| (p.stage, p.pc.clone(), p.user)),
            bound_pipeline: 0,
            pipeline_object: 0,
            topology: D3D_PRIMITIVE_TOPOLOGY(0),
            exchange_epoch: 0,
            writes: Vec::new(),
            signals: Vec::new(),
            trail: crate::trail::slot(),
            marks: crate::timing::Marks::default(),
            waits: Vec::new(),
            targets: Vec::new(),
            viewport: None,
            scissor: None,
            painted: false,
            vertex_view: None,
            depth: None,
            index_view: None,
        },
    };
    let o = object::new(&KIND, &ours, state);
    // SAFETY: our new list.
    unsafe { (*o).state.rec.start() };
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

/// `CreateCommandList`.
pub fn create(kind: D3D12_COMMAND_LIST_TYPE, allocator: *mut c_void, pipeline: *mut c_void, out: *mut *mut c_void) -> i32 {
    make(kind, allocator, pipeline, out)
}

/// `CreateCommandListX`.
pub fn create_x(desc: *const ListX, allocator: *mut c_void, pipeline: *mut c_void, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    match unsafe { desc.as_ref() } {
        Some(d) => make(d.kind, allocator, pipeline, out),
        None => E_INVALIDARG,
    }
}

#[cfg(test)]
mod tests {
    use super::List;
    use std::mem::offset_of;

    /// Offsets in the object (the 16-byte header first), as the console header lays them out.
    #[test]
    fn inline_fields_are_where_the_console_reads_them() {
        assert_eq!(16 + offset_of!(List, kind), 16, "m_Type");
        assert_eq!(16 + offset_of!(List, putter), 24, "m_Putter");
        assert_eq!(16 + offset_of!(List, cpu_state), 320, "m_cpuState");
        assert_eq!(16 + offset_of!(List, graphics_headers), 324, "m_GraphicsRootPacketHeader");
        assert_eq!(16 + offset_of!(List, compute_headers), 836, "m_ComputeRootPacketHeader");
        assert_eq!(16 + offset_of!(List, pso_shadow), 1348, "m_GraphicsPSOShadow");
    }
}
