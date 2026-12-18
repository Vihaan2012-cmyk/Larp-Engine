use super::context::Lifter;
use super::wide;
use crate::decoder::spec::{Family, layout};
use crate::decoder::{Inst, NULL, Operand, Value as Reg};
use crate::ir::{Action, AtomicOp, Element, IntOp, Memory, Op, Space, Type, Value, WaveOp};

/// Loads, stores and atomics on scalar memory, buffers, global memory, scratch and LDS;
/// plus the LDS-encoded lane exchanges.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    let name = inst.name();
    let program = cx.program;
    let ops = program.operands(inst);
    match inst.family {
        Family::Smem => scalar(cx, inst, name, ops),
        Family::Mubuf | Family::Mtbuf => buffer(cx, inst, name, ops),
        Family::Global | Family::Scratch => flat(cx, inst, name, ops),
        Family::Ds => shared(cx, inst, name, ops),
        _ => false,
    }
}

fn find<'a>(ops: &'a [Operand], field: crate::decoder::spec::Field) -> Option<&'a Operand> {
    ops.iter().find(|o| o.field == Some(field))
}

fn words(cx: &mut Lifter, op: &Operand) -> Option<Vec<Value>> {
    (0..op.dwords as usize).map(|k| cx.read(op, k)).collect()
}

/// Issues the access and writes what it returns into `dst` (per lane where `per_lane`).
fn access(cx: &mut Lifter, memory: Memory, args: &[Value], dst: Option<&Operand>, returned: usize, per_lane: bool) {
    let ty = if returned == 0 { Type::Void } else { Type::Tuple(returned as u8) };
    let node = cx.add(Op::Memory(memory), ty, args);
    if let Some(dst) = dst {
        for k in 0..returned {
            let v = cx.add(Op::Extract(k as u8), Type::Bits, &[node]);
            if per_lane { cx.write_active(dst, k, v) } else { cx.write(dst, k, v) }
        }
    }
}

fn scalar(cx: &mut Lifter, inst: &Inst, name: &str, ops: &[Operand]) -> bool {
    use layout::enc_smem as s;
    let space = if name.starts_with("s_load_dword") {
        Space::Constant
    } else if name.starts_with("s_buffer_load_dword") {
        Space::ConstantBuffer
    } else {
        return false;
    };
    let (Some(dst), Some(base), Some(soffset)) = (find(ops, s::SDATA), find(ops, s::SBASE), find(ops, s::SOFFSET)) else { return false };
    let Some(mut args) = words(cx, base) else { return false };
    let immediate = cx.constant(sign_extend(inst.field(s::OFFSET), 21));
    let offset = match soffset.value {
        Reg::Scalar(NULL) => immediate,
        _ => {
            let Some(register) = cx.read(soffset, 0) else { return false };
            cx.int(IntOp::Add, &[register, immediate])
        }
    };
    args.push(offset);
    let memory = Memory { space, action: Action::Load, dwords: dst.dwords, element: Element::Dword };
    access(cx, memory, &args, Some(dst), dst.dwords as usize, false);
    true
}

