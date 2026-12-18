use super::super::context::Lifter;
use super::form::Form;
use crate::decoder::spec::DataFormat;
use crate::decoder::{Operand, Value as Reg};
use crate::ir::{IntOp, LogicOp, Op, Type, WaveOp};

/// Lane reads and writes, `mbcnt`, `permlanex16`, carries and `cndmask`.
pub fn lift(cx: &mut Lifter, name: &str, form: &Form, operands: &[Operand], sources: &[&Operand]) -> Option<bool> {
    let dst = operands.iter().find(|o| o.output && matches!(o.value, Reg::Vector(_)));
    Some(match name {
        "v_readfirstlane_b32" | "v_readlane_b32" | "v_writelane_b32" => form.plain() && lane(cx, name, operands, sources),
        "v_mbcnt_lo_u32_b32" | "v_mbcnt_hi_u32_b32" => {
            let op = if name.contains("_lo_") { WaveOp::CountBelowLow } else { WaveOp::CountBelowHigh };
            if !form.plain() {
                return Some(false);
            }
            let (Some(args), Some(dst)) = (form.sources(cx, sources, |_| false), dst) else { return Some(false) };
            let r = cx.add(Op::Wave(op), Type::Bits, &args);
            cx.write_active(dst, 0, r);
            true
        }
        "v_permlanex16_b32" | "v_permlane16_b32" => {
            let op_sel = form.op_sel();
            let (Some(dst), Some(args)) = (dst, cx.sources(sources)) else { return Some(false) };
            let Some(old) = cx.read(dst, 0) else { return Some(false) };
            let active = cx.exec();
            let op = WaveOp::Permute16 { cross: name == "v_permlanex16_b32", fetch_inactive: op_sel & 1 == 1, bound_ctrl: op_sel & 2 == 2 };
            let r = cx.add(Op::Wave(op), Type::Bits, &[old, args[0][0], args[1][0], args[2][0], active]);
            cx.write_active(dst, 0, r);
            true
        }
        "v_cndmask_b32" => select(cx, form, dst, sources),
        _ => match carry(name) {
            Some((subtract, reversed)) => {
                form.op_sel() == 0 && form.omod() == 0 && carry_op(cx, subtract, reversed, form.clamp(), operands, sources)
            }
            None => return None,
        },
    })
}

fn lane(cx: &mut Lifter, name: &str, operands: &[Operand], sources: &[&Operand]) -> bool {
    let Some(w) = cx.sources(sources) else { return false };
    let Some(dst) = operands.iter().find(|o| o.output) else { return false };
    let r = match name {
        "v_readfirstlane_b32" => {
            let active = cx.exec();
            cx.add(Op::Wave(WaveOp::ReadFirstLane), Type::Bits, &[w[0][0], active])
        }
        "v_readlane_b32" => cx.add(Op::Wave(WaveOp::ReadLane), Type::Bits, &[w[0][0], w[1][0]]),
        _ => {
            let Some(old) = cx.read(dst, 0) else { return false };
            cx.add(Op::Wave(WaveOp::WriteLane), Type::Bits, &[old, w[0][0], w[1][0]])
        }
    };
    cx.write(dst, 0, r);
    true
}

fn is_mask(op: &Operand) -> bool {
    !matches!(op.value, Reg::Vector(_)) && op.format == DataFormat::NumM64
}

fn select(cx: &mut Lifter, form: &Form, dst: Option<&Operand>, sources: &[&Operand]) -> bool {
    if form.op_sel() != 0 || form.has_output_modifiers() {
        return false;
    }
    let values: Vec<&Operand> = sources.iter().copied().filter(|o| !is_mask(o)).collect();
    let Some(mask) = sources.iter().copied().find(|o| is_mask(o)) else { return false };
    let (Some(args), Some(bit), Some(dst)) = (form.sources(cx, &values, |_| true), cx.lane_bit(mask), dst) else { return false };
    let r = cx.select(bit, args[1], args[0]);
    form.write(cx, dst, r);
    true
}

fn carry(name: &str) -> Option<(bool, bool)> {
    Some(match name {
        "v_add_co_u32" | "v_add_co_ci_u32" => (false, false),
        "v_sub_co_u32" | "v_sub_co_ci_u32" => (true, false),
        "v_subrev_co_u32" | "v_subrev_co_ci_u32" => (true, true),
        _ => return None,
    })
}

fn carry_op(cx: &mut Lifter, subtract: bool, reversed: bool, clamp: bool, operands: &[Operand], sources: &[&Operand]) -> bool {
    let values: Vec<&Operand> = sources.iter().copied().filter(|o| !is_mask(o)).collect();
    let [a, b] = values[..] else { return false };
    let (Some(mut a), Some(mut b)) = (cx.read(a, 0), cx.read(b, 0)) else { return false };
    if reversed {
        std::mem::swap(&mut a, &mut b);
    }
    let carry_in = match sources.iter().copied().find(|o| is_mask(o)) {
        Some(mask) => match cx.lane_bit(mask) {
            Some(bit) => bit,
            None => return false,
        },
        None => cx.boolean(false),
    };
    let (sum, out) = if subtract { (IntOp::SubBorrow, IntOp::BorrowOut) } else { (IntOp::AddCarry, IntOp::CarryOut) };
    let mut r = cx.int(sum, &[a, b, carry_in]);
    let flag = cx.add(Op::Int(out), Type::Bool, &[a, b, carry_in]);
    if clamp {
        let limit = cx.constant(if subtract { 0 } else { u32::MAX });
        r = cx.select(flag, limit, r);
    }
    let active = cx.exec();
    let flag = cx.logic(LogicOp::And, &[active, flag]);
    for op in operands.iter().filter(|o| o.output) {
        match op.value {
            Reg::Vector(_) => cx.write_active(op, 0, r),
            _ => cx.write_mask(op, flag),
        }
    }
    true
}
