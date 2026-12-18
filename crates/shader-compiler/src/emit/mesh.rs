//! Mesh shaders (the console's NGG programs): lane `i` of the group exports vertex `i` and primitive `i`.
//! Output counts are set once, at the maxima, before anything runs; every primitive starts culled, and a
//! primitive export writes its indices and clears the cull bit.

use crate::corpus::Mesh;
use crate::dxil::function::Pred;
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::dxil::signature::kind;
use crate::ir::{Export, Function, Op, Value};

use super::context::Emitter;
use super::pixel::{element, Io};
use super::{vertex, Error};

const PRIMITIVE: u8 = 20;
const MESH_LDS_LIMIT: u32 = 28 * 1024 - 64;

pub fn lds_limit() -> u32 {
    MESH_LDS_LIMIT
}

pub fn plan(f: &Function, reads: Option<&std::collections::BTreeMap<u8, u8>>) -> Result<Io, Error> {
    let mut io = Io::default();
    let exports: Vec<Export> = f.blocks.iter().flat_map(|b| b.body.iter()).filter_map(|&v| if let Op::Export(x) = f.op(v) { Some(x) } else { None }).collect();
    let vertex_exports: Vec<Export> = exports.iter().copied().filter(|x| x.target != PRIMITIVE).collect();
    vertex::outputs(&mut io, &vertex_exports, reads)?;
    io.cull = Some(0);
    io.primitives.push(element("SV_CullPrimitive", 0, kind::CULL_PRIMITIVE, 1, 1, 1, None, 1));
    Ok(io)
}

fn group_index(e: &mut Emitter) -> V {
    e.flat_id.expect("mesh thread id")
}

/// Output counts at their maxima, and every primitive culled until its lane exports it.
pub fn prologue(e: &mut Emitter, mesh: &Mesh) -> Result<(), Error> {
    let (nv, np) = (e.u32(mesh.max_vertices.max(1)), e.u32(mesh.max_primitives.max(1)));
    e.op(ops::SET_MESH_OUTPUT_COUNTS, None, e.t.void, &[e.t.i32, e.t.i32], &[nv, np]);
    let threads: u32 = mesh.threads.iter().product::<u32>() / e.lanes;
    let gi = group_index(e);
    for k in 0..mesh.max_primitives.max(1).div_ceil(threads.max(1)) {
        let prim = e.add_c(gi, k * threads);
        let inside = e.icmp(Pred::Ult, prim, np);
        e.when(inside, |e| {
            let zero = e.u32(0);
            let yes = e.bool(true);
            indices(e, mesh, prim, [zero, zero, zero]);
            cull(e, prim, yes);
            Ok(vec![])
        })?;
    }
    Ok(())
}

fn indices(e: &mut Emitter, mesh: &Mesh, prim: V, i: [V; 3]) {
    let i32 = e.t.i32;
    if mesh.topology == 1 {
        e.op(ops::EMIT_INDICES, None, e.t.void, &[i32, i32, i32], &[prim, i[0], i[1]]);
    } else {
        e.op(ops::EMIT_INDICES, None, e.t.void, &[i32, i32, i32, i32], &[prim, i[0], i[1], i[2]]);
    }
}

fn cull(e: &mut Emitter, prim: V, culled: V) {
    let (sig, row, col) = (e.u32(0), e.u32(0), e.i8c(0));
    let i32 = e.t.i32;
    let value = e.zext(culled, i32);
    e.op(ops::STORE_PRIMITIVE_OUTPUT, Some(i32), e.t.void, &[i32, i32, e.t.i8, i32, i32], &[sig, row, col, value, prim]);
}

pub fn scalar(e: &mut Emitter, n: u32) -> Result<V, Error> {
    const SYSTEM: u32 = 8;
    if n >= SYSTEM {
        return Ok(if n < SYSTEM + e.target.user_sgprs { super::abi::root_dword(e, n) } else { e.u32(0) });
    }
    let gi = group_index(e);
    Ok(match n {
        2 => {
            let zero = e.u32(0);
            let g = e.op(ops::GROUP_ID, Some(e.t.i32), e.t.i32, &[e.t.i32], &[zero]);
            e.shl_c(g, 7)
        }
        3 => {
            let wave = e.lshr_c(gi, if e.target.wave32 { 5 } else { 6 });
            e.shl_c(wave, 24)
        }
        _ => e.u32(0),
    })
}

