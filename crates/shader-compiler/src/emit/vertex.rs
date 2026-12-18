//! Vertex shaders: the fetch routine's registers become input-layout elements (raw dwords, the PC input
//! assembler converting formats as the console's routine did), exports become position, clip and attributes.

use std::collections::BTreeMap;

use crate::dxil::module::Value as V;
use crate::dxil::signature::{kind, F32, U32};
use crate::ir::{Export, Function, Input, Op, Value};

use super::context::{Emitter, Lowered};
use super::pixel::{element, load, store, Io};
use super::Error;

const POSITION: u8 = 12;
const PARAM: u8 = 32;

pub fn plan(f: &Function) -> Result<Io, Error> {
    let mut io = Io::default();
    let mut registers: BTreeMap<u32, u8> = BTreeMap::new();
    let (mut vertex_id, mut instance_id) = (false, false);
    let mut exports: Vec<Export> = Vec::new();
    for &v in f.inputs.iter().chain(f.blocks.iter().flat_map(|b| b.body.iter())) {
        match f.op(v) {
            Op::Input(Input::Vector(0)) => vertex_id = true,
            Op::Input(Input::Vector(3)) => instance_id = true,
            Op::Extract(k) if f.op(f.args(v)[0]) == Op::VertexFetch => *registers.entry(k as u32 / 4).or_default() |= 1 << (k % 4),
            Op::Export(x) => exports.push(x),
            _ => {}
        }
    }
    let mut row = 0;
    for (&r, &used) in &registers {
        io.fetch.insert(r, io.inputs.len() as u32);
        io.inputs.push(element("ATTRIB", r, kind::ARBITRARY, U32, 0, 4, Some(row), used));
        row += 1;
    }
    if vertex_id {
        io.vertex_id = Some(io.inputs.len() as u32);
        io.inputs.push(element("SV_VertexID", 0, kind::VERTEX_ID, U32, 0, 1, Some(row), 1));
        row += 1;
    }
    if instance_id {
        io.instance_id = Some(io.inputs.len() as u32);
        io.inputs.push(element("SV_InstanceID", 0, kind::INSTANCE_ID, U32, 0, 1, Some(row), 1));
    }
    outputs(&mut io, &exports, None)?;
    Ok(io)
}

/// Position, clip distances and attributes, by export target.
/// `reads`, when the pixel stage is known: the channels it reads of each attribute; others are dropped.
pub fn outputs(io: &mut Io, exports: &[Export], reads: Option<&BTreeMap<u8, u8>>) -> Result<(), Error> {
    let mut positions = [0u8; 4];
    let mut params: BTreeMap<u8, u8> = BTreeMap::new();
    for x in exports {
        match x.target {
            12..=15 => positions[(x.target - POSITION) as usize] |= x.enable & 15,
            32..=63 => {
                *params.entry(x.target - PARAM).or_default() |= x.enable & 15;
            }
            20..=21 => {}
            t => return Err(Error::unsupported(format!("vertex export target {t}"))),
        }
    }
    let mut row = 0;
    if positions[0] != 0 {
        io.positions[0] = Some(io.outputs.len() as u32);
        io.outputs.push(element("SV_Position", 0, kind::POSITION, F32, 4, 4, Some(row), 15));
        row += 1;
    }
    for p in 1..4 {
        if positions[p] != 0 {
            let cols = (8 - positions[p].leading_zeros()) as u8;
            io.positions[p] = Some(io.outputs.len() as u32);
            io.outputs.push(element("SV_ClipDistance", p as u32 - 1, kind::CLIP_DISTANCE, F32, 2, cols, Some(row), ((1u32 << cols) - 1) as u8));
            row += 1;
        }
    }
    if let Some(reads) = reads {
        for (slot, written) in params.iter_mut() {
            *written &= reads.get(slot).copied().unwrap_or(0);
        }
        params.retain(|_, w| *w != 0);
    }
    let mut fill: Vec<u8> = Vec::new();
    for (&slot, &written) in &params {
        let cols = (8 - written.max(1).leading_zeros()) as u8;
        let at = fill.iter().position(|&used| used + cols <= 4).unwrap_or_else(|| {
            fill.push(0);
            fill.len() - 1
        });
        let mut el = element("ATTR", slot as u32, kind::ARBITRARY, F32, 0, cols, Some(row + at as u32), ((1u32 << cols) - 1) as u8);
        el.col = fill[at];
        fill[at] += cols;
        io.params.insert(slot, io.outputs.len() as u32);
        io.outputs.push(el);
    }
    Ok(())
}

pub fn vector_input(e: &mut Emitter, n: u32) -> Result<V, Error> {
    let io = e.io.as_ref().expect("vertex plan");
    Ok(match (n, io.vertex_id, io.instance_id) {
        (0, Some(id), _) => load(e, id, 0, false),
        (3, _, Some(id)) => load(e, id, 0, false),
        _ => e.u32(0),
    })
}

pub fn fetch(e: &mut Emitter) -> Result<Lowered, Error> {
    let registers: Vec<(u32, u32)> = e.io.as_ref().expect("vertex plan").fetch.iter().map(|(&r, &id)| (r, id)).collect();
    let zero = e.u32(0);
    let mut out = vec![zero; 64];
    for (r, id) in registers {
        for c in 0..4 {
            if let Some(slot) = out.get_mut((4 * r + c) as usize) {
                let _ = slot;
            }
            let v = load(e, id, c, false);
            if let Some(slot) = out.get_mut((4 * r + c) as usize) {
                *slot = v;
            }
        }
    }
    Ok(Lowered::Many(out))
}

pub fn export(e: &mut Emitter, v: Value, x: Export) -> Result<(), Error> {
    let a = e.args(v)?;
    let active = a[4];
    let id = {
        let io = e.io.as_ref().expect("vertex plan");
        match x.target {
            12..=15 => io.positions[(x.target - POSITION) as usize],
            32..=63 => io.params.get(&(x.target - PARAM)).copied(),
            _ => None,
        }
    };
    let Some(id) = id else { return Ok(()) };
    let float = true;
    let cols = e.io.as_ref().expect("vertex plan").outputs[id as usize].cols as u32;
    let every = (13..=15).contains(&x.target);
    e.when(active, |e| {
        for c in 0..cols {
            if x.enable >> c & 1 == 1 {
                store(e, id, c, a[c as usize], float);
            } else if every {
                let zero = e.u32(0);
                store(e, id, c, zero, float);
            }
        }
        Ok(vec![])
    })?;
    Ok(())
}
