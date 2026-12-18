use super::super::context::Lifter;
use super::super::registers::{SCC, VECTOR_BASE};
use super::super::wide::{self, Shift};
use super::form::Form;
use super::half::select_half;
use crate::decoder::{Operand, Value as Reg};
use crate::ir::{FloatOp, IntOp, Number, Op, Test, Type, Value};

/// Byte permutes, funnel shifts, swaps, relative register moves, byte packing, 16-bit multiply-add.
pub fn lift(cx: &mut Lifter, name: &str, form: &Form, operands: &[Operand], dst: Option<&Operand>, sources: &[&Operand]) -> Option<bool> {
    Some(match name {
        "v_perm_b32" | "v_alignbit_b32" | "v_alignbyte_b32" => {
            let (Some(dst), true, Some(a)) = (dst, form.plain(), cx.sources(sources)) else { return Some(false) };
            let (x, y, z) = (a[0][0], a[1][0], a[2][0]);
            let r = match name {
                "v_perm_b32" => cx.int(IntOp::BytePermute, &[x, y, z]),
                _ => {
                    let amount = if name == "v_alignbit_b32" {
                        z
                    } else {
                        let (three, eight) = (cx.constant(3), cx.constant(8));
                        let bytes = cx.int(IntOp::And, &[z, three]);
                        cx.int(IntOp::Mul, &[bytes, eight])
                    };
                    let thirty_one = cx.constant(31);
                    let amount = cx.int(IntOp::And, &[amount, thirty_one]);
                    wide::shift(cx, Shift::Right, (y, x), amount).0
                }
            };
            cx.write_active(dst, 0, r);
            true
        }
        "v_swap_b32" => {
            let outputs: Vec<&Operand> = operands.iter().filter(|o| o.output).collect();
            let (&[a, b], true) = (&outputs[..], form.plain()) else { return Some(false) };
            let (Some(old_a), Some(old_b)) = (cx.read(a, 0), cx.read(b, 0)) else { return Some(false) };
            cx.write_active(a, 0, old_b);
            cx.write_active(b, 0, old_a);
            true
        }
        "v_movrels_b32" => {
            let (Some(dst), Some(source), true) = (dst, sources.first(), form.plain()) else { return Some(false) };
            let Reg::Vector(base) = source.value else { return Some(false) };
            let index = cx.get(crate::decoder::M0 as u16);
            let mut r = cx.get(VECTOR_BASE + base as u16);
            for k in 1..(SCC - VECTOR_BASE - base as u16) {
                let (at, candidate) = (cx.constant(k as u32), cx.get(VECTOR_BASE + base as u16 + k));
                let hit = cx.compare(Test::Eq, Number::U32, &[index, at]);
                r = cx.select(hit, candidate, r);
            }
            cx.write_active(dst, 0, r);
            true
        }
        "v_movreld_b32" => {
            let (Some(dst), true, Some(a)) = (dst, form.plain(), cx.sources(sources)) else { return Some(false) };
            let Reg::Vector(base) = dst.value else { return Some(false) };
            let index = cx.get(crate::decoder::M0 as u16);
            for k in 0..(SCC - VECTOR_BASE - base as u16) {
                let var = VECTOR_BASE + base as u16 + k;
                let (at, old) = (cx.constant(k as u32), cx.get(var));
                let hit = cx.compare(Test::Eq, Number::U32, &[index, at]);
                let value = cx.select(hit, a[0][0], old);
                let target = Operand { value: Reg::Vector(base + k as u8), ..*dst };
                cx.write_active(&target, 0, value);
            }
            true
        }
        "v_cvt_pk_u8_f32" => {
            if form.op_sel() != 0 || form.has_output_modifiers() {
                return Some(false);
            }
            let (Some(dst), Some(a)) = (dst, form.sources(cx, sources, |i| i == 0)) else { return Some(false) };
            let byte = cx.float(FloatOp::ToU8, &[a[0]]);
            let (three, eight, ff) = (cx.constant(3), cx.constant(8), cx.constant(0xff));
            let index = cx.int(IntOp::And, &[a[1], three]);
            let shift = cx.int(IntOp::Mul, &[index, eight]);
            let mask = cx.int(IntOp::Shl, &[ff, shift]);
            let placed = cx.int(IntOp::Shl, &[byte, shift]);
            let r = cx.int(IntOp::Bfi, &[mask, placed, a[2]]);
            cx.write_active(dst, 0, r);
            true
        }
        "v_mad_u32_u16" | "v_mad_i32_i16" => {
            if form.has_output_modifiers() || form.op_sel() & 0b1000 != 0 {
                return Some(false);
            }
            let (Some(dst), Some(a)) = (dst, form.sources(cx, sources, |_| false)) else { return Some(false) };
            let signed = name == "v_mad_i32_i16";
            let op_sel = form.op_sel();
            let halves: Vec<Value> = (0..2)
                .map(|i| {
                    let h = select_half(cx, a[i], op_sel >> i & 1 == 1);
                    let (zero, sixteen) = (cx.constant(0), cx.constant(16));
                    cx.int(if signed { IntOp::BfeI } else { IntOp::BfeU }, &[h, zero, sixteen])
                })
                .collect();
            let product = cx.int(IntOp::Mul, &halves);
            let r = cx.int(IntOp::Add, &[product, a[2]]);
            cx.write_active(dst, 0, r);
            true
        }
        _ => return None,
    })
}

/// f64 instructions: dword pairs; abs and neg act on the high dword's sign bit.
pub fn double(cx: &mut Lifter, name: &str, form: &Form, dst: Option<&Operand>, sources: &[&Operand]) -> Option<bool> {
    let op = match name {
        "v_add_f64" => crate::ir::Float64Op::Add,
        "v_cvt_f32_f64" => crate::ir::Float64Op::ToF32,
        _ => return None,
    };
    let Some(dst) = dst else { return Some(false) };
    if form.op_sel() != 0 || (op == crate::ir::Float64Op::Add && form.has_output_modifiers()) {
        return Some(false);
    }
    let mut args = Vec::with_capacity(4);
    for (i, source) in sources.iter().enumerate() {
        let (Some(lo), Some(mut hi)) = (cx.read(source, 0), cx.read(source, 1)) else { return Some(false) };
        let (abs, neg) = form.modifiers(i);
        if abs {
            let mask = cx.constant(0x7fff_ffff);
            hi = cx.int(IntOp::And, &[hi, mask]);
        }
        if neg {
            let sign = cx.constant(0x8000_0000);
            hi = cx.int(IntOp::Xor, &[hi, sign]);
        }
        args.extend([lo, hi]);
    }
    if op == crate::ir::Float64Op::Add {
        let pair = cx.add(Op::Float64(op), Type::Tuple(2), &args);
        for k in 0..2 {
            let v = cx.add(Op::Extract(k as u8), Type::Bits, &[pair]);
            cx.write_active(dst, k, v);
        }
    } else {
        let f = cx.add(Op::Float64(op), Type::Bits, &args);
        let r = form.float_result(cx, f);
        cx.write_active(dst, 0, r);
    }
    Some(true)
}
