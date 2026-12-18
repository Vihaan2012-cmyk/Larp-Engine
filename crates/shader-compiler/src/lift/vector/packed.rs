use super::super::context::Lifter;
use super::half::select_half;
use super::ops::pack;
use crate::decoder::spec::Family;
use crate::decoder::spec::layout::enc_vop3p as p;
use crate::decoder::{Inst, Operand};
use crate::ir::{FloatOp, IntOp, Value};

/// `v_pk_*`: two 16-bit lanes. Source i's low lane comes from the half op_sel[i] names, its high lane from
/// the half op_sel_hi[i] names; neg negates the low lane's source, neg_hi the high lane's.
pub fn lift(cx: &mut Lifter, inst: &Inst, dst: Option<&Operand>, sources: &[&Operand]) -> Option<bool> {
    let op = Packed::of(inst.name())?;
    let Some(dst) = dst else { return Some(false) };
    let vop3p = inst.family == Family::Vop3p;
    let (op_sel, op_sel_hi, neg, neg_hi, clamp) = if vop3p {
        (
            inst.field(p::OP_SEL),
            inst.field(p::OP_SEL_HI) | inst.field(p::OP_SEL_HI_2) << 2,
            inst.field(p::NEG),
            inst.field(p::NEG_HI),
            inst.field(p::CLAMP) == 1,
        )
    } else {
        (0, 0b111, 0, 0, false)
    };
    if clamp && !op.float() {
        return Some(false);
    }
    let mut words: Vec<Value> = Vec::with_capacity(4);
    for source in sources {
        let Some(v) = cx.read(source, 0) else { return Some(false) };
        words.push(v);
    }
    if op == Packed::Fmac {
        let Some(old) = cx.read(dst, 0) else { return Some(false) };
        words.push(old);
    }

    let mut lanes = [Value(0); 2];
    for (lane, slot) in lanes.iter_mut().enumerate() {
        let (select, negate) = if lane == 0 { (op_sel, neg) } else { (op_sel_hi, neg_hi) };
        let halves: Vec<Value> = words
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                let source_lane = if op == Packed::Fmac && i == 2 { lane == 1 } else { select >> i & 1 == 1 };
                select_half(cx, w, source_lane)
            })
            .collect();
        *slot = if op.float() {
            let floats: Vec<Value> = halves
                .iter()
                .enumerate()
                .map(|(i, &h)| {
                    let f = cx.float(FloatOp::FromF16, &[h]);
                    if negate >> i & 1 == 1 { cx.float(FloatOp::Neg, &[f]) } else { f }
                })
                .collect();
            op.float_lane(cx, &floats, clamp)
        } else {
            if negate != 0 {
                return Some(false);
            }
            op.int_lane(cx, &halves)
        };
    }
    let r = pack(cx, lanes[0], lanes[1]);
    cx.write_active(dst, 0, r);
    Some(true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Packed {
    Float(FloatOp),
    Fma,
    Fmac,
    Int(IntOp),
    Shift(IntOp),
}

impl Packed {
    fn of(name: &str) -> Option<Packed> {
        use Packed::*;
        Some(match name {
            "v_pk_add_f16" => Float(FloatOp::Add),
            "v_pk_mul_f16" => Float(FloatOp::Mul),
            "v_pk_min_f16" => Float(FloatOp::Min),
            "v_pk_max_f16" => Float(FloatOp::Max),
            "v_pk_fma_f16" => Fma,
            "v_pk_fmac_f16" => Fmac,
            "v_pk_add_u16" | "v_pk_add_i16" => Int(IntOp::Add),
            "v_pk_sub_u16" | "v_pk_sub_i16" => Int(IntOp::Sub),
            "v_pk_mul_lo_u16" => Int(IntOp::Mul),
            "v_pk_min_u16" => Int(IntOp::MinU),
            "v_pk_max_u16" => Int(IntOp::MaxU),
            "v_pk_lshlrev_b16" => Shift(IntOp::Shl),
            "v_pk_lshrrev_b16" => Shift(IntOp::ShrU),
            "v_pk_ashrrev_i16" => Shift(IntOp::ShrS),
            _ => return None,
        })
    }

    fn float(self) -> bool {
        matches!(self, Packed::Float(_) | Packed::Fma | Packed::Fmac)
    }

    /// One lane's f16 result from its sources as f32.
    fn float_lane(self, cx: &mut Lifter, f: &[Value], clamp: bool) -> Value {
        let half = match self {
            Packed::Fma | Packed::Fmac => cx.float(FloatOp::FmaToF16, &f[..3]),
            Packed::Float(op) => {
                let r = cx.float(op, f);
                let r = if clamp { cx.float(FloatOp::Clamp, &[r]) } else { r };
                return cx.float(FloatOp::ToF16, &[r]);
            }
            _ => unreachable!("integer lanes go through int_lane"),
        };
        if !clamp {
            return half;
        }
        let wide = cx.float(FloatOp::FromF16, &[half]);
        let clamped = cx.float(FloatOp::Clamp, &[wide]);
        cx.float(FloatOp::ToF16, &[clamped])
    }

    fn int_lane(self, cx: &mut Lifter, h: &[Value]) -> Value {
        let mask = cx.constant(0xffff);
        match self {
            Packed::Int(op) => {
                let a = cx.int(IntOp::And, &[h[0], mask]);
                let b = cx.int(IntOp::And, &[h[1], mask]);
                cx.int(op, &[a, b])
            }
            Packed::Shift(op) => {
                let fifteen = cx.constant(15);
                let amount = cx.int(IntOp::And, &[h[0], fifteen]);
                let value = if op == IntOp::ShrS {
                    let (zero, sixteen) = (cx.constant(0), cx.constant(16));
                    cx.int(IntOp::BfeI, &[h[1], zero, sixteen])
                } else {
                    cx.int(IntOp::And, &[h[1], mask])
                };
                cx.int(op, &[value, amount])
            }
            _ => unreachable!("float lanes go through float_lane"),
        }
    }
}