fn buffer(cx: &mut Lifter, inst: &Inst, name: &str, ops: &[Operand]) -> bool {
    use layout::enc_mubuf as m;
    let typed = inst.family == Family::Mtbuf;
    let (idxen, offen, tfe, lds, glc, offset_field, format) = if typed {
        use layout::enc_mtbuf as t;
        (inst.field(t::IDXEN), inst.field(t::OFFEN), inst.field(t::TFE), 0, inst.field(t::GLC), inst.field(t::OFFSET), inst.field(t::FORMAT))
    } else {
        (inst.field(m::IDXEN), inst.field(m::OFFEN), inst.field(m::TFE), inst.field(m::LDS), inst.field(m::GLC), inst.field(m::OFFSET), 0)
    };
    if tfe != 0 || lds != 0 || name.contains("d16_hi") || name.contains("_lds") {
        return false;
    }
    let rest = name.strip_prefix("tbuffer_").or_else(|| name.strip_prefix("buffer_")).unwrap_or("");
    let Some((action, element)) = buffer_kind(rest, typed, format as u8) else { return false };

    let (Some(rsrc), Some(soffset)) = (find(ops, m::SRSRC), find(ops, m::SOFFSET)) else { return false };
    let Some(mut args) = words(cx, rsrc) else { return false };
    let address = find(ops, m::VADDR);
    let zero = cx.constant(0);
    let mut next = 0;
    let mut vaddr = |cx: &mut Lifter, used: u32| {
        if used == 0 {
            return Some(zero);
        }
        next += 1;
        cx.read(address?, next - 1)
    };
    let Some(index) = vaddr(cx, idxen) else { return false };
    let Some(voffset) = vaddr(cx, offen) else { return false };
    let immediate = cx.constant(offset_field);
    let offset = cx.int(IntOp::Add, &[voffset, immediate]);
    let Some(soffset) = cx.read(soffset, 0) else { return false };
    args.extend([index, offset, soffset]);

    let vdata = find(ops, m::VDATA);
    finish(cx, action, element, Space::Buffer, args, vdata, glc)
}

fn buffer_kind(rest: &str, typed: bool, format: u8) -> Option<(Action, Element)> {
    let (verb, what) = rest.split_once('_')?;
    let action = match verb {
        "load" => Action::Load,
        "store" => Action::Store,
        "atomic" => Action::Atomic { op: atomic(what)?, returns: false },
        _ => return None,
    };
    if let Action::Atomic { .. } = action {
        return Some((action, Element::Dword));
    }
    let element = if let Some(components) = what.strip_prefix("format_") {
        let half = components.starts_with("d16_");
        let components = components.trim_start_matches("d16_").len() as u8;
        if typed { Element::Typed { format, components, half } } else { Element::DescriptorFormat { components, half } }
    } else {
        small_or_dword(what)?
    };
    Some((action, element))
}

fn small_or_dword(what: &str) -> Option<Element> {
    Some(match what {
        "dword" | "dwordx2" | "dwordx3" | "dwordx4" | "b32" | "b64" | "b96" | "b128" => Element::Dword,
        "ubyte" | "u8" | "byte" | "b8" => Element::Small { bytes: 1, signed: false },
        "sbyte" | "i8" => Element::Small { bytes: 1, signed: true },
        "ushort" | "u16" | "short" | "b16" => Element::Small { bytes: 2, signed: false },
        "sshort" | "i16" => Element::Small { bytes: 2, signed: true },
        _ => return None,
    })
}

pub(super) fn atomic(what: &str) -> Option<AtomicOp> {
    use AtomicOp::*;
    let what = what.trim_end_matches("_x2");
    let typed = what.rsplit_once('_').filter(|(_, t)| matches!(*t, "u32" | "i32" | "b32" | "f32" | "u64" | "i64" | "b64" | "f64"));
    let (op, ty) = typed.unwrap_or((what, ""));
    let (float, signed) = (ty.starts_with('f'), ty.starts_with('i'));
    Some(match op {
        "swap" | "wrxchg" => Swap,
        "cmpswap" => CompareSwap,
        "add" if float => AddF,
        "add" => Add,
        "sub" => Sub,
        "smin" => MinI,
        "umin" => MinU,
        "smax" => MaxI,
        "umax" => MaxU,
        "fmin" => MinF,
        "fmax" => MaxF,
        "min" if float => MinF,
        "max" if float => MaxF,
        "min" if signed => MinI,
        "max" if signed => MaxI,
        "min" => MinU,
        "max" => MaxU,
        "and" => And,
        "or" => Or,
        "xor" => Xor,
        "inc" => Inc,
        "dec" => Dec,
        _ => return None,
    })
}

