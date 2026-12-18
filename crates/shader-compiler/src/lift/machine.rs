use super::context::Lifter;
use crate::decoder::{Inst, Operand, Value as Reg};
use super::registers::SCC;
use crate::ir::{Op, Type};

/// An instruction without finer semantics yet: its exact register dataflow, the instruction itself kept.
/// Arguments: every input dword, then the old value of every output dword, then `exec` if it works per lane.
pub fn lift(cx: &mut Lifter, index: u32, inst: &Inst) {
    let program = cx.program;
    let operands = program.operands(inst);
    let per_lane = Lifter::per_lane(inst);

    let mut args = Vec::new();
    for op in operands.iter().filter(|o| !o.output).chain(operands.iter().filter(|o| o.output)) {
        for k in 0..op.dwords as usize {
            if let Some(v) = cx.read(op, k) {
                args.push(v);
            }
        }
    }
    if per_lane {
        args.push(cx.exec());
    }

    let outputs: Vec<(&Operand, usize)> =
        operands.iter().filter(|o| o.output).flat_map(|o| (0..o.dwords as usize).map(move |k| (o, k))).filter(|(o, _)| writable(o)).collect();
    let ty = if outputs.is_empty() { Type::Void } else { Type::Tuple(outputs.len() as u8) };
    let node = cx.add(Op::Machine(index), ty, &args);

    for (i, (op, k)) in outputs.into_iter().enumerate() {
        if op.value == Reg::Hardware(253) {
            let scc = cx.add(Op::Extract(i as u8), Type::Bool, &[node]);
            cx.set(SCC, scc);
            continue;
        }
        let value = cx.add(Op::Extract(i as u8), Type::Bits, &[node]);
        if per_lane {
            cx.write_active(op, k, value);
        } else {
            cx.write(op, k, value);
        }
    }
}

fn writable(op: &Operand) -> bool {
    matches!(op.value, Reg::Scalar(n) if n != crate::decoder::NULL) || matches!(op.value, Reg::Vector(_) | Reg::Hardware(253))
}
