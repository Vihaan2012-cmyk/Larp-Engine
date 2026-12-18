//! Pixel shaders: inputs by `SPI_PS_INPUT_ADDR`, attributes read flat at each vertex and interpolated by the
//! program itself (as the console's `v_interp` does), exports as render target, depth and coverage outputs.

use std::collections::BTreeMap;

use crate::corpus::Pixel;
use crate::dxil::function::{BinOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::dxil::signature::{kind, Element, F32, U32};
use crate::ir::{Export, Function, Input, Interp, InterpStep, Op, Value};

use super::context::Emitter;
use super::Error;

const SIZES: [u8; 16] = [2, 2, 2, 3, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1];
const POS_X: u8 = 8;
const FRONT_FACE: u8 = 12;
const ANCILLARY: u8 = 13;
const COVERAGE: u8 = 14;
const POS_FIXED: u8 = 15;

/// Interpolation mode of each barycentric input (perspective sample, center, centroid; pull model;
/// linear sample, center, centroid).
const MODES: [u8; 7] = [6, 2, 3, 0, 7, 4, 5];

#[derive(Default)]
pub struct Io {
    pub inputs: Vec<Element>,
    pub outputs: Vec<Element>,
    registers: Vec<(u8, u8)>,
    position: Option<u32>,
    front_face: Option<u32>,
    barycentrics: [Option<u32>; 7],
    attributes: BTreeMap<u8, u32>,
    targets: [Option<u32>; 8],
    depth: Option<u32>,
    stencil: Option<u32>,
    mask: Option<u32>,
    pub(super) fetch: BTreeMap<u32, u32>,
    pub(super) vertex_id: Option<u32>,
    pub(super) instance_id: Option<u32>,
    pub(super) positions: [Option<u32>; 4],
    pub(super) params: BTreeMap<u8, u32>,
    pub primitives: Vec<Element>,
    pub(super) cull: Option<u32>,
    /// Attribute slots the hardware interpolates (every read the same barycentric mode, full precision).
    interpolated: BTreeMap<u8, u32>,
    /// Linked to a previous stage: the channels it writes of each slot (others read as 0).
    written: Option<BTreeMap<u8, u8>>,
}

impl Io {
    pub fn depth_output(&self) -> bool {
        self.depth.is_some()
    }

    pub fn uses_barycentrics(&self) -> bool {
        self.barycentrics.iter().any(Option::is_some) || !self.attributes.is_empty()
    }

    pub fn uses_stencil(&self) -> bool {
        self.stencil.is_some()
    }
}

pub(super) fn element(name: &str, index: u32, kind: u8, comp_type: u8, interp: u8, cols: u8, row: Option<u32>, used: u8) -> Element {
    Element { name: name.to_string(), index, kind, comp_type, interp, cols, row, col: 0, used }
}

pub fn plan(f: &Function, pixel: &Pixel, linked: Option<&BTreeMap<u8, (u32, u8)>>) -> Result<Io, Error> {
    let mut io = Io::default();
    for bit in 0..16u8 {
        if pixel.input_addr >> bit & 1 == 1 {
            for c in 0..SIZES[bit as usize] {
                io.registers.push((bit, c));
            }
        }
    }
    let mut fields = 0u32;
    let mut position_used = 0u8;
    let mut channels: BTreeMap<u8, u8> = BTreeMap::new();
    let mut exports: Vec<Export> = Vec::new();
    let nodes = || f.inputs.iter().chain(f.blocks.iter().flat_map(|b| b.body.iter()));
    for &v in nodes() {
        if let Op::Interp(i) = f.op(v) {
            *channels.entry(pixel.slot(i.attribute)).or_default() |= 1 << i.channel;
        }
    }
    let mut modes = interpolation(f, pixel, &io.registers);
    if let Some(linked) = linked {
        mixed_rows(&mut modes, &channels, linked);
    }
    let interpolated_only = barycentric_users(f, &modes);
    for &v in nodes() {
        match f.op(v) {
            Op::Input(Input::Vector(n)) => {
                if let Some(&(field, c)) = io.registers.get(n as usize) {
                    if interpolated_only.contains(&v) {
                        continue;
                    }
                    fields |= 1 << field;
                    if (POS_X..POS_X + 4).contains(&field) {
                        position_used |= 1 << (field - POS_X);
                    }
                    if field == POS_FIXED {
                        position_used |= 3;
                    }
                    let _ = c;
                }
            }
            Op::Export(x) => exports.push(x),
            _ => {}
        }
    }
    if fields & (1 << 3 | 1 << 7) != 0 {
        return Err(Error::unsupported("pull-model or line stipple pixel inputs"));
    }
    let mut row = 0;
    if position_used != 0 {
        io.position = Some(io.inputs.len() as u32);
        io.inputs.push(element("SV_Position", 0, kind::POSITION, F32, 4, 4, Some(row), position_used));
        row += 1;
    }
    if let Some(linked) = linked {
        io.written = Some(linked.iter().map(|(&s, &(_, mask))| (s, mask >> mask.trailing_zeros().min(7))).collect());
    }
    let mut last = row;
    for (&slot, &used) in &channels {
        // Linked, an input spans its output's columns: mesh to pixel linkage wants the masks equal.
        let (place, col, used, span) = match linked {
            None => (row, 0, used, used),
            Some(linked) => {
                let Some(&(at, mask)) = linked.get(&slot) else { continue };
                let col = mask.trailing_zeros().min(3) as u8;
                let used = used & (mask >> col);
                if used == 0 {
                    continue;
                }
                (at, col, used, mask >> col)
            }
        };
        let cols = (8 - span.max(1).leading_zeros()) as u8;
        let id = io.inputs.len() as u32;
        let mut el = match modes.get(&slot) {
            Some(&field) => {
                io.interpolated.insert(slot, id);
                element("ATTR", slot as u32, kind::ARBITRARY, F32, MODES[field as usize], cols, Some(place), used)
            }
            None => {
                io.attributes.insert(slot, id);
                element("ATTR", slot as u32, kind::ARBITRARY, F32, 1, cols, Some(place), 0)
            }
        };
        el.col = col;
        io.inputs.push(el);
        row += 1;
        last = last.max(place + 1);
    }
    if linked.is_some() {
        row = last.max(row).max(linked.and_then(|l| l.values().map(|&(r, _)| r + 1).max()).unwrap_or(0));
    }
    if fields & 1 << FRONT_FACE != 0 {
        io.front_face = Some(io.inputs.len() as u32);
        io.inputs.push(element("SV_IsFrontFace", 0, kind::IS_FRONT_FACE, U32, 1, 1, Some(row), 1));
    }
    for (field, &mode) in MODES.iter().enumerate() {
        if fields & 1 << field != 0 {
            let index = io.barycentrics.iter().filter(|b| b.is_some()).count() as u32;
            io.barycentrics[field] = Some(io.inputs.len() as u32);
            io.inputs.push(element("SV_Barycentrics", index, kind::BARYCENTRICS, F32, mode, 3, None, 6));
        }
    }

    let mut targets = [0u8; 8];
    let (mut depth, mut stencil, mut mask) = (false, false, false);
    for x in &exports {
        match x.target {
            0..=7 => targets[x.target as usize] |= if x.compressed { 15 } else { x.enable & 15 },
            8 => {
                depth |= x.enable & 1 != 0;
                stencil |= x.enable & 2 != 0;
                mask |= x.enable & 4 != 0;
            }
            9 => {}
            t => return Err(Error::unsupported(format!("pixel export target {t}"))),
        }
    }
    for (t, &used) in targets.iter().enumerate() {
        if used != 0 {
            io.targets[t] = Some(io.outputs.len() as u32);
            io.outputs.push(element("SV_Target", t as u32, kind::TARGET, F32, 0, 4, Some(t as u32), 15));
        }
    }
    if depth {
        io.depth = Some(io.outputs.len() as u32);
        io.outputs.push(element("SV_Depth", 0, kind::DEPTH, F32, 0, 1, None, 1));
    }
    if stencil {
        io.stencil = Some(io.outputs.len() as u32);
        io.outputs.push(element("SV_StencilRef", 0, kind::STENCIL_REF, U32, 0, 1, None, 1));
    }
    if mask {
        io.mask = Some(io.outputs.len() as u32);
        io.outputs.push(element("SV_Coverage", 0, kind::COVERAGE, U32, 0, 1, None, 1));
    }
    Ok(io)
}

/// Slots sharing a row with another slot of a different interpolation mode (one row has one mode): all of
/// them are read at each vertex and interpolated by the program, as the console does.
fn mixed_rows(modes: &mut BTreeMap<u8, u8>, channels: &BTreeMap<u8, u8>, linked: &BTreeMap<u8, (u32, u8)>) {
    let mut rows: BTreeMap<u32, Vec<(u8, u8)>> = BTreeMap::new();
    for (&slot, &used) in channels {
        let Some(&(row, mask)) = linked.get(&slot) else { continue };
        if used & (mask >> mask.trailing_zeros().min(3)) != 0 {
            rows.entry(row).or_default().push((slot, modes.get(&slot).map_or(1, |&field| MODES[field as usize])));
        }
    }
    for slots in rows.values().filter(|s| s.iter().any(|&(_, m)| m != s[0].1)) {
        for (slot, _) in slots {
            modes.remove(slot);
        }
    }
}

/// The barycentric register field each attribute slot is interpolated with, for slots whose every read
/// is a full-precision `p1` + `p2` pair on one mode's (i, j) registers.
fn interpolation(f: &Function, pixel: &Pixel, registers: &[(u8, u8)]) -> BTreeMap<u8, u8> {
    let field_of = |v: Value| match f.op(v) {
        Op::Input(Input::Vector(n)) => registers.get(n as usize).copied(),
        _ => None,
    };
    let mut mode: BTreeMap<u8, Option<u8>> = BTreeMap::new();
    let mut users: BTreeMap<u32, u32> = BTreeMap::new();
    for &v in f.blocks.iter().flat_map(|b| b.body.iter()) {
        for &a in f.args(v) {
            *users.entry(a.0).or_default() += 1;
        }
    }
    for &v in f.blocks.iter().flat_map(|b| b.body.iter()) {
        let Op::Interp(i) = f.op(v) else { continue };
        let slot = pixel.slot(i.attribute);
        let found = match i.step {
            InterpStep::P2 if !i.half => {
                let (partial, j) = (f.args(v)[0], f.args(v)[1]);
                match (f.op(partial), field_of(j)) {
                    (Op::Interp(p), Some((jf, 1))) if p.step == InterpStep::P1 && !p.half && p.attribute == i.attribute && p.channel == i.channel && users.get(&partial.0) == Some(&1) => match field_of(f.args(partial)[0]) {
                        Some((f_i, 0)) if f_i == jf && (jf <= 6) && jf != 3 => Some(jf),
                        _ => None,
                    },
                    _ => None,
                }
            }
            InterpStep::P1 if !i.half => continue,
            _ => None,
        };
        let entry = mode.entry(slot).or_insert(found);
        if *entry != found {
            *entry = None;
        }
    }
    for &v in f.blocks.iter().flat_map(|b| b.body.iter()) {
        if let Op::Interp(i) = f.op(v)
            && i.step == InterpStep::P1
            && !i.half
            && !mode.contains_key(&pixel.slot(i.attribute))
        {
            mode.insert(pixel.slot(i.attribute), None);
        }
    }
    mode.into_iter().filter_map(|(slot, m)| m.map(|m| (slot, m))).collect()
}

/// Barycentric registers whose only uses are interpolations the hardware now does.
fn barycentric_users(f: &Function, modes: &BTreeMap<u8, u8>) -> std::collections::BTreeSet<Value> {
    let _ = modes;
    let mut ok: BTreeMap<Value, bool> = BTreeMap::new();
    for &v in f.blocks.iter().flat_map(|b| b.body.iter()) {
        let interp = matches!(f.op(v), Op::Interp(i) if !i.half && matches!(i.step, InterpStep::P1 | InterpStep::P2));
        for &a in f.args(v) {
            if a.0 != u32::MAX && matches!(f.op(a), Op::Input(Input::Vector(_))) {
                let e = ok.entry(a).or_insert(true);
                *e &= interp;
            }
        }
    }
    ok.into_iter().filter(|(_, only)| *only).map(|(v, _)| v).collect()
}

pub(super) fn load(e: &mut Emitter, id: u32, col: u32, float: bool) -> V {
    let ty = if float { e.t.f32 } else { e.t.i32 };
    let (sig, row, c) = (e.u32(id), e.u32(0), e.i8c(col as u8));
    let undef = e.undef(e.t.i32);
    let v = e.op(ops::LOAD_INPUT, Some(ty), ty, &[e.t.i32, e.t.i32, e.t.i8, e.t.i32], &[sig, row, c, undef]);
    if float { e.to_bits(v) } else { v }
}

pub fn vector_input(e: &mut Emitter, n: u32) -> Result<V, Error> {
    let io = e.io.as_ref().expect("pixel plan");
    let Some(&(field, c)) = io.registers.get(n as usize) else { return Ok(e.u32(0)) };
    let (position, front_face, bary) = (io.position, io.front_face, io.barycentrics);
    Ok(match field {
        0..=6 => match bary[field as usize] {
            Some(id) => load(e, id, 1 + c as u32, true),
            None => e.u32(0),
        },
        8..=11 => load(e, position.expect("planned"), (field - POS_X) as u32, true),
        FRONT_FACE => {
            let ff = load(e, front_face.expect("planned"), 0, false);
            let zero = e.u32(0);
            let front = e.icmp(Pred::Ne, ff, zero);
            let (one, minus) = (e.u32(0x3F80_0000), e.u32(0xBF80_0000));
            e.select(front, one, minus)
        }
        ANCILLARY => e.u32(0),
        COVERAGE => e.op(ops::COVERAGE, None, e.t.i32, &[], &[]),
        POS_FIXED => {
            let id = position.expect("planned");
            let (x, y) = (load(e, id, 0, true), load(e, id, 1, true));
            let fixed = |e: &mut Emitter, v: V| {
                let f = e.to_float(v);
                let sixteen = e.f32c(16.0);
                let s = e.bin(BinOp::Mul, f, sixteen);
                let i = e.cast(crate::dxil::function::CastOp::FpToUi, s, e.t.i32);
                e.and_c(i, 0xFFFF)
            };
            let (fx, fy) = (fixed(e, x), fixed(e, y));
            let hi = e.shl_c(fy, 16);
            e.or(fx, hi)
        }
        _ => e.u32(0),
    })
}

/// The attribute's raw dword (channel) at a vertex of the primitive.
fn at_vertex(e: &mut Emitter, id: u32, channel: u8, vertex: u8) -> V {
    let (sig, row, col, vx) = (e.u32(id), e.u32(0), e.i8c(channel), e.i8c(vertex));
    let (i32, f32) = (e.t.i32, e.t.f32);
    e.op(ops::ATTRIBUTE_AT_VERTEX, Some(f32), f32, &[i32, i32, e.t.i8, e.t.i8], &[sig, row, col, vx])
}

fn as_float(e: &mut Emitter, raw: V, i: Interp) -> V {
    if !i.half {
        return raw;
    }
    let raw = e.to_bits(raw);
    let x = e.lshr_c(raw, if i.high { 16 } else { 0 });
    let x = e.and_c(x, 0xFFFF);
    e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[x])
}

