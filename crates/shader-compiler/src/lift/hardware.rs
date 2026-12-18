use super::access::FETCHED;
use super::context::Lifter;
use super::registers::VECTOR_BASE;
use crate::decoder::spec::layout::enc_sopp;
use crate::decoder::{Inst, M0, Value as Reg};
use crate::ir::{HardwareField, Input, Op, Type};

/// Hardware registers (`s_setreg`, `s_getreg`), barriers, messages and the vertex-fetch call.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    let program = cx.program;
    let ops = program.operands(inst);
    match inst.name() {
        "s_swappc_b64" => fetch(cx, inst, ops),
        "s_barrier" => {
            cx.add(Op::Barrier, Type::Void, &[]);
            true
        }
        "s_sendmsg" => {
            let m0 = cx.get(M0 as u16);
            cx.add(Op::Message(inst.field(enc_sopp::SIMM16) as u16), Type::Void, &[m0]);
            true
        }
        "s_setreg_b32" | "s_setreg_imm32_b32" => {
            let (Some(Reg::Immediate(spec)), Some(source)) =
                (ops.iter().find(|o| o.output).map(|o| o.value), ops.iter().find(|o| !o.output))
            else {
                return false;
            };
            let Some(value) = cx.read(source, 0) else { return false };
            cx.add(Op::SetRegister(field(spec)), Type::Void, &[value]);
            true
        }
        "s_getreg_b32" => {
            let (Some(dst), Some(Reg::Immediate(spec))) = (ops.iter().find(|o| o.output), ops.iter().find(|o| !o.output).map(|o| o.value)) else {
                return false;
            };
            let value = cx.add(Op::GetRegister(field(spec)), Type::Bits, &[]);
            cx.write(dst, 0, value);
            true
        }
        _ => false,
    }
}

/// `hwreg(id, offset, size)` as `s_setreg`/`s_getreg` encode it in 16 bits.
fn field(spec: u32) -> HardwareField {
    HardwareField { register: (spec & 0x3f) as u8, offset: (spec >> 6 & 0x1f) as u8, size: ((spec >> 11 & 0x1f) + 1) as u8 }
}

/// A vertex shader's call to its fetch routine: the routine's results in v4-v67, the return address in the destination.
fn fetch(cx: &mut Lifter, inst: &Inst, ops: &[crate::decoder::Operand]) -> bool {
    let (Some(dst), Some(target)) = (ops.iter().find(|o| o.output && !o.implicit), ops.iter().find(|o| !o.output && !o.implicit)) else {
        return false;
    };
    let (Some(lo), Some(hi)) = (cx.read(target, 0), cx.read(target, 1)) else { return false };
    let mut args = vec![lo, hi];
    for v in 0..4 {
        args.push(cx.get(VECTOR_BASE + v));
    }
    let fetched = FETCHED.end - FETCHED.start;
    let node = cx.add(Op::VertexFetch, Type::Tuple(fetched as u8), &args);
    for (k, v) in FETCHED.enumerate() {
        let value = cx.add(Op::Extract(k as u8), Type::Bits, &[node]);
        let register = crate::decoder::Operand { value: Reg::Vector(v as u8), dwords: 1, ..*dst };
        cx.write_active(&register, 0, value);
    }
    let base = cx.f.add_input(Op::Input(Input::CodeBase), Type::Bits);
    let high = cx.f.add_input(Op::Input(Input::CodeBaseHigh), Type::Bits);
    let next = cx.constant(inst.pc + inst.bytes());
    let back = cx.int(crate::ir::IntOp::Add, &[base, next]);
    cx.put(Some(dst), &[back, high]);
    true
}
