//! `exec` guards to per-lane branches. A uniform branch "skip unless some lane has `e`" around code
//! predicated on `e` becomes `if (e)` per lane, when no lane without `e` could tell the difference:
//! inside, `e` is true and the predication folds away.

use std::collections::HashMap;

use crate::cfg::{Analysis, Cfg};
use crate::ir::{Function, ImageAction, ImageFlags, LogicOp, NO_BLOCK, Op, Terminator, Value, WaveOp};

pub fn run(f: &mut Function, analysis: &Analysis) -> bool {
    let cfg = &analysis.cfg;
    let mut changed = false;
    let mut in_region = vec![false; cfg.len()];
    for &b in &analysis.rpo {
        let Terminator::Branch { condition, taken, fall } = f.blocks[b as usize].terminator else { continue };
        let Some((e, enter, skip)) = guard(f, condition, taken, fall) else { continue };
        let (last, join) = forwarded(f, cfg, b, skip);
        if analysis.post_dominators.idom(b) != Some(join) || cfg.predecessors(enter) != [b] {
            continue;
        }
        let Some(region) = region(cfg, enter, join) else { continue };
        region.iter().for_each(|&r| in_region[r as usize] = true);
        let lowerable = region.iter().all(|&r| safe_block(f, r, e)) && join_agrees(f, cfg, join, last, e, &in_region);
        if lowerable {
            lower(f, &region, b, e, enter, skip);
            changed = true;
        }
        region.iter().for_each(|&r| in_region[r as usize] = false);
    }
    changed
}

/// Where the skip edge really goes: past empty blocks that only jump on, (the last of them or the
/// branch itself, the block they reach).
fn forwarded(f: &Function, cfg: &Cfg, branch: u32, skip: u32) -> (u32, u32) {
    let (mut last, mut at) = (branch, skip);
    for _ in 0..8 {
        let block = &f.blocks[at as usize];
        match block.terminator {
            Terminator::Jump(to) if block.phis.is_empty() && block.body.is_empty() && cfg.predecessors(at) == [last] => {
                last = at;
                at = to;
            }
            _ => break,
        }
    }
    (last, at)
}

/// (predicate, block entered when some lane has it, block skipped to otherwise).
pub(super) fn guard(f: &Function, condition: Value, taken: u32, fall: u32) -> Option<(Value, u32, u32)> {
    match f.op(condition) {
        Op::Wave(WaveOp::Any) => Some((f.args(condition)[0], taken, fall)),
        Op::Logic(LogicOp::Not) => {
            let inner = f.args(condition)[0];
            (f.op(inner) == Op::Wave(WaveOp::Any)).then(|| (f.args(inner)[0], fall, taken))
        }
        _ => None,
    }
}

/// The blocks from `enter` up to `join`, if every path from them reaches `join` and only `enter` is entered from outside.
fn region(cfg: &Cfg, enter: u32, join: u32) -> Option<Vec<u32>> {
    let mut blocks = vec![enter];
    let mut seen = std::collections::HashSet::from([enter]);
    let mut i = 0;
    while i < blocks.len() {
        let b = blocks[i];
        i += 1;
        if cfg.successors(b).is_empty() {
            return None;
        }
        for &s in cfg.successors(b) {
            if s != join && seen.insert(s) {
                blocks.push(s);
            }
        }
    }
    let inside = |p: &u32| seen.contains(p);
    blocks.iter().filter(|&&b| b != enter).all(|&b| cfg.predecessors(b).iter().all(inside)).then_some(blocks)
}

/// Whether `c` is false wherever `e` is: c is `e`, an `and` with a factor that is, or a phi all of whose
/// operands are (a phi feeding itself counts for itself).
fn implies(f: &Function, c: Value, e: Value) -> bool {
    implied(f, c, e, &mut Vec::new())
}

fn implied(f: &Function, c: Value, e: Value, open: &mut Vec<Value>) -> bool {
    if c == e || open.contains(&c) {
        return true;
    }
    if c.0 == u32::MAX || open.len() > 8 {
        return false;
    }
    match f.op(c) {
        Op::Bool(false) => true,
        Op::Logic(LogicOp::And) => f.args(c).iter().any(|&a| implied(f, a, e, open)),
        Op::Phi => {
            open.push(c);
            let all = f.args(c).iter().all(|&a| implied(f, a, e, open));
            open.pop();
            all
        }
        _ => false,
    }
}

