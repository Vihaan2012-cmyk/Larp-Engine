use super::super::context::Lifter;
use crate::decoder::spec::layout::enc_vop3p as p;
use crate::decoder::{Inst, Operand};
use crate::ir::{FloatOp, IntOp, Value};

/// `v_fma_mix*`: each source is an f32, or an f16 from the half `op_sel` names (`op_sel_hi` says which);
/// `neg_hi` is abs here. The result is an f32, or an f16 rounded once into the low or high half.
pub fn lift(cx: &mut Lifter, inst: &Inst, dst: Option<&Operand>, sources: &[&Operand]) -> bool {
    let name = inst.name();
    if !matches!(name, "v_fma_mix_f32" | "v_fma_mixlo_f16" | "v_fma_mixhi_f16") || sources.len() != 3 {
        return false;
    }
    let Some(dst) = dst else { return false };
    let op_sel = inst.field(p::OP_SEL);
    let half_source = inst.field(p::OP_SEL_HI) | inst.field(p::OP_SEL_HI_2) << 2;
    let (neg, abs) = (inst.field(p::NEG), inst.field(p::NEG_HI));
    let clamp = inst.field(p::CLAMP) == 1;

    let mut args: Vec<Value> = Vec::with_capacity(3);
    for (i, op) in sources.iter().enumerate() {
        let Some(mut v) = cx.read(op, 0) else { return false };
        if half_source >> i & 1 == 1 {
            if op_sel >> i & 1 == 1 {
                let sixteen = cx.constant(16);
                v = cx.int(IntOp::ShrU, &[v, sixteen]);
            }
            v = cx.float(FloatOp::FromF16, &[v]);
        }
        if abs >> i & 1 == 1 {
            v = cx.float(FloatOp::Abs, &[v]);
        }
        if neg >> i & 1 == 1 {
            v = cx.float(FloatOp::Neg, &[v]);
        }
        args.push(v);
    }

    let r = if name == "v_fma_mix_f32" {
        let r = cx.float(FloatOp::Fma, &args);
        if clamp { cx.float(FloatOp::Clamp, &[r]) } else { r }
    } else {
        let Some(old) = cx.read(dst, 0) else { return false };
        let mut half = cx.float(FloatOp::FmaToF16, &args);
        if clamp {
            let wide = cx.float(FloatOp::FromF16, &[half]);
            let clamped = cx.float(FloatOp::Clamp, &[wide]);
            half = cx.float(FloatOp::ToF16, &[clamped]);
        }
        let (mask, placed) = if name == "v_fma_mixlo_f16" {
            (cx.constant(0xffff), half)
        } else {
            let sixteen = cx.constant(16);
            (cx.constant(0xffff_0000), cx.int(IntOp::Shl, &[half, sixteen]))
        };
        cx.int(IntOp::Bfi, &[mask, placed, old])
    };
    cx.write_active(dst, 0, r);
    true
}