/// Appends the data (stores, atomics) and `active`, issues the access and writes back what it returns.
fn finish(cx: &mut Lifter, action: Action, element: Element, space: Space, mut args: Vec<Value>, vdata: Option<&Operand>, glc: u32) -> bool {
    let data_dwords = vdata.map_or(0, |d| d.dwords as usize);
    let (action, dwords, returned) = match action {
        Action::Load => (action, data_dwords, data_dwords),
        Action::Store => (action, data_dwords, 0),
        Action::Atomic { op, .. } => {
            let value_dwords = if op == AtomicOp::CompareSwap { data_dwords / 2 } else { data_dwords };
            let returns = glc == 1;
            (Action::Atomic { op, returns }, value_dwords, if returns { value_dwords } else { 0 })
        }
    };
    if action != Action::Load {
        let Some(data) = vdata.and_then(|d| words(cx, d)) else { return false };
        args.extend(data);
    }
    let active = cx.exec();
    args.push(active);
    let memory = Memory { space, action, dwords: dwords as u8, element };
    access(cx, memory, &args, vdata, returned, true);
    true
}

fn flat(cx: &mut Lifter, inst: &Inst, name: &str, ops: &[Operand]) -> bool {
    use layout::enc_flat_glbl as g;
    if inst.field(g::LDS) != 0 || name.contains("d16") {
        return false;
    }
    let scratch = inst.family == Family::Scratch;
    let rest = name.strip_prefix("global_").or_else(|| name.strip_prefix("scratch_")).unwrap_or("");
    let Some((verb, what)) = rest.split_once('_') else { return false };
    let action = match verb {
        "load" => Action::Load,
        "store" => Action::Store,
        "atomic" => match atomic(what) {
            Some(op) => Action::Atomic { op, returns: false },
            None => return false,
        },
        _ => return false,
    };
    let element = if matches!(action, Action::Atomic { .. }) { Element::Dword } else {
        match small_or_dword(what) {
            Some(e) => e,
            None => return false,
        }
    };

    let immediate = sign_extend(inst.field(g::OFFSET), 12);
    let address = find(ops, g::ADDR);
    let saddr = find(ops, g::SADDR);
    let args = if scratch {
        let base = match (saddr, address) {
            (Some(s), _) => cx.read(s, 0),
            (None, Some(a)) => cx.read(a, 0),
            _ => None,
        };
        let Some(base) = base else { return false };
        let immediate = cx.constant(immediate);
        vec![cx.int(IntOp::Add, &[base, immediate])]
    } else {
        let Some(address) = address else { return false };
        let (lo, hi) = match saddr {
            Some(s) => {
                let (Some(lo), Some(hi), Some(v)) = (cx.read(s, 0), cx.read(s, 1), cx.read(address, 0)) else { return false };
                let zero = cx.constant(0);
                wide::add(cx, (lo, hi), (v, zero))
            }
            None => {
                let (Some(lo), Some(hi)) = (cx.read(address, 0), cx.read(address, 1)) else { return false };
                (lo, hi)
            }
        };
        let (offset_lo, offset_hi) = (cx.constant(immediate), cx.constant(if (immediate as i32) < 0 { u32::MAX } else { 0 }));
        let (lo, hi) = wide::add(cx, (lo, hi), (offset_lo, offset_hi));
        vec![lo, hi]
    };
    let vdata = match action {
        Action::Load => find(ops, g::VDST),
        Action::Store => find(ops, g::DATA),
        Action::Atomic { .. } => find(ops, g::DATA),
    };
    let space = if scratch { Space::Scratch } else { Space::Global };
    if let Action::Atomic { op, .. } = action {
        return atomic_flat(cx, op, space, args, find(ops, g::DATA), find(ops, g::VDST), inst.field(g::GLC));
    }
    finish(cx, action, element, space, args, vdata, 0)
}

/// Flat atomics take their data from DATA and return into VDST.
fn atomic_flat(cx: &mut Lifter, op: AtomicOp, space: Space, mut args: Vec<Value>, data: Option<&Operand>, dst: Option<&Operand>, glc: u32) -> bool {
    let Some(data) = data.and_then(|d| words(cx, d)) else { return false };
    let dwords = if op == AtomicOp::CompareSwap { data.len() / 2 } else { data.len() };
    args.extend(data);
    let active = cx.exec();
    args.push(active);
    let returns = glc == 1;
    let memory = Memory { space, action: Action::Atomic { op, returns }, dwords: dwords as u8, element: Element::Dword };
    access(cx, memory, &args, dst, if returns { dwords } else { 0 }, true);
    true
}

