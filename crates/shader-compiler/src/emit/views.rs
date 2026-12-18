//! Buffer descriptors as D3D views. A descriptor read from console memory is a slot of the console's resource
//! heap: the runtime keeps a constant buffer view and a raw buffer view of each buffer slot, at
//! `CONSTANT_VIEWS + slot` and `RAW_VIEWS + slot`. A descriptor held in four user dwords (a root constant
//! buffer or root view) gets its views at `INLINE_VIEWS + 2 * dword` (constant buffer) and `+ 1` (raw).
//! Constant buffer views cover `min(records, 64 KiB)` bytes rounded up to 256; raw views cover the bytes the
//! descriptor's range check allows (`records`, times the stride when it has one). Descriptors built any other
//! way are read through memory windows (see `memory`).

use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Input, Op, Value};

use super::abi;
use super::context::Emitter;

const CBUFFER: u32 = 13;
const RAW_UAV: u32 = 11 | 1 << 12;
/// The largest constant buffer view.
pub const CONSTANT_LIMIT: u32 = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Constants,
    Raw,
}

/// Whether buffers are read through views at all (a harness without a runtime to make them turns this off).
pub static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The view of the descriptor whose four words are `words`, when it can be named.
pub fn view(e: &mut Emitter, words: &[Value], kind: Kind) -> Option<V> {
    if !ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let f = e.f;
    let uniform = words.iter().all(|&w| e.is_uniform(w));
    // A buffer descriptor read from memory is followed to its address through the memory windows (by the
    // caller): its words are all a buffer needs, whatever heap slot (covered or not) it was read from.
    let index = if e.addresses.contains_key(&words[0]) {
        return None;
    } else {
        let Op::Input(Input::Scalar(n)) = f.op(words[0]) else { return None };
        let inline = abi::user_dword(e, n as u32 + 3) && words.iter().enumerate().all(|(k, &w)| f.op(w) == Op::Input(Input::Scalar(n + k as u8)));
        if !inline {
            return None;
        }
        let base = abi::root_dword(e, abi::INLINE_VIEWS);
        e.add_c(base, 2 * n as u32 + (kind == Kind::Raw) as u32)
    };
    e.features.resource_heap = true;
    let (no, nonuniform) = (e.bool(false), e.bool(!uniform));
    let h = e.op(ops::CREATE_HANDLE_FROM_HEAP, None, e.t.handle, &[e.t.i32, e.t.i1, e.t.i1], &[index, no, nonuniform]);
    Some(match kind {
        Kind::Constants => abi::annotate(e, h, CBUFFER, CONSTANT_LIMIT),
        Kind::Raw => abi::annotate(e, h, RAW_UAV, 0),
    })
}

/// `n` dwords of a constant buffer view from byte `constant`.
pub fn constants(e: &mut Emitter, handle: V, constant: u32, n: u32) -> Vec<V> {
    let i32 = e.t.i32;
    let mut rows: Vec<(u32, V)> = Vec::new();
    let mut out = Vec::with_capacity(n as usize);
    for k in 0..n {
        let byte = constant.wrapping_add(4 * k);
        let r = byte >> 4;
        let row = match rows.iter().find(|(x, _)| *x == r) {
            Some(&(_, v)) => v,
            None => {
                let index = e.u32(r);
                let v = e.op(ops::CBUFFER_LOAD_LEGACY, Some(i32), e.t.cbufret_i32, &[e.t.handle, i32], &[handle, index]);
                rows.push((r, v));
                v
            }
        };
        out.push(e.extract(row, (byte >> 2) & 3));
    }
    out
}