pub fn vector(e: &mut Emitter, n: u32, mesh: &Mesh) -> Result<V, Error> {
    if n != 5 {
        return Ok(e.u32(0));
    }
    let zero = e.u32(0);
    let g = e.op(ops::GROUP_ID, Some(e.t.i32), e.t.i32, &[e.t.i32], &[zero]);
    let threads: u32 = mesh.threads.iter().product();
    let k = e.u32(threads);
    let base = e.bin(crate::dxil::function::BinOp::Mul, g, k);
    let gi = group_index(e);
    Ok(e.add(base, gi))
}

/// Input v5 at this console wave's first lane.
pub fn first_lane(e: &mut Emitter, mesh: &Mesh) -> V {
    let zero = e.u32(0);
    let g = e.op(ops::GROUP_ID, Some(e.t.i32), e.t.i32, &[e.t.i32], &[zero]);
    let threads: u32 = mesh.threads.iter().product();
    let k = e.u32(threads);
    let base = e.bin(crate::dxil::function::BinOp::Mul, g, k);
    let gi = group_index(e);
    let first = e.and_c(gi, !63);
    e.add(base, first)
}

/// Test builds: every export also writes its four words to memory view `CAPTURE_WINDOW` (one past the windows
/// the program reads), at `((lane * 16 + slot) * 4 + component) * 4` (slot 0 the primitive, 1-4 positions, 5+
/// parameters).
pub static CAPTURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub const CAPTURE_WINDOW: u32 = 4;

pub fn capture_slot(target: u8) -> Option<u32> {
    match target {
        PRIMITIVE => Some(0),
        12..=15 => Some(1 + (target - 12) as u32),
        32..=42 => Some(5 + (target - 32) as u32),
        _ => None,
    }
}

fn capture(e: &mut Emitter, a: &[V], target: u8, gi: V) {
    let Some(slot) = capture_slot(target) else { return };
    let base = e.words.memory_base.expect("prologue");
    let index = e.add_c(base, CAPTURE_WINDOW);
    let handle = super::abi::heap_buffer(e, index, true);
    let lane = e.shl_c(gi, 4);
    let row = e.add_c(lane, slot);
    let at = e.shl_c(row, 4);
    let i32 = e.t.i32;
    let (undef, mask, align) = (e.undef(i32), e.i8c(15), e.u32(4));
    let active = a[4];
    let words = [a[0], a[1], a[2], a[3]];
    let _ = e.when(active, |e| {
        e.op(ops::RAW_BUFFER_STORE, Some(i32), e.t.void, &[e.t.handle, i32, i32, i32, i32, i32, i32, e.t.i8, i32], &[handle, at, undef, words[0], words[1], words[2], words[3], mask, align]);
        Ok(vec![])
    });
}

pub fn export(e: &mut Emitter, v: Value, x: Export, mesh: &Mesh) -> Result<(), Error> {
    let a = e.args(v)?;
    let active = a[4];
    let gi = group_index(e);
    if CAPTURE.load(std::sync::atomic::Ordering::Relaxed) {
        capture(e, &a, x.target, gi);
    }
    if x.target == PRIMITIVE {
        let packed = a[0];
        let m = *mesh;
        e.when(active, |e| {
            let i: [V; 3] = [0u32, 10, 20].map(|s| {
                let x = e.lshr_c(packed, s);
                e.and_c(x, 0x1FF)
            });
            indices(e, &m, gi, i);
            let top = e.lshr_c(packed, 31);
            let zero = e.u32(0);
            let culled = e.icmp(Pred::Ne, top, zero);
            cull(e, gi, culled);
            Ok(vec![])
        })?;
        return Ok(());
    }
    let id = {
        let io = e.io.as_ref().expect("mesh plan");
        match x.target {
            12..=15 => io.positions[(x.target - 12) as usize],
            32..=63 => io.params.get(&(x.target - 32)).copied(),
            _ => None,
        }
    };
    let Some(id) = id else { return Ok(()) };
    let float = true;
    let cols = e.io.as_ref().expect("mesh plan").outputs[id as usize].cols as u32;
    let every = (13..=15).contains(&x.target);
    e.when(active, |e| {
        for c in 0..cols {
            let written = x.enable >> c & 1 == 1;
            if written || every {
                let ty = if float { e.t.f32 } else { e.t.i32 };
                let raw = if written { a[c as usize] } else { e.u32(0) };
                let value = if float { e.float_view(raw) } else { raw };
                let (sig, row, col) = (e.u32(id), e.u32(0), e.i8c(c as u8));
                e.op(ops::STORE_VERTEX_OUTPUT, Some(ty), e.t.void, &[e.t.i32, e.t.i32, e.t.i8, ty, e.t.i32], &[sig, row, col, value, gi]);
            }
        }
        Ok(vec![])
    })?;
    Ok(())
}