fn shared(cx: &mut Lifter, inst: &Inst, name: &str, ops: &[Operand]) -> bool {
    use layout::enc_ds as d;
    if inst.field(d::GDS) != 0 {
        return false;
    }
    let dst = find(ops, d::VDST);
    let address = match find(ops, d::ADDR) {
        Some(a) => match cx.read(a, 0) {
            Some(v) => v,
            None => return false,
        },
        None => cx.constant(0),
    };
    let (offset0, offset1) = (inst.field(d::OFFSET0), inst.field(d::OFFSET1));
    let single_offset = offset1 << 8 | offset0;
    let data0 = find(ops, d::DATA0);
    let data1 = find(ops, d::DATA1);
    let rest = name.strip_prefix("ds_").unwrap_or("");

    if let Some(op) = lane_exchange(rest) {
        let active = cx.exec();
        let r = match op {
            WaveOp::Swizzle(_) => cx.add(Op::Wave(WaveOp::Swizzle(single_offset as u16)), Type::Bits, &[address, active]),
            _ => {
                let Some(value) = data0.and_then(|d| cx.read(d, 0)) else { return false };
                let offset = cx.constant(single_offset);
                let byte_address = cx.int(IntOp::Add, &[address, offset]);
                cx.add(Op::Wave(op), Type::Bits, &[byte_address, value, active])
            }
        };
        if let Some(dst) = dst {
            cx.write_active(dst, 0, r);
        }
        return true;
    }

    if let Some(done) = shared_special(cx, rest, address, single_offset, data0, data1, dst) {
        return done;
    }
    let (pair, verb, what) = match rest.split_once('_') {
        Some(("read2", w)) => (Some(1), "read", w),
        Some(("read2st64", w)) => (Some(64), "read", w),
        Some(("write2", w)) => (Some(1), "write", w),
        Some(("write2st64", w)) => (Some(64), "write", w),
        Some((v @ ("read" | "write"), w)) => (None, v, w),
        _ => return shared_atomic(cx, rest, address, single_offset, data0, dst),
    };
    let Some(element) = small_or_dword(what) else { return false };
    let element_dwords = match what {
        "b64" => 2,
        "b96" => 3,
        "b128" => 4,
        _ => 1,
    };
    let offsets: Vec<u32> = match pair {
        Some(stride) => vec![offset0 * stride * 4 * element_dwords, offset1 * stride * 4 * element_dwords],
        None => vec![single_offset],
    };
    let datas = [data0, data1];
    for (i, offset) in offsets.iter().enumerate() {
        let offset = cx.constant(*offset);
        let byte_address = cx.int(IntOp::Add, &[address, offset]);
        let memory_dwords = element_dwords as u8;
        if verb == "read" {
            let active = cx.exec();
            let memory = Memory { space: Space::Shared, action: Action::Load, dwords: memory_dwords, element };
            let node = cx.add(Op::Memory(memory), Type::Tuple(memory_dwords), &[byte_address, active]);
            if let Some(dst) = dst {
                for k in 0..memory_dwords as usize {
                    let v = cx.add(Op::Extract(k as u8), Type::Bits, &[node]);
                    cx.write_active(dst, i * memory_dwords as usize + k, v);
                }
            }
        } else {
            let Some(data) = datas[i].and_then(|d| words(cx, d)) else { return false };
            let active = cx.exec();
            let mut args = vec![byte_address];
            args.extend(data.iter().take(memory_dwords as usize));
            args.push(active);
            let memory = Memory { space: Space::Shared, action: Action::Store, dwords: memory_dwords, element };
            cx.add(Op::Memory(memory), Type::Void, &args);
        }
    }
    true
}

