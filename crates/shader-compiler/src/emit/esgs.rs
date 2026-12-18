//! Geometry pipelines: the console runs the vertex half (ES) and the geometry half (GS) as one merged wave
//! that hands vertices over in shared memory. Here the ES becomes a vertex shader whose shared-memory record
//! is its output (`ESGS` registers), and the GS a geometry shader that reads those records as its inputs and
//! turns each vertex it writes and emits (`s_sendmsg`) into geometry shader outputs. Both run as one-lane waves:
//! lane and wave numbers read 0, and the system registers say one vertex or one primitive.

use crate::corpus::{Declared, Geometry};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::dxil::signature::{kind, F32, U32};
use crate::ir::{Action, Element as Layout, Function, IntOp, Memory, Op, Value};

use super::context::{Emitter, Lowered};
use super::pixel::{element, Io};
use super::{vertex, Error};

/// Dwords between input vertex records in the emulated shared memory (the GS's vertex offsets).
const RECORD: u32 = 64;
const POSITION: u32 = 1;

pub fn plan_export(f: &Function, declared: &[Declared]) -> Result<Io, Error> {
    let mut io = vertex::plan(f)?;
    io.outputs.clear();
    io.positions = [None; 4];
    io.params.clear();
    for (row, d) in registers(declared).into_iter().enumerate() {
        io.params.insert(d as u8, io.outputs.len() as u32);
        io.outputs.push(element("ESGS", d, kind::ARBITRARY, U32, 0, 4, Some(row as u32), 15));
    }
    Ok(io)
}

fn registers(declared: &[Declared]) -> Vec<u32> {
    let mut r: Vec<u32> = declared.iter().filter(|d| d.register != u32::MAX).map(|d| d.register).collect();
    r.sort_unstable();
    r.dedup();
    r
}

pub fn plan_geometry(inputs: &[Declared], outputs: &[Declared]) -> Result<Io, Error> {
    let mut io = Io::default();
    for (row, d) in registers(inputs).into_iter().enumerate() {
        io.fetch.insert(d, io.inputs.len() as u32);
        io.inputs.push(element("ESGS", d, kind::ARBITRARY, U32, 0, 4, Some(row as u32), 15));
    }
    let mut param = 0u8;
    let mut row = 0;
    let mut declared: Vec<&Declared> = outputs.iter().filter(|d| d.register != u32::MAX).collect();
    declared.sort_by_key(|d| d.register);
    for d in declared {
        let cols = (8 - d.mask.max(1).leading_zeros()) as u8;
        io.params.insert(d.register as u8, io.outputs.len() as u32);
        if d.system == POSITION {
            io.positions[0] = Some(io.outputs.len() as u32);
            io.outputs.push(element("SV_Position", 0, kind::POSITION, F32, 4, 4, Some(row), 15));
        } else {
            io.outputs.push(element("ATTR", param as u32, kind::ARBITRARY, F32, 0, cols, Some(row), ((1u32 << cols) - 1) as u8));
            param += 1;
        }
        row += 1;
    }
    Ok(io)
}

pub fn scalar(e: &mut Emitter, n: u32) -> Result<V, Error> {
    const SYSTEM: u32 = 8;
    const WAVE_INFO: u32 = 3;
    if n >= SYSTEM {
        return Ok(if n < SYSTEM + e.target.user_sgprs { super::abi::root_dword(e, n) } else { e.u32(0) });
    }
    Ok(match n {
        WAVE_INFO if e.target.geometry.is_some() => e.u32(1 << 8),
        WAVE_INFO => e.u32(1),
        _ => e.u32(0),
    })
}

pub fn vector(e: &mut Emitter, n: u32) -> Result<V, Error> {
    if e.target.geometry.is_none() {
        return vertex::vector_input(e, n);
    }
    Ok(match n {
        0 => e.u32(RECORD << 16),
        1 => e.u32(2 * RECORD),
        _ => e.u32(0),
    })
}

fn store(e: &mut Emitter, register: u32, col: u32, value: V) {
    let Some(&id) = e.io.as_ref().expect("plan").params.get(&(register as u8)) else { return };
    let element = &e.io.as_ref().unwrap().outputs[id as usize];
    if col >= element.cols as u32 {
        return;
    }
    let float = element.comp_type == F32;
    super::pixel::store(e, id, col, value, float);
}

/// Shared-memory stores and loads: the ES record, the GS's input vertices and its output vertices.
pub fn shared(e: &mut Emitter, v: Value, m: Memory) -> Result<Lowered, Error> {
    let f = e.f;
    let a = e.args(v)?;
    if m.element != Layout::Dword {
        return Err(Error::unsupported("narrow shared access in a geometry pipeline"));
    }
    match (m.action, e.target.geometry) {
        (Action::Store, None) => {
            let Some(at) = e.constant_of(a[0]) else { return Err(Error::unsupported("ES record at a run-time address")) };
            let data = a[1..a.len() - 1].to_vec();
            for (k, &x) in data.iter().enumerate() {
                let dword = at as u32 / 4 + k as u32;
                store(e, dword / 4, dword % 4, x);
            }
            Ok(Lowered::Missing)
        }
        (Action::Load, Some(_)) => {
            let Some(at) = e.constant_of(a[0]) else { return Err(Error::unsupported("GS input at a run-time address")) };
            let at = at as u32 / 4;
            let mut out = Vec::new();
            for k in 0..m.dwords as u32 {
                let (vertex, dword) = ((at + k) / RECORD, (at + k) % RECORD);
                let id = e.io.as_ref().unwrap().fetch.get(&(dword / 4)).copied();
                out.push(match id {
                    Some(id) => {
                        let (sig, row, col, vx) = (e.u32(id), e.u32(0), e.i8c((dword % 4) as u8), e.u32(vertex));
                        let i32 = e.t.i32;
                        e.op(ops::LOAD_INPUT, Some(i32), i32, &[i32, i32, e.t.i8, i32], &[sig, row, col, vx])
                    }
                    None => e.u32(0),
                });
            }
            Ok(Lowered::Many(out))
        }
        (Action::Store, Some(g)) => {
            let address = f.args(v)[0];
            let offset = match f.op(address) {
                Op::Int(IntOp::Add) => match f.op(f.args(address)[1]) {
                    Op::Const(c) => c,
                    _ => 0,
                },
                _ => 0,
            };
            let size = 4 * e.io.as_ref().unwrap().params.keys().map(|&r| r as u32 + 1).max().unwrap_or(1);
            let data = a[1..a.len() - 1].to_vec();
            let _ = g;
            for (k, &x) in data.iter().enumerate() {
                let dword = (offset / 4 + k as u32) % size;
                store(e, dword / 4, dword % 4, x);
            }
            Ok(Lowered::Missing)
        }
        _ => Err(Error::unsupported("shared memory read in an ES or written by a GS")),
    }
}

/// `s_sendmsg` of a geometry program: emit and cut.
pub fn message(e: &mut Emitter, id: u16, _g: &Geometry) {
    const GS: u16 = 2;
    if id & 0xF != GS {
        return;
    }
    let stream = e.i8c(((id >> 8) & 3) as u8);
    let op = match (id >> 4) & 3 {
        1 => ops::CUT_STREAM,
        2 => ops::EMIT_STREAM,
        3 => ops::EMIT_THEN_CUT_STREAM,
        _ => return,
    };
    e.op(op, None, e.t.void, &[e.t.i8], &[stream]);
}
