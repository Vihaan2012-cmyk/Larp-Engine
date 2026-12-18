use crate::ir::{Action, Function, ImageAction, Op, Terminator, Value};

/// Keeps what side effects and branches depend on; everything else goes.
pub fn run(f: &mut Function) -> bool {
    let mut live = vec![false; f.nodes.len()];
    let mut work: Vec<Value> = Vec::new();
    for block in &f.blocks {
        work.extend(block.body.iter().copied().filter(|&v| effect(f.op(v))));
        if let Terminator::Branch { condition, .. } = block.terminator {
            work.push(condition);
        }
    }
    while let Some(v) = work.pop() {
        if std::mem::replace(&mut live[v.0 as usize], true) {
            continue;
        }
        work.extend(f.args(v).iter().copied().filter(|a| a.0 != u32::MAX && !live[a.0 as usize]));
    }

    let before: usize = f.blocks.iter().map(|b| b.phis.len() + b.body.len()).sum::<usize>() + f.inputs.len();
    for block in &mut f.blocks {
        block.phis.retain(|v| live[v.0 as usize]);
        block.body.retain(|v| live[v.0 as usize]);
    }
    let inputs = f.inputs.iter().copied().filter(|&v| live[v.0 as usize] || matches!(f.op(v), Op::Const(_) | Op::Bool(_))).collect();
    f.set_inputs(inputs);
    let after: usize = f.blocks.iter().map(|b| b.phis.len() + b.body.len()).sum::<usize>() + f.inputs.len();
    after != before
}

fn effect(op: Op) -> bool {
    match op {
        Op::Memory(m) => m.action != Action::Load,
        Op::Image(i) => matches!(i.action, ImageAction::Store | ImageAction::Atomic { .. }),
        Op::Export(_) | Op::Barrier | Op::Message(_) | Op::SetRegister(_) | Op::Machine(_) => true,
        _ => false,
    }
}
