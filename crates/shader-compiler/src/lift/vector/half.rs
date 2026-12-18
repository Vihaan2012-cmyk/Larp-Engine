use super::super::context::Lifter;
use super::form::Form;
use crate::decoder::Operand;
use crate::ir::{FloatOp, IntOp, Number, Test, Value};

/// 16-bit instructions: f16 arithmetic is done in f32 and rounded once to f16 (exact for these
/// operations: f32 holds every f16 product and sum before the one rounding that matters), integer
/// arithmetic in 32 bits and cut to 16. A 16-bit result goes into the low half of the destination,
/// or the high half when op_sel[3] is set, and keeps the other half, as GFX10 does.
pub fn lift(cx: &mut Lifter, name: &str, form: &Form, dst: Option<&Operand>, sources: &[&Operand]) -> Option<bool> {
    let shape = Shape::of(name)?;
    let Some(dst) = dst else { return Some(false) };
    if (form.omod() != 0 && !matches!(shape, Shape::FromF16)) || (form.clamp() && !shape.float_out()) {
        return Some(false);
    }
    let Some(bits) = form.source_bits(cx, sources) else { return Some(false) };
    let op_sel = form.op_sel();

    let mut floats = Vec::with_capacity(bits.len());
    let mut ints = Vec::with_capacity(bits.len());
    for (i, &v) in bits.iter().enumerate() {
        let (abs, neg) = form.modifiers(i);
        let wide_source = shape.wide_source(i);
        let half = if wide_source { v } else { select_half(cx, v, op_sel >> i & 1 == 1) };
        if shape.float_in() {
            let mut f = if wide_source { half } else { cx.float(FloatOp::FromF16, &[half]) };
            if abs {
                f = cx.float(FloatOp::Abs, &[f]);
            }
            if neg {
                f = cx.float(FloatOp::Neg, &[f]);
            }
            floats.push(f);
        } else if abs || neg {
            return Some(false);
        }
        ints.push(half);
    }

    let accumulator = |cx: &mut Lifter| -> Option<Value> {
        let old = cx.read(dst, 0)?;
        let half = select_half(cx, old, op_sel & 8 != 0);
        Some(cx.float(FloatOp::FromF16, &[half]))
    };
    let result = match shape {
        Shape::Float(op) => {
            let r = cx.float(op, &floats);
            Result::Float(r)
        }
        Shape::Sub { reversed } => {
            let (a, b) = if reversed { (floats[1], floats[0]) } else { (floats[0], floats[1]) };
            let negated = cx.float(FloatOp::Neg, &[b]);
            Result::Float(cx.float(FloatOp::Add, &[a, negated]))
        }
        Shape::Fma => Result::Half(cx.float(FloatOp::FmaToF16, &floats)),
        Shape::Fmac => {
            let Some(acc) = accumulator(cx) else { return Some(false) };
            Result::Half(cx.float(FloatOp::FmaToF16, &[floats[0], floats[1], acc]))
        }
        Shape::FromF16 => Result::Wide(floats[0]),
        Shape::ToF16 => Result::Float(floats[0]),
        Shape::ToU16 => {
            let u = cx.float(FloatOp::ToU32, &[floats[0]]);
            let max = cx.constant(0xffff);
            Result::Half(cx.int(IntOp::MinU, &[u, max]))
        }
        Shape::ToI16 => {
            let i = cx.float(FloatOp::ToI32, &[floats[0]]);
            let (max, min) = (cx.constant(0x7fff), cx.constant(0xffff_8000));
            let below = cx.int(IntOp::MinI, &[i, max]);
            Result::Half(cx.int(IntOp::MaxI, &[below, min]))
        }
        Shape::FromU16 | Shape::FromI16 => {
            let x = if matches!(shape, Shape::FromI16) { sign_extend16(cx, ints[0]) } else { low16(cx, ints[0]) };
            let f = cx.float(if matches!(shape, Shape::FromI16) { FloatOp::FromI32 } else { FloatOp::FromU32 }, &[x]);
            Result::Float(f)
        }
        Shape::Int(op) => {
            let args: Vec<Value> = ints.iter().map(|&v| low16(cx, v)).collect();
            Result::Half(cx.int(op, &args))
        }
        Shape::Shift(op) => {
            let fifteen = cx.constant(15);
            let amount = cx.int(IntOp::And, &[ints[0], fifteen]);
            let value = if op == IntOp::ShrS { sign_extend16(cx, ints[1]) } else { low16(cx, ints[1]) };
            Result::Half(cx.int(op, &[value, amount]))
        }
    };

    let half = match result {
        Result::Wide(f) => {
            let r = form.float_result(cx, f);
            form.write(cx, dst, r);
            return Some(true);
        }
        Result::Float(f) => {
            let f = if form.clamp() { cx.float(FloatOp::Clamp, &[f]) } else { f };
            cx.float(FloatOp::ToF16, &[f])
        }
        Result::Half(h) if form.clamp() => {
            let f = cx.float(FloatOp::FromF16, &[h]);
            let c = cx.float(FloatOp::Clamp, &[f]);
            cx.float(FloatOp::ToF16, &[c])
        }
        Result::Half(h) => h,
    };
    // An SDWA destination select places the result itself; otherwise it fills one half and keeps the other.
    let r = if form.sdwa() {
        low16(cx, half)
    } else {
        let Some(placed) = place_half(cx, dst, half, op_sel & 8 != 0) else { return Some(false) };
        placed
    };
    form.write(cx, dst, r);
    Some(true)
}

