//! Which values are the same in every active lane of a wave: those can index descriptors as is.

use crate::cfg::Analysis;
use super::{Function, Input, LogicOp, Op, Space, Terminator, Value, WaveOp};

pub fn uniform(f: &Function, analysis: &Analysis) -> Vec<bool> {
    uniform_except(f, analysis, &std::collections::HashSet::new())
}

/// As `uniform`, with the whole-wave operations in `local` answered per half instead (a wave64 program's on
/// PC): their results may differ between the halves, and so may whatever follows from them.
pub fn uniform_except(f: &Function, analysis: &Analysis, local: &std::collections::HashSet<Value>) -> Vec<bool> {
    let mut uniform = vec![true; f.nodes.len()];
    let mut joins = vec![false; f.blocks.len()];
    let still = self::still(f);
    loop {
        let mut changed = false;
        for (i, node) in f.nodes.iter().enumerate() {
            if !uniform[i] {
                continue;
            }
            let v = Value(i as u32);
            let keep = match node.op {
                _ if local.contains(&v) => first_meshlet_lane(f, v) || agreed(f, v, &uniform, still),
                Op::Phi => !joins[node.block as usize] && args_uniform(f, v, &uniform),
                Op::Wave(WaveOp::Any | WaveOp::Ballot | WaveOp::Count | WaveOp::FirstTrue | WaveOp::ReadFirstLane) => true,
                Op::Wave(WaveOp::ReadLane) => uniform[f.args(v)[1].0 as usize],
                op => (source(op) || still && reads(op)) && args_uniform(f, v, &uniform),
            };
            if !keep {
                uniform[i] = false;
                changed = true;
            }
        }
        let new_joins = divergent_joins(f, analysis, &uniform);
        changed |= new_joins != joins;
        joins = new_joins;
        if !changed {
            return uniform;
        }
    }
}

fn args_uniform(f: &Function, v: Value, uniform: &[bool]) -> bool {
    f.args(v).iter().all(|a| a.0 == u32::MAX || uniform[a.0 as usize])
}

/// Whether an operation gives every lane the same result when its arguments do.
fn source(op: Op) -> bool {
    match op {
        Op::Input(Input::Vector(_) | Input::Helper) => false,
        Op::Wave(_) => false,
        Op::Memory(m) => matches!(m.space, Space::Constant | Space::ConstantBuffer) && matches!(m.action, crate::ir::Action::Load),
        Op::Image(_) | Op::Interp(_) | Op::VertexFetch | Op::Machine(_) | Op::GetRegister(_) => false,
        _ => true,
    }
}

/// The first lane's dispatch-wide index with every lane on (a mesh program's meshlet): known to each half.
pub fn first_meshlet_lane(f: &Function, v: Value) -> bool {
    f.op(v) == Op::Wave(WaveOp::ReadFirstLane) && f.op(f.args(v)[0]) == Op::Input(Input::Vector(5)) && f.op(f.args(v)[1]) == Op::Bool(true)
}

/// Whether a read of the first lane, a named lane or any lane reads a value its wave's active lanes agree on.
pub fn agreed(f: &Function, v: Value, same: &[bool], still: bool) -> bool {
    let a = f.args(v);
    match f.op(v) {
        Op::Wave(WaveOp::ReadFirstLane) => holds(f, a[0], a[1], same, still, &mut Default::default(), DEPTH),
        Op::Wave(WaveOp::ReadLane | WaveOp::Any) => same[a[0].0 as usize],
        _ => false,
    }
}

const DEPTH: u32 = 16;

/// Whether `x` is the same in every lane where `active` holds.
fn holds(f: &Function, x: Value, active: Value, same: &[bool], still: bool, seen: &mut std::collections::HashMap<Value, bool>, depth: u32) -> bool {
    if same[x.0 as usize] {
        return true;
    }
    if depth == 0 {
        return false;
    }
    if let Some(&known) = seen.get(&x) {
        return known;
    }
    let answer = match f.op(x) {
        Op::Select => chosen(f, x, active).is_some_and(|y| holds(f, y, active, same, still, seen, depth - 1)),
        Op::Phi => false,
        op if source(op) || still && reads(op) => f.args(x).iter().all(|&y| y.0 == u32::MAX || holds(f, y, active, same, still, seen, depth - 1)),
        _ => false,
    };
    seen.insert(x, answer);
    answer
}

/// The side of select `x` that every lane where `active` holds takes.
pub fn chosen(f: &Function, x: Value, active: Value) -> Option<Value> {
    let a = f.args(x);
    let negates = |p: Value, q: Value| f.op(p) == Op::Logic(LogicOp::Not) && f.args(p)[0] == q;
    if a[0] == active {
        Some(a[1])
    } else if negates(a[0], active) || negates(active, a[0]) {
        Some(a[2])
    } else {
        None
    }
}

/// Whether the program never writes memory: then equal reads see equal values.
pub fn still(f: &Function) -> bool {
    !writes(f)
}

/// A buffer or global read: every lane reading one address sees one value while nothing writes memory.
fn reads(op: Op) -> bool {
    matches!(op, Op::Memory(m) if matches!(m.space, Space::Buffer | Space::Global) && m.action == crate::ir::Action::Load)
}

/// Whether the program writes memory any of its lanes could read.
fn writes(f: &Function) -> bool {
    f.blocks.iter().flat_map(|b| b.body.iter()).any(|&v| match f.op(v) {
        Op::Memory(m) => m.action != crate::ir::Action::Load,
        Op::Image(i) => matches!(i.action, crate::ir::ImageAction::Store | crate::ir::ImageAction::Atomic { .. }),
        _ => false,
    })
}

/// Blocks where lanes that split at a per-lane branch meet again: their phis differ per lane.
fn divergent_joins(f: &Function, analysis: &Analysis, uniform: &[bool]) -> Vec<bool> {
    let n = f.blocks.len();
    let mut joins = vec![false; n];
    let exit = n as u32;
    for (b, block) in f.blocks.iter().enumerate() {
        let Terminator::Branch { condition, .. } = block.terminator else { continue };
        if uniform[condition.0 as usize] {
            continue;
        }
        let stop = analysis.post_dominators.idom(b as u32).unwrap_or(exit);
        if stop != exit {
            joins[stop as usize] = true;
        }
        let mut seen = vec![false; n];
        let mut work: Vec<u32> = analysis.cfg.successors(b as u32).to_vec();
        while let Some(x) = work.pop() {
            if x == stop || std::mem::replace(&mut seen[x as usize], true) {
                continue;
            }
            if stop == exit || analysis.cfg.predecessors(x).len() > 1 {
                joins[x as usize] = true;
            }
            work.extend_from_slice(analysis.cfg.successors(x));
        }
    }
    joins
}
