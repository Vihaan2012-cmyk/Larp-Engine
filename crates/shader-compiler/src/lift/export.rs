use super::context::Lifter;
use crate::decoder::spec::Family;
use crate::decoder::spec::layout::{enc_exp as e, enc_vintrp as i, enc_vop3 as v};
use crate::decoder::{Inst, M0};
use crate::decoder::spec::OperandKind;
use crate::decoder::Value as Reg;
use crate::ir::{Export, IntOp, Interp, InterpStep, Op, Type};

/// Exports to the fixed-function outputs, and attribute interpolation.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    match inst.family {
        Family::Exp => export(cx, inst),
        Family::Vintrp => interpolate(cx, inst),
        Family::Vop3 => interpolate_half(cx, inst),
        _ => false,
    }
}

fn export(cx: &mut Lifter, inst: &Inst) -> bool {
    let program = cx.program;
    let ops = program.operands(inst);
    let mut args = Vec::with_capacity(5);
    for field in [e::VSRC0, e::VSRC1, e::VSRC2, e::VSRC3] {
        let Some(v) = ops.iter().find(|o| o.field == Some(field)).and_then(|o| cx.read(o, 0)) else { return false };
        args.push(v);
    }
    args.push(cx.exec());
    let export = Export {
        target: inst.field(e::TGT) as u8,
        enable: inst.field(e::EN) as u8,
        compressed: inst.field(e::COMPR) == 1,
        done: inst.field(e::DONE) == 1,
        valid_mask: inst.field(e::VM) == 1,
    };
    cx.add(Op::Export(export), Type::Void, &args);
    true
}

fn interpolate(cx: &mut Lifter, inst: &Inst) -> bool {
    let program = cx.program;
    let ops = program.operands(inst);
    let Some(dst) = ops.iter().find(|o| o.output) else { return false };
    let barycentric = ops.iter().find(|o| !o.output && o.field == Some(i::VSRC));
    let step = match inst.name() {
        "v_interp_p1_f32" => InterpStep::P1,
        "v_interp_p2_f32" => InterpStep::P2,
        "v_interp_mov_f32" => InterpStep::Constant(inst.field(i::VSRC) as u8),
        _ => return false,
    };
    let m0 = cx.get(M0 as u16);
    let mut args = Vec::with_capacity(3);
    if step == InterpStep::P2 {
        let Some(partial) = cx.read(dst, 0) else { return false };
        args.push(partial);
    }
    if step != InterpStep::Constant(inst.field(i::VSRC) as u8) {
        let Some(coordinate) = barycentric.and_then(|b| cx.read(b, 0)) else { return false };
        args.push(coordinate);
    }
    args.push(m0);
    let interp = Interp { step, attribute: inst.field(i::ATTR) as u8, channel: inst.field(i::ATTRCHAN) as u8, half: false, high: false };
    let r = cx.add(Op::Interp(interp), Type::Bits, &args);
    cx.write_active(dst, 0, r);
    true
}

/// The VOP3 f16 forms: the attribute operand packs attribute (bits 0-5), channel (6-7) and which f16 half
/// of the channel (8). `p1ll` returns f32; `p2` writes an f16 into the low half (the high half when
/// op_sel[3] is set), keeping the other half.
fn interpolate_half(cx: &mut Lifter, inst: &Inst) -> bool {
    let name = inst.name();
    if !matches!(name, "v_interp_p1ll_f16" | "v_interp_p2_f16") {
        return false;
    }
    if inst.field(v::ABS) | inst.field(v::NEG) | inst.field(v::OMOD) | inst.field(v::CLAMP) != 0 || inst.field(v::OP_SEL) & 0b0111 != 0 {
        return false;
    }
    let program = cx.program;
    let ops = program.operands(inst);
    let Some(dst) = ops.iter().find(|o| o.output) else { return false };
    let Some(Reg::Immediate(encoded)) = ops.iter().find(|o| o.kind == OperandKind::Attr).map(|o| o.value) else { return false };
    let vgprs: Vec<_> = ops.iter().filter(|o| !o.output && o.kind == OperandKind::SrcVgpr).collect();
    let interp = |step| Interp { step, attribute: (encoded & 0x3f) as u8, channel: (encoded >> 6 & 3) as u8, half: true, high: encoded >> 8 & 1 == 1 };
    let m0 = cx.get(M0 as u16);
    if name == "v_interp_p1ll_f16" {
        let Some(coordinate) = vgprs.first().and_then(|o| cx.read(o, 0)) else { return false };
        let r = cx.add(Op::Interp(interp(InterpStep::P1)), Type::Bits, &[coordinate, m0]);
        cx.write_active(dst, 0, r);
        return true;
    }
    let [coordinate, partial] = vgprs[..] else { return false };
    let (Some(coordinate), Some(partial), Some(old)) = (cx.read(coordinate, 0), cx.read(partial, 0), cx.read(dst, 0)) else { return false };
    let half = cx.add(Op::Interp(interp(InterpStep::P2)), Type::Bits, &[partial, coordinate, m0]);
    let high = inst.field(v::OP_SEL) & 0b1000 != 0;
    let (mask, placed) = if high {
        let sixteen = cx.constant(16);
        (cx.constant(0xffff_0000), cx.int(IntOp::Shl, &[half, sixteen]))
    } else {
        (cx.constant(0xffff), half)
    };
    let r = cx.int(IntOp::Bfi, &[mask, placed, old]);
    cx.write_active(dst, 0, r);
    true
}