pub fn interp(e: &mut Emitter, v: Value, i: Interp) -> Result<V, Error> {
    let pixel = e.target.pixel.expect("pixel");
    let slot = pixel.slot(i.attribute);
    if let Some(written) = &e.io.as_ref().expect("pixel plan").written
        && written.get(&slot).is_none_or(|&w| w >> i.channel & 1 == 0)
    {
        return Ok(e.u32(0));
    }
    if let Some(&id) = e.io.as_ref().expect("pixel plan").interpolated.get(&slot) {
        return Ok(match i.step {
            InterpStep::P2 => load(e, id, i.channel as u32, true),
            _ => e.u32(0),
        });
    }
    let id = *e.io.as_ref().expect("pixel plan").attributes.get(&slot).ok_or_else(|| Error::Internal("unplanned attribute".into()))?;
    let a = e.args(v)?;
    let vertex = |e: &mut Emitter, k: u8| {
        let raw = at_vertex(e, id, i.channel, k);
        as_float(e, raw, i)
    };
    let p0 = vertex(e, 0);
    let r = match i.step {
        InterpStep::P1 => {
            let p1 = vertex(e, 1);
            let d = e.bin(BinOp::Sub, p1, p0);
            let w = e.to_float(a[0]);
            let s = e.bin(BinOp::Mul, d, w);
            e.bin(BinOp::Add, p0, s)
        }
        InterpStep::P2 => {
            let p2 = vertex(e, 2);
            let d = e.bin(BinOp::Sub, p2, p0);
            let w = e.to_float(a[1]);
            let s = e.bin(BinOp::Mul, d, w);
            let partial = e.to_float(a[0]);
            e.bin(BinOp::Add, partial, s)
        }
        InterpStep::Constant(2) => p0,
        InterpStep::Constant(k) => {
            let p = vertex(e, k + 1);
            e.bin(BinOp::Sub, p, p0)
        }
    };
    if i.half && i.step == InterpStep::P2 {
        return Ok(super::float::half(e, r));
    }
    if i.half && matches!(i.step, InterpStep::Constant(_)) {
        return Ok(super::float::half(e, r));
    }
    Ok(e.to_bits(r))
}