#[derive(Clone, Copy)]
enum Shape {
    Float(FloatOp),
    Sub { reversed: bool },
    Fma,
    Fmac,
    FromF16,
    ToF16,
    ToU16,
    ToI16,
    FromU16,
    FromI16,
    Int(IntOp),
    Shift(IntOp),
}

enum Result {
    /// An f32, written whole.
    Wide(Value),
    /// An f32 to round to f16.
    Float(Value),
    /// 16 bits ready to place.
    Half(Value),
}

impl Shape {
    fn of(name: &str) -> Option<Shape> {
        use FloatOp as F;
        use Shape::*;
        Some(match name {
            "v_add_f16" => Float(F::Add),
            "v_mul_f16" => Float(F::Mul),
            "v_sub_f16" => Sub { reversed: false },
            "v_subrev_f16" => Sub { reversed: true },
            "v_min_f16" => Float(F::Min),
            "v_max_f16" => Float(F::Max),
            "v_med3_f16" => Float(F::Med3),
            "v_fma_f16" => Fma,
            "v_fmac_f16" => Fmac,
            "v_rcp_f16" => Float(F::Rcp),
            "v_rsq_f16" => Float(F::Rsq),
            "v_sqrt_f16" => Float(F::Sqrt),
            "v_exp_f16" => Float(F::Exp2),
            "v_log_f16" => Float(F::Log2),
            "v_sin_f16" => Float(F::SinTurns),
            "v_cos_f16" => Float(F::CosTurns),
            "v_floor_f16" => Float(F::Floor),
            "v_ceil_f16" => Float(F::Ceil),
            "v_trunc_f16" => Float(F::Trunc),
            "v_rndne_f16" => Float(F::RoundEven),
            "v_fract_f16" => Float(F::Fract),
            "v_cvt_f32_f16" => FromF16,
            "v_cvt_f16_f32" => ToF16,
            "v_cvt_u16_f16" => ToU16,
            "v_cvt_i16_f16" => ToI16,
            "v_cvt_f16_u16" => FromU16,
            "v_cvt_f16_i16" => FromI16,
            "v_add_nc_u16" | "v_add_u16" => Int(IntOp::Add),
            "v_sub_nc_u16" | "v_sub_u16" => Int(IntOp::Sub),
            "v_mul_lo_u16" => Int(IntOp::Mul),
            "v_max_u16" => Int(IntOp::MaxU),
            "v_min_u16" => Int(IntOp::MinU),
            "v_lshlrev_b16" => Shift(IntOp::Shl),
            "v_lshrrev_b16" => Shift(IntOp::ShrU),
            "v_ashrrev_i16" => Shift(IntOp::ShrS),
            _ => return None,
        })
    }

    /// Whether source `i` is read as an f32 (whole dword) rather than a half.
    fn wide_source(self, i: usize) -> bool {
        matches!(self, Shape::ToF16) && i == 0
    }

    fn float_in(self) -> bool {
        match self {
            Shape::Int(_) | Shape::Shift(_) | Shape::FromU16 | Shape::FromI16 => false,
            _ => true,
        }
    }

    fn float_out(self) -> bool {
        !matches!(self, Shape::Int(_) | Shape::Shift(_) | Shape::ToU16 | Shape::ToI16)
    }
}

pub fn select_half(cx: &mut Lifter, v: Value, high: bool) -> Value {
    if high {
        let sixteen = cx.constant(16);
        cx.int(IntOp::ShrU, &[v, sixteen])
    } else {
        v
    }
}

fn low16(cx: &mut Lifter, v: Value) -> Value {
    let mask = cx.constant(0xffff);
    cx.int(IntOp::And, &[v, mask])
}

fn sign_extend16(cx: &mut Lifter, v: Value) -> Value {
    let (zero, sixteen) = (cx.constant(0), cx.constant(16));
    cx.int(IntOp::BfeI, &[v, zero, sixteen])
}

/// The half placed into the destination's low (or high) 16 bits, the other half kept.
pub fn place_half(cx: &mut Lifter, dst: &Operand, half: Value, high: bool) -> Option<Value> {
    let old = cx.read(dst, 0)?;
    let (mask, placed) = if high {
        let sixteen = cx.constant(16);
        (cx.constant(0xffff_0000), cx.int(IntOp::Shl, &[half, sixteen]))
    } else {
        (cx.constant(0xffff), half)
    };
    Some(cx.int(IntOp::Bfi, &[mask, placed, old]))
}

/// A 16-bit compare's sources: halves by op_sel, with f16 abs and neg applied to the sign bit (bit 15).
pub fn compare_sources(cx: &mut Lifter, form: &Form, sources: &[&Operand], test: Test, ty: Number) -> Option<Vec<Value>> {
    let bits = form.source_bits(cx, sources)?;
    let op_sel = form.op_sel();
    let mut halves = Vec::with_capacity(bits.len());
    for (i, &v) in bits.iter().enumerate() {
        let mut h = select_half(cx, v, op_sel >> i & 1 == 1);
        let (abs, neg) = form.modifiers(i);
        let modifies = abs || neg;
        if modifies && (ty != Number::F16 || (test == Test::Class && i == 1)) {
            return None;
        }
        if abs {
            let mask = cx.constant(0x7fff);
            h = cx.int(IntOp::And, &[h, mask]);
        }
        if neg {
            let sign = cx.constant(0x8000);
            h = cx.int(IntOp::Xor, &[h, sign]);
        }
        halves.push(h);
    }
    Some(halves)
}