fn shared_atomic(cx: &mut Lifter, rest: &str, address: Value, offset: u32, data: Option<&Operand>, dst: Option<&Operand>) -> bool {
    let returns = rest.contains("_rtn_");
    let what = rest.replace("_rtn", "");
    let Some(op) = atomic(&what) else { return false };
    if op == AtomicOp::CompareSwap || what.starts_with("cmpst") {
        return false;
    }
    let Some(data) = data.and_then(|d| words(cx, d)) else { return false };
    let offset = cx.constant(offset);
    let byte_address = cx.int(IntOp::Add, &[address, offset]);
    let mut args = vec![byte_address];
    let dwords = data.len();
    args.extend(data);
    let active = cx.exec();
    args.push(active);
    let memory = Memory { space: Space::Shared, action: Action::Atomic { op, returns }, dwords: dwords as u8, element: Element::Dword };
    access(cx, memory, &args, if returns { dst } else { None }, if returns { dwords } else { 0 }, true);
    true
}

fn lane_exchange(rest: &str) -> Option<WaveOp> {
    Some(match rest {
        "swizzle_b32" => WaveOp::Swizzle(0),
        "bpermute_b32" => WaveOp::Gather,
        "permute_b32" => WaveOp::Scatter,
        _ => return None,
    })
}

fn sign_extend(value: u32, bits: u32) -> u32 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as u32
}

/// `ds_append`, the 16-bit half loads and stores, and compare-store.
fn shared_special(
    cx: &mut Lifter,
    rest: &str,
    address: Value,
    offset: u32,
    data0: Option<&Operand>,
    data1: Option<&Operand>,
    dst: Option<&Operand>,
) -> Option<bool> {
    let offset = cx.constant(offset);
    let byte_address = cx.int(IntOp::Add, &[address, offset]);
    let small = Element::Small { bytes: 2, signed: false };
    Some(match rest {
        "append" => {
            let m0 = cx.get(crate::decoder::M0 as u16);
            let at = cx.int(IntOp::Add, &[m0, offset]);
            let active = cx.exec();
            let memory = Memory { space: Space::Shared, action: Action::Atomic { op: AtomicOp::Append, returns: true }, dwords: 1, element: Element::Dword };
            access(cx, memory, &[at, active], dst, 1, true);
            true
        }
        "read_u16_d16" | "read_u16_d16_hi" => {
            let Some(dst) = dst else { return Some(false) };
            let active = cx.exec();
            let memory = Memory { space: Space::Shared, action: Action::Load, dwords: 1, element: small };
            let node = cx.add(Op::Memory(memory), Type::Tuple(1), &[byte_address, active]);
            let half = cx.add(Op::Extract(0), Type::Bits, &[node]);
            let Some(placed) = super::vector::place_half(cx, dst, half, rest.ends_with("_hi")) else { return Some(false) };
            cx.write_active(dst, 0, placed);
            true
        }
        "write_b16_d16_hi" => {
            let Some(data) = data0.and_then(|d| cx.read(d, 0)) else { return Some(false) };
            let sixteen = cx.constant(16);
            let high = cx.int(IntOp::ShrU, &[data, sixteen]);
            let active = cx.exec();
            let memory = Memory { space: Space::Shared, action: Action::Store, dwords: 1, element: small };
            cx.add(Op::Memory(memory), Type::Void, &[byte_address, high, active]);
            true
        }
        "cmpst_rtn_b32" | "cmpst_b32" => {
            let (Some(compare), Some(new)) = (data0.and_then(|d| cx.read(d, 0)), data1.and_then(|d| cx.read(d, 0))) else { return Some(false) };
            let active = cx.exec();
            let returns = rest.contains("rtn");
            let memory = Memory { space: Space::Shared, action: Action::Atomic { op: AtomicOp::CompareSwap, returns }, dwords: 1, element: Element::Dword };
            access(cx, memory, &[byte_address, new, compare, active], if returns { dst } else { None }, returns as usize, true);
            true
        }
        _ => return None,
    })
}
