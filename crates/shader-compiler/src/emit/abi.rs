//! The runtime interface every compiled program shares.
//!
//! Root constants (CBV b0, space 0): the console's user SGPRs, then the runtime's words below.
//! Console memory is reachable through raw buffer views in the resource heap, one per `1 << WINDOW_SHIFT`
//! bytes of console GPU address: window `va >> WINDOW_SHIFT` is at heap index `MEMORY_BASE + window`.

use crate::dxil::function::{BinOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::decoder::EXEC;
use crate::ir::{Input, Type};

use super::context::Emitter;
use super::Error;

pub const USER_DWORDS: u32 = 32;
pub const MEMORY_BASE: u32 = 32;
pub const MEMORY_WINDOWS: u32 = 33;
pub const RESOURCE_HEAP: u32 = 34;
pub const SAMPLER_HEAP: u32 = 35;
/// log2 of the console's resource and sampler descriptor sizes.
pub const RESOURCE_SHIFT: u32 = 36;
pub const SAMPLER_SHIFT: u32 = 37;
/// PC heap indices of the console heaps' first slots.
pub const RESOURCE_INDEX: u32 = 38;
pub const SAMPLER_INDEX: u32 = 39;
/// PC sampler heap index of the first literal sampler (see `literal_samplers`).
pub const LITERAL_SAMPLERS: u32 = 40;
/// Wave64 group programs (see `exchange`): PC heap index of the exchange view, the dispatch's epoch (new per
/// dispatch), the dispatch's groups in x and y, and the exchange view's record count less one (a power of two).
pub const EXCHANGE: u32 = 41;
pub const EPOCH: u32 = 42;
pub const GROUPS_X: u32 = 43;
pub const GROUPS_Y: u32 = 44;
pub const EXCHANGE_MASK: u32 = 45;
/// PC heap indices of the first constant buffer view and the first raw view of the console heap's slots, and
/// of the views of descriptors held in user dwords (see `views`).
pub const CONSTANT_VIEWS: u32 = 46;
pub const RAW_VIEWS: u32 = 47;
pub const INLINE_VIEWS: u32 = 48;
/// PC heap index of the unordered access view of the console heap's first slot (a texture's slot holds its
/// shader resource view at `RESOURCE_INDEX + slot` and its unordered access view at `UAV_INDEX + slot`).
pub const UAV_INDEX: u32 = 49;
/// Where window 0's view starts: graphics memory the game needs below 4 GiB is plain memory there (D3D12 cannot
/// map it into a window at its own address), viewed from this address on; addresses whose high dword is 0 are
/// taken relative to it.
pub const LOW_BASE: u32 = 50;
/// How many slots of the bound resource and sampler heaps have PC views: a slot at or past it (a descriptor
/// read from outside the covered heap) reads the always-null view at `INDEX + COUNT`, never a stray index.
pub const RESOURCE_COUNT: u32 = 51;
pub const SAMPLER_COUNT: u32 = 52;
pub const ROOT_DWORDS: u32 = 56;
/// Windows are 4 GiB: the high address dword picks the view, the low one is the offset. Accesses are taken
/// never to cross a window boundary.
pub const WINDOW_SHIFT: u32 = 32;
/// What the high dword of the program's own address reads as: loads from there read the program's words.
pub const CODE_HIGH: u32 = 0xC0DE;
/// Ordered pixel shading's exit counter: PC pixel shaders have no such ordering, so every wave reads it as 0.
const POPS_EXITING_WAVE_ID: u8 = 239;

const CBUFFER: u32 = 13;
/// The resource properties' unordered access bit (`image::UAV`).
const UAV_KIND: u32 = 1 << 12;
const RAW_BUFFER_UAV: u32 = 11 | 1 << 12;

#[derive(Default, Clone, Copy)]
pub struct Words {
    pub memory_base: Option<V>,
    pub memory_windows: Option<V>,
    pub resource_heap: Option<V>,
    pub sampler_heap: Option<V>,
    pub resource_shift: Option<V>,
    pub sampler_shift: Option<V>,
    pub resource_index: Option<V>,
    pub sampler_index: Option<V>,
    pub low_base: Option<V>,
}

pub fn prologue(e: &mut Emitter) -> Result<(), Error> {
    let bind = {
        let zero = e.u32(0);
        let class = e.i8c(2);
        e.b.module.aggregate(e.t.bind, &[zero, zero, zero, class])
    };
    let (index, no) = (e.u32(0), e.bool(false));
    let h = e.op(ops::CREATE_HANDLE_FROM_BINDING, None, e.t.handle, &[e.t.bind, e.t.i32, e.t.i1], &[bind, index, no]);
    let root = annotate(e, h, CBUFFER, ROOT_DWORDS * 4);
    e.root = Some(root);
    let row = root_row(e, MEMORY_BASE / 4);
    let w = [0, 1, 2, 3].map(|k| e.extract(row, k));
    let row = root_row(e, RESOURCE_SHIFT / 4);
    let x = [0, 1, 2, 3].map(|k| e.extract(row, k));
    e.words = Words {
        memory_base: Some(w[0]),
        memory_windows: Some(w[1]),
        resource_heap: Some(w[2]),
        sampler_heap: Some(w[3]),
        resource_shift: Some(x[0]),
        sampler_shift: Some(x[1]),
        resource_index: Some(x[2]),
        sampler_index: Some(x[3]),
        low_base: None,
    };
    let row = root_row(e, LOW_BASE / 4);
    e.words.low_base = Some(e.extract(row, LOW_BASE % 4));
    if e.target.compute.is_some() || e.target.mesh.is_some() {
        let flat = e.op(ops::FLATTENED_THREAD_ID_IN_GROUP, Some(e.t.i32), e.t.i32, &[], &[]);
        e.flat_id = Some(flat);
    }
    if let Some(threads) = super::exchange::threads(e)
        && e.lanes == 1
    {
        super::exchange::prologue(e, threads);
    }
    if let Some(mesh) = e.target.mesh {
        super::mesh::prologue(e, &mesh)?;
    }
    Ok(())
}

pub fn annotate(e: &mut Emitter, handle: V, kind: u32, extra: u32) -> V {
    let k = e.u32(kind);
    let x = e.u32(extra);
    let props = e.b.module.aggregate(e.t.props, &[k, x]);
    e.op(ops::ANNOTATE_HANDLE, None, e.t.handle, &[e.t.handle, e.t.props], &[handle, props])
}

fn root_row(e: &mut Emitter, row: u32) -> V {
    let root = e.root.expect("root constants");
    let r = e.u32(row);
    e.op(ops::CBUFFER_LOAD_LEGACY, Some(e.t.i32), e.t.cbufret_i32, &[e.t.handle, e.t.i32], &[root, r])
}

pub fn root_dword(e: &mut Emitter, n: u32) -> V {
    let row = root_row(e, n / 4);
    e.extract(row, n % 4)
}

pub fn input(e: &mut Emitter, input: Input, _ty: Type) -> Result<V, Error> {
    Ok(match input {
        Input::Scalar(n) if n == EXEC || n == EXEC + 1 => exec(e, n == EXEC),
        Input::Scalar(n) => scalar(e, n as u32)?,
        Input::Vector(n) => vector(e, n as u32)?,
        Input::Scc => e.bool(false),
        Input::Helper if e.target.pixel.is_some() => e.op(ops::IS_HELPER_LANE, Some(e.t.i1), e.t.i1, &[], &[]),
        Input::Helper => e.bool(false),
        Input::CodeBase => e.u32(0),
        Input::CodeBaseHigh => e.u32(CODE_HIGH),
        Input::Hardware(POPS_EXITING_WAVE_ID) => e.u32(0),
        Input::Hardware(code) => return Err(Error::unsupported(format!("hardware source {code}"))),
    })
}

/// A dword of the `exec` mask the program starts with: the lanes that run (not helpers), in this wave.
fn exec(e: &mut Emitter, low: bool) -> V {
    if e.target.single_lane() {
        return e.u32(low as u32);
    }
    let group = e.target.compute.map(|c| c.threads).or(e.target.mesh.map(|m| m.threads));
    if let (false, Some(threads)) = (e.target.wave32, group) {
        return super::exchange::exec(e, threads.iter().product(), low);
    }
    let live = if e.target.pixel.is_some() {
        let helper = e.op(ops::IS_HELPER_LANE, Some(e.t.i1), e.t.i1, &[], &[]);
        e.not(helper)
    } else {
        e.bool(true)
    };
    e.features.wave_ops = true;
    let mask = super::wave::ballot(e, live);
    let (lo, hi) = super::wave::place(e, mask);
    if low { lo } else { hi }
}

/// Whether scalar input `n` is user data (root dword `n`).
pub fn user_dword(e: &Emitter, n: u32) -> bool {
    if let Some(m) = e.target.mesh {
        return (8..8 + m.user_sgprs).contains(&n);
    }
    match e.target.compute {
        Some(cs) => n < cs.user_sgprs(),
        None => !e.target.single_lane() && n < e.target.user_sgprs,
    }
}

fn scalar(e: &mut Emitter, n: u32) -> Result<V, Error> {
    if e.target.mesh.is_some() {
        return super::mesh::scalar(e, n);
    }
    if e.target.single_lane() {
        return super::esgs::scalar(e, n);
    }
    let Some(cs) = e.target.compute else {
        return Ok(if n < e.target.user_sgprs { root_dword(e, n) } else { e.u32(0) });
    };
    let user = cs.user_sgprs();
    if n < user {
        return Ok(root_dword(e, n));
    }
    let mut next = user;
    for (k, on) in cs.group_id().into_iter().enumerate() {
        if on {
            if n == next {
                let c = e.u32(k as u32);
                return Ok(e.op(ops::GROUP_ID, Some(e.t.i32), e.t.i32, &[e.t.i32], &[c]));
            }
            next += 1;
        }
    }
    if cs.group_size() {
        if n == next {
            return Ok(group_info(e, cs.threads));
        }
        next += 1;
    }
    if cs.scratch() && n == next {
        return Ok(e.u32(0));
    }
    Ok(e.u32(0))
}

/// The group's console wave count in bits 5:0, this wave's index in the group in bits 11:6 and 25:20.
fn group_info(e: &mut Emitter, threads: [u32; 3]) -> V {
    let wave = if e.target.wave32 { 32 } else { 64 };
    let count = (threads.iter().product::<u32>()).div_ceil(wave);
    let flat = e.flat_id.expect("compute thread id");
    let index = e.lshr_c(flat, wave.trailing_zeros());
    let low = e.shl_c(index, 6);
    let high = e.shl_c(index, 20);
    let both = e.or(low, high);
    let c = e.u32(count);
    e.or(both, c)
}

fn vector(e: &mut Emitter, n: u32) -> Result<V, Error> {
    if e.target.pixel.is_some() {
        return super::pixel::vector_input(e, n);
    }
    if e.target.single_lane() {
        return super::esgs::vector(e, n);
    }
    if let Some(mesh) = e.target.mesh {
        return super::mesh::vector(e, n, &mesh);
    }
    if e.target.stage == crate::dxil::container::Stage::Vertex {
        return super::vertex::vector_input(e, n);
    }
    let Some(cs) = e.target.compute else { return Err(Error::unsupported("graphics inputs")) };
    if n < cs.thread_id_components().min(3) {
        let c = e.u32(n);
        return Ok(e.op(ops::THREAD_ID_IN_GROUP, Some(e.t.i32), e.t.i32, &[e.t.i32], &[c]));
    }
    Ok(e.u32(0))
}

/// A heap view of console memory at (lo, hi), and the byte offset of the address inside it.
pub fn window(e: &mut Emitter, lo: V, hi: V, uniform: bool) -> (V, V) {
    let offset = rebase(e, lo, hi);
    (window_handle(e, hi, uniform), offset)
}

/// The offset of (lo, hi) in its window's view: `lo`, less `LOW_BASE` in window 0.
pub fn rebase(e: &mut Emitter, lo: V, hi: V) -> V {
    let low = e.words.low_base.expect("prologue");
    let zero = e.u32(0);
    let in_low = e.icmp(Pred::Eq, hi, zero);
    let shifted = e.bin(BinOp::Sub, lo, low);
    e.select(in_low, shifted, lo)
}

/// The view of the window a high address dword names.
pub fn window_handle(e: &mut Emitter, hi: V, uniform: bool) -> V {
    e.same_block();
    if let Some(&h) = e.handles.get(&(hi, uniform)) {
        return h;
    }
    let h = new_window_handle(e, hi, uniform);
    e.handles.insert((hi, uniform), h);
    h
}

fn new_window_handle(e: &mut Emitter, hi: V, uniform: bool) -> V {
    let count = e.words.memory_windows.expect("prologue");
    let last = e.add_c(count, u32::MAX);
    let window = e.binary_op(ops::UMIN, e.t.i32, hi, last);
    let base = e.words.memory_base.expect("prologue");
    let index = e.add(base, window);
    heap_buffer(e, index, uniform)
}

/// A texture or sampler view in the PC heap, from the console address its descriptor was loaded from.
pub fn heap_view(e: &mut Emitter, address: V, sampler: bool, uniform: bool, kind: u32, extra: u32) -> V {
    let w = e.words;
    let (va, shift, base) = if sampler { (w.sampler_heap, w.sampler_shift, w.sampler_index) } else { (w.resource_heap, w.resource_shift, w.resource_index) };
    let rel = e.bin(BinOp::Sub, address, va.expect("prologue"));
    let slot = e.lshr(rel, shift.expect("prologue"));
    let count = root_dword(e, if sampler { SAMPLER_COUNT } else { RESOURCE_COUNT });
    let slot = e.binary_op(ops::UMIN, e.t.i32, slot, count);
    let base = if !sampler && kind & UAV_KIND != 0 { root_dword(e, UAV_INDEX) } else { base.expect("prologue") };
    let index = e.add(base, slot);
    if sampler {
        e.features.sampler_heap = true;
    } else {
        e.features.resource_heap = true;
    }
    let (heap, nonuniform) = (e.bool(sampler), e.bool(!uniform));
    let h = e.op(ops::CREATE_HANDLE_FROM_HEAP, None, e.t.handle, &[e.t.i32, e.t.i1, e.t.i1], &[index, heap, nonuniform]);
    annotate(e, h, kind, extra)
}

pub fn heap_buffer(e: &mut Emitter, index: V, uniform: bool) -> V {
    e.features.resource_heap = true;
    let (no, nonuniform) = (e.bool(false), e.bool(!uniform));
    let h = e.op(ops::CREATE_HANDLE_FROM_HEAP, None, e.t.handle, &[e.t.i32, e.t.i1, e.t.i1], &[index, no, nonuniform]);
    annotate(e, h, RAW_BUFFER_UAV, 0)
}

/// Adds a 32-bit offset to a 64-bit address.
/// Adds an offset to an address (within its 4 GiB window).
pub fn offset_address(e: &mut Emitter, lo: V, hi: V, offset: V) -> (V, V) {
    (e.add(lo, offset), hi)
}

/// Samplers programs build from constants each have a slot fixed by their descriptor's words (the same in every
/// build, whatever order programs compile in): the runtime puts the sampler for `words` at heap index
/// `LITERAL_SAMPLERS + literal_slot(words)`.
pub const LITERAL_SLOTS: u32 = 1024;
/// Chosen so the game's 28 constant samplers each get their own slot (the build reports any that share one).
const LITERAL_SEED: u64 = 1;

pub fn literal_slot(words: [u32; 4]) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ LITERAL_SEED;
    for b in words.iter().flat_map(|w| w.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    ((h ^ (h >> 32)) % LITERAL_SLOTS as u64) as u32
}

/// The literal samplers compiled so far, by slot; more than one descriptor in a slot is a collision.
pub fn literal_samplers() -> std::collections::BTreeMap<u32, Vec<[u32; 4]>> {
    LITERALS.lock().unwrap().clone()
}

static LITERALS: std::sync::Mutex<std::collections::BTreeMap<u32, Vec<[u32; 4]>>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

pub fn literal_sampler(e: &mut Emitter, words: [u32; 4], props: u32) -> V {
    let k = literal_slot(words);
    {
        let mut seen = LITERALS.lock().unwrap();
        let slot = seen.entry(k).or_default();
        if !slot.contains(&words) {
            slot.push(words);
        }
    }
    let base = root_dword(e, LITERAL_SAMPLERS);
    let index = e.add_c(base, k);
    e.features.sampler_heap = true;
    let (heap, nonuniform) = (e.bool(true), e.bool(false));
    let h = e.op(ops::CREATE_HANDLE_FROM_HEAP, None, e.t.handle, &[e.t.i32, e.t.i1, e.t.i1], &[index, heap, nonuniform]);
    annotate(e, h, props, 0)
}
