mod bits;
mod compare;
mod form;
mod half;
mod lanes;
mod mix;
mod ops;
mod packed;

use super::context::Lifter;
use super::wide;
use crate::decoder::spec::Family;
use crate::decoder::{Inst, Operand, Value as Reg};
pub use half::place_half;
use form::Form;
use ops::Kind;

/// Vector ALU instructions in every encoding: VOP1/VOP2/VOPC (plain, SDWA, DPP, DPP8), VOP3, VOP3P.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    if !matches!(inst.family, Family::Vop1 | Family::Vop2 | Family::Vopc | Family::Vop3 | Family::Vop3p) {
        return false;
    }
    let program = cx.program;
    let operands = program.operands(inst);
    let name = inst.name();
    let dst = operands.iter().find(|o| o.output && !o.implicit && matches!(o.value, Reg::Vector(_)));
    let sources: Vec<&Operand> = operands.iter().filter(|o| !o.output && !o.implicit && o.dwords > 0).collect();

    if let Some(done) = packed::lift(cx, inst, dst, &sources) {
        return done;
    }
    if inst.family == Family::Vop3p {
        return mix::lift(cx, inst, dst, &sources);
    }
    let form = Form::of(inst, operands);
    if let Some(rest) = name.strip_prefix("v_cmp_").or_else(|| name.strip_prefix("v_cmpx_")) {
        return compare::lift(cx, rest, &form, operands, &sources);
    }
    if let Some(done) = lanes::lift(cx, name, &form, operands, &sources) {
        return done;
    }
    if let Some(done) = half::lift(cx, name, &form, dst, &sources) {
        return done;
    }
    if let Some(done) = bits::lift(cx, name, &form, operands, dst, &sources) {
        return done;
    }
    if let Some(done) = bits::double(cx, name, &form, dst, &sources) {
        return done;
    }
    if let Some(shift) = wide_shift(name) {
        return form.plain() && shift_pair(cx, shift, dst, &sources);
    }
    let (Some(kind), Some(dst)) = (Kind::of(name), dst) else { return false };
    if let (Some((op, reversed)), true, true) = (kind.saturating(), form.clamp(), form.op_sel() == 0 && form.omod() == 0) {
        let Some(args) = form.sources(cx, &sources, |_| false) else { return false };
        let (a, b) = if reversed { (args[1], args[0]) } else { (args[0], args[1]) };
        let r = ops::saturate(cx, op, a, b);
        form.write(cx, dst, r);
        return true;
    }
    if form.op_sel() != 0 && !matches!(kind, Kind::PackHalves) || (form.has_output_modifiers() && !kind.float_result()) {
        return false;
    }
    let Some(args) = form.sources(cx, &sources, |i| kind.float_source(i)) else { return false };
    let Some(mut r) = kind.compute(cx, &args, |cx| cx.read(dst, 0), form.op_sel()) else { return false };
    if kind.float_result() {
        r = form.float_result(cx, r);
    }
    form.write(cx, dst, r);
    true
}

fn wide_shift(name: &str) -> Option<wide::Shift> {
    Some(match name {
        "v_lshlrev_b64" => wide::Shift::Left,
        "v_lshrrev_b64" => wide::Shift::Right,
        "v_ashrrev_i64" => wide::Shift::RightArithmetic,
        _ => return None,
    })
}

/// `v_*rev_b64`: shift the pair in src1 by src0.
fn shift_pair(cx: &mut Lifter, shift: wide::Shift, dst: Option<&Operand>, sources: &[&Operand]) -> bool {
    let (Some(dst), [amount, value]) = (dst, sources) else { return false };
    let (Some(amount), Some(lo), Some(hi)) = (cx.read(amount, 0), cx.read(value, 0), cx.read(value, 1)) else { return false };
    let (lo, hi) = wide::shift(cx, shift, (lo, hi), amount);
    cx.write_active(dst, 0, lo);
    cx.write_active(dst, 1, hi);
    true
}