/// Nothing in the block that lanes without `e` could observe if they no longer ran it.
pub(super) fn safe_block(f: &Function, b: u32, e: Value) -> bool {
    let block = &f.blocks[b as usize];
    block.body.iter().all(|&v| {
        let args = f.args(v);
        let active = || args.last().is_some_and(|&a| implies(f, a, e));
        match f.op(v) {
            Op::Barrier | Op::Message(_) | Op::SetRegister(_) | Op::Machine(_) => false,
            Op::Memory(m) => m.action == crate::ir::Action::Load || active(),
            Op::Image(i) => {
                let derivatives = matches!(i.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod)
                    && !i.flags.has(ImageFlags::LOD | ImageFlags::LOD_ZERO | ImageFlags::DERIVATIVES);
                let writes = matches!(i.action, ImageAction::Store | ImageAction::Atomic { .. });
                !derivatives && (!writes || active())
            }
            Op::Export(_) => active(),
            // A wave64 program's halves trade for these on PC (`emit::exchange`): both must reach them.
            Op::Wave(op) => match op {
                WaveOp::LaneBit | WaveOp::LaneIndex => true,
                WaveOp::Ballot | WaveOp::Any | WaveOp::Count | WaveOp::FirstTrue if f.wave32 => implies(f, args[0], e),
                WaveOp::ReadFirstLane if f.wave32 => implies(f, args[1], e),
                _ => false,
            },
            _ => true,
        }
    })
}

/// The join's phis: for lanes without `e`, what each operand from the region holds must be exactly what
/// the skip edge brings.
fn join_agrees(f: &mut Function, cfg: &Cfg, join: u32, branch: u32, e: Value, in_region: &[bool]) -> bool {
    let predecessors = cfg.predecessors(join).to_vec();
    let Some(skip_slot) = predecessors.iter().position(|&p| p == branch) else { return false };
    let mut memo = Memo::default();
    for phi in f.blocks[join as usize].phis.clone() {
        memo.steps = 0;
        let args = f.args(phi).to_vec();
        let skipped = args[skip_slot];
        for (slot, &p) in predecessors.iter().enumerate() {
            if !in_region[p as usize] {
                continue;
            }
            if when_false(f, args[slot], e, in_region, &mut memo, 0) != Some(skipped) {
                return false;
            }
        }
    }
    true
}

/// The value `v` has on lanes where `e` is false, as a value defined outside the region (or a constant).
/// A phi on a cycle is taken to be what its other operands agree on, and checked to come round as that.
pub(super) fn when_false(f: &mut Function, v: Value, e: Value, in_region: &[bool], memo: &mut Memo, depth: u32) -> Option<Value> {
    eval_false(f, v, e, in_region, memo, depth).filter(|&x| x != OPEN)
}

/// What `when_false` has worked out, in the order it was, so what rested on an assumption can go.
#[derive(Default)]
pub(super) struct Memo {
    map: HashMap<Value, Option<Value>>,
    log: Vec<Value>,
    steps: u32,
}

impl Memo {
    pub(super) fn known(values: impl IntoIterator<Item = Value>) -> Self {
        let mut m = Memo::default();
        values.into_iter().for_each(|v| m.set(v, Some(v)));
        m
    }

    fn set(&mut self, v: Value, to: Option<Value>) {
        if self.map.insert(v, to).is_none() {
            self.log.push(v);
        }
    }

    fn forget(&mut self, keep: usize) {
        for v in self.log.drain(keep..) {
            self.map.remove(&v);
        }
    }
}

/// How many values one `Memo` may work out: assumptions that fail make the work grow quickly.
const STEPS: u32 = 4096;

/// Stands for a phi whose value is still being worked out further up.
const OPEN: Value = Value(u32::MAX - 1);