pub(super) fn store(e: &mut Emitter, id: u32, col: u32, value: V, float: bool) {
    let ty = if float { e.t.f32 } else { e.t.i32 };
    let value = if float { e.float_view(value) } else { value };
    let (sig, row, c) = (e.u32(id), e.u32(0), e.i8c(col as u8));
    e.op(ops::STORE_OUTPUT, Some(ty), e.t.void, &[e.t.i32, e.t.i32, e.t.i8, ty], &[sig, row, c, value]);
}

pub fn export(e: &mut Emitter, v: Value, x: Export) -> Result<(), Error> {
    let a = e.args(v)?;
    let active = a[4];
    let (targets, depth, stencil, mask) = {
        let io = e.io.as_ref().expect("pixel plan");
        (io.targets, io.depth, io.stencil, io.mask)
    };
    e.when(active, |e| {
        match x.target {
            0..=7 => {
                let id = targets[x.target as usize].expect("planned");
                if x.compressed {
                    for (k, &w) in a[..2].iter().enumerate() {
                        for h in 0..2u32 {
                            let half = e.lshr_c(w, 16 * h);
                            let half = e.and_c(half, 0xFFFF);
                            let f = e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[half]);
                            let bits = e.to_bits(f);
                            store(e, id, 2 * k as u32 + h, bits, true);
                        }
                    }
                } else {
                    for c in 0..4u32 {
                        if x.enable >> c & 1 == 1 {
                            store(e, id, c, a[c as usize], true);
                        }
                    }
                }
            }
            8 => {
                if x.enable & 1 != 0 {
                    store(e, depth.expect("planned"), 0, a[0], true);
                }
                if x.enable & 2 != 0 {
                    store(e, stencil.expect("planned"), 0, a[1], false);
                }
                if x.enable & 4 != 0 {
                    store(e, mask.expect("planned"), 0, a[2], false);
                }
            }
            _ => {}
        }
        Ok(vec![])
    })?;
    if x.done {
        let killed = e.not(active);
        e.op(ops::DISCARD, None, e.t.void, &[e.t.i1], &[killed]);
    }
    Ok(())
}
