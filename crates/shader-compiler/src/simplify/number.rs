use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};

use crate::cfg::Analysis;
use crate::ir::{Function, FxHasher, IntOp, LogicOp, NO_BLOCK, Op, Value};

/// Global value numbering: a pure operation equal to one that dominates it becomes that one.
/// Phis are equal only within one block.
pub fn run(f: &mut Function, analysis: &Analysis) -> bool {
    const END: u32 = u32::MAX;
    let mut heads: HashMap<u64, u32, BuildHasherDefault<FxHasher>> = HashMap::with_capacity_and_hasher(f.nodes.len(), Default::default());
    let mut next: Vec<u32> = vec![END; f.nodes.len()];
    let mut forward: Vec<Value> = (0..f.nodes.len() as u32).map(Value).collect();
    let mut changed = false;
    let resolve = |forward: &[Value], v: Value| forward[v.0 as usize];

    let mut visit = |f: &mut Function, v: Value, forward: &mut Vec<Value>, block: u32| -> bool {
        for a in f.args_mut(v) {
            if a.0 != u32::MAX {
                *a = resolve(forward, *a);
            }
        }
        if !pure(f.op(v)) {
            return true;
        }
        let key = key(f, v);
        let mut candidate = heads.get(&key).copied().unwrap_or(END);
        while candidate != END {
            let c = Value(candidate);
            let home = f.node(c).block;
            let reaches = home == NO_BLOCK || home == block || (block != NO_BLOCK && analysis.dominators.dominates(home, block));
            if reaches && same(f, c, v) {
                forward[v.0 as usize] = c;
                return false;
            }
            candidate = next[candidate as usize];
        }
        next[v.0 as usize] = heads.insert(key, v.0).unwrap_or(END);
        true
    };

    let inputs = std::mem::take(&mut f.inputs);
    let mut kept: Vec<Value> = inputs.iter().copied().filter(|&v| visit(f, v, &mut forward, NO_BLOCK)).collect();
    changed |= kept.len() != inputs.len();
    kept.extend(std::mem::take(&mut f.inputs));
    f.set_inputs(kept);
    for &b in &analysis.rpo {
        let phis = std::mem::take(&mut f.blocks[b as usize].phis);
        let kept: Vec<Value> = phis.iter().copied().filter(|&v| visit(f, v, &mut forward, b)).collect();
        changed |= kept.len() != phis.len();
        f.blocks[b as usize].phis = kept;
        let body = std::mem::take(&mut f.blocks[b as usize].body);
        let kept: Vec<Value> = body.iter().copied().filter(|&v| visit(f, v, &mut forward, b)).collect();
        changed |= kept.len() != body.len();
        f.blocks[b as usize].body = kept;
    }
    let forward = forward;
    f.map_args(|a| forward.get(a.0 as usize).copied().unwrap_or(a));
    changed
}

/// Scalar loads (constant and constant-buffer memory) count as pure: programs do not write what they read
/// that way while they run.
fn pure(op: Op) -> bool {
    if let Op::Memory(m) = op {
        return matches!(m.space, crate::ir::Space::Constant | crate::ir::Space::ConstantBuffer) && m.action == crate::ir::Action::Load;
    }
    !matches!(op, Op::Image(_) | Op::Export(_) | Op::Barrier | Op::Message(_) | Op::SetRegister(_) | Op::GetRegister(_) | Op::Machine(_))
}

fn commutative(op: Op) -> bool {
    use IntOp::*;
    matches!(op, Op::Int(Add | Mul | And | Or | Xor | MinU | MinI | MaxU | MaxI | MulHiU | MulHiI | MulU24 | MulI24))
        || matches!(op, Op::Logic(LogicOp::And | LogicOp::Or | LogicOp::Xor))
}

fn ordered_args(f: &Function, v: Value) -> ([Value; 2], bool) {
    let a = f.args(v);
    if commutative(f.op(v)) && a.len() == 2 && a[1] < a[0] { ([a[1], a[0]], true) } else { ([Value(0); 2], false) }
}

fn key(f: &Function, v: Value) -> u64 {
    let mut h = FxHasher::default();
    let node = f.node(v);
    node.op.hash(&mut h);
    if node.op == Op::Phi {
        node.block.hash(&mut h);
    }
    match ordered_args(f, v) {
        (swapped, true) => swapped.hash(&mut h),
        _ => f.args(v).hash(&mut h),
    }
    h.finish()
}

fn same(f: &Function, a: Value, b: Value) -> bool {
    let (na, nb) = (f.node(a), f.node(b));
    if na.op != nb.op || na.ty != nb.ty || (na.op == Op::Phi && na.block != nb.block) {
        return false;
    }
    match (ordered_args(f, a), ordered_args(f, b)) {
        ((x, true), (y, true)) => x == y,
        ((x, true), _) => x[..] == *f.args(b),
        (_, (y, true)) => *f.args(a) == y[..],
        _ => f.args(a) == f.args(b),
    }
}