fn eval_false(f: &mut Function, v: Value, e: Value, in_region: &[bool], memo: &mut Memo, depth: u32) -> Option<Value> {
    if v == e {
        return Some(f.boolean(false));
    }
    let home = f.node(v).block;
    if home == NO_BLOCK || !in_region[home as usize] {
        return Some(v);
    }
    if let Some(&known) = memo.map.get(&v) {
        return known;
    }
    memo.steps += 1;
    if depth > 32 || memo.steps > STEPS {
        return None;
    }
    let args = f.args(v).to_vec();
    if f.op(v) == Op::Phi {
        return phi_false(f, v, &args, e, in_region, memo, depth);
    }
    memo.set(v, Some(OPEN));
    let mut eval = |f: &mut Function, a: Value| eval_false(f, a, e, in_region, memo, depth + 1);
    let truth = |f: &Function, a: Option<Value>| a.and_then(|a| if a != OPEN && let Op::Bool(b) = f.op(a) { Some(b) } else { None });
    let result = match f.op(v) {
        Op::Select => {
            let c = eval(f, args[0]);
            match truth(f, c) {
                Some(true) => eval(f, args[1]),
                Some(false) => eval(f, args[2]),
                None => None,
            }
        }
        Op::Logic(LogicOp::And) => {
            let (a, b) = (eval(f, args[0]), eval(f, args[1]));
            match (truth(f, a), truth(f, b)) {
                (Some(false), _) | (_, Some(false)) => Some(f.boolean(false)),
                (Some(true), Some(true)) => Some(f.boolean(true)),
                (Some(true), None) => b,
                (None, Some(true)) => a,
                _ => None,
            }
        }
        Op::Logic(LogicOp::Or) => {
            let (a, b) = (eval(f, args[0]), eval(f, args[1]));
            match (truth(f, a), truth(f, b)) {
                (Some(true), _) | (_, Some(true)) => Some(f.boolean(true)),
                (Some(false), Some(false)) => Some(f.boolean(false)),
                (Some(false), None) => b,
                (None, Some(false)) => a,
                _ => None,
            }
        }
        Op::Logic(LogicOp::Not) => {
            let a = eval(f, args[0]);
            truth(f, a).map(|t| f.boolean(!t))
        }
        _ => None,
    };
    memo.set(v, result);
    result
}

/// A phi: first with itself open, to find what its operands agree on; then assuming it is that, to check
/// every operand comes out as that. What was worked out under an assumption that failed is forgotten.
fn phi_false(f: &mut Function, v: Value, args: &[Value], e: Value, in_region: &[bool], memo: &mut Memo, depth: u32) -> Option<Value> {
    let before = memo.log.len();
    let forget = |memo: &mut Memo| memo.forget(before);
    memo.set(v, Some(OPEN));
    let mut candidate = None;
    for &a in args {
        match eval_false(f, a, e, in_region, memo, depth + 1) {
            Some(x) if x != OPEN => {
                candidate = Some(x);
                break;
            }
            _ => {}
        }
    }
    forget(memo);
    let Some(candidate) = candidate else {
        memo.set(v, None);
        return None;
    };
    memo.set(v, Some(candidate));
    let agree = args.iter().all(|&a| matches!(eval_false(f, a, e, in_region, memo, depth + 1), Some(x) if x == candidate || x == OPEN));
    if !agree {
        forget(memo);
        memo.set(v, None);
        return None;
    }
    Some(candidate)
}

/// The branch tests `e` per lane; inside the region `e` is true.
fn lower(f: &mut Function, region: &[u32], branch: u32, e: Value, enter: u32, skip: u32) {
    f.blocks[branch as usize].terminator = Terminator::Branch { condition: e, taken: enter, fall: skip };
    let yes = f.boolean(true);
    for &b in region {
        let nodes: Vec<Value> = f.blocks[b as usize].phis.iter().chain(&f.blocks[b as usize].body).copied().collect();
        for v in nodes {
            for a in f.args_mut(v) {
                if *a == e {
                    *a = yes;
                }
            }
        }
        if let Terminator::Branch { condition, taken, fall } = f.blocks[b as usize].terminator
            && condition == e
        {
            f.blocks[b as usize].terminator = Terminator::Branch { condition: yes, taken, fall };
        }
    }
}
