//! Divergent loops to per-lane loops. A loop that goes round while some lane still has `next` (tested
//! where the loop exits), its header's boolean phi `r` being what `next` was, and everything inside
//! predicated on `r` (on `next` after the test), becomes a loop each lane leaves on its own: the exit
//! tests `next` per lane and inside the loop `r` is true. Lanes that would only idle in the console's
//! later rounds must not be able to tell: what they would still run has no effect, and every value read
//! after the loop is one the predication froze when the lane went idle.

use std::collections::{HashMap, HashSet};

use super::guards::{Memo, guard, safe_block, when_false};
use crate::cfg::{Analysis, Cfg};
use crate::ir::{Function, LogicOp, Op, Terminator, Type, Value};

pub fn run(f: &mut Function, analysis: &Analysis) -> bool {
    let (cfg, dom) = (&analysis.cfg, &analysis.dominators);
    let mut changed = false;
    let mut users: Option<HashMap<Value, Vec<u32>>> = None;
    for test in 0..f.blocks.len() as u32 {
        let Terminator::Branch { condition, taken, fall } = f.blocks[test as usize].terminator else { continue };
        let Some((next, stay, leave)) = guard(f, condition, taken, fall) else { continue };
        let Some(l) = analysis.loops.innermost.get(test as usize).copied().filter(|&l| (l as usize) < analysis.loops.loops.len()) else { continue };
        if !member(analysis, stay, l) || member(analysis, leave, l) {
            continue;
        }
        let header = analysis.loops.loops[l as usize].header;
        let latches: Vec<u32> = cfg.predecessors(header).iter().copied().filter(|&p| dom.dominates(header, p)).collect();
        let entries: Vec<u32> = cfg.predecessors(header).iter().copied().filter(|p| !latches.contains(p)).collect();
        if entries.len() != 1 || latches.is_empty() {
            continue;
        }
        if merge_equal_phis(f, header) {
            changed = true;
            users = None;
        }
        let slots: Vec<usize> = cfg.predecessors(header).iter().enumerate().filter(|(_, p)| latches.contains(p)).map(|(i, _)| i).collect();
        let entry = cfg.predecessors(header).iter().position(|p| *p == entries[0]).unwrap();
        let Some(&r) = f.blocks[header as usize].phis.iter().find(|&&p| f.ty(p) == Type::Bool && slots.iter().all(|&i| carries(f, f.args(p)[i], p, next))) else { continue };
        if !true_at(f, analysis, f.args(r)[entry], entries[0]) {
            continue;
        }
        let blocks = body(cfg, header, &latches);
        let mut inside = vec![false; cfg.len()];
        blocks.iter().for_each(|&b| inside[b as usize] = true);
        let single_exit = blocks.iter().all(|&b| cfg.successors(b).iter().all(|&s| inside[s as usize] || (b == test && s == leave)));
        if !single_exit {
            continue;
        }
        let after = after_test(cfg, stay, header, &inside);
        let mut late = vec![false; cfg.len()];
        after.iter().for_each(|&b| late[b as usize] = true);
        let safe = blocks.iter().all(|&b| if late[b as usize] { safe_block(f, b, next) } else { safe_block(f, b, r) });
        if !safe {
            continue;
        }
        let users = users.get_or_insert_with(|| uses(f));
        let live: Vec<Value> = blocks
            .iter()
            .flat_map(|&b| f.blocks[b as usize].phis.iter().chain(&f.blocks[b as usize].body).copied())
            .filter(|v| users.get(v).is_some_and(|at| at.iter().any(|&u| !inside[u as usize])))
            .collect();
        if !frozen(f, header, &slots, r, next, &inside, &late, &live) {
            continue;
        }
        f.blocks[test as usize].terminator = Terminator::Branch { condition: next, taken: stay, fall: leave };
        let yes = f.boolean(true);
        let only_through_test = cfg.predecessors(stay) == [test] && after.iter().all(|&b| b == stay || cfg.predecessors(b).iter().all(|&p| late[p as usize]));
        for &b in &blocks {
            let known: &[Value] = if late[b as usize] && only_through_test { &[r, next] } else { &[r] };
            let nodes: Vec<Value> = f.blocks[b as usize].phis.iter().chain(&f.blocks[b as usize].body).copied().filter(|&v| v != r).collect();
            for v in nodes {
                f.args_mut(v).iter_mut().filter(|a| known.contains(a)).for_each(|a| *a = yes);
            }
        }
        changed = true;
    }
    changed
}

/// Whether block `b` lies in loop `l` (or a loop inside it).
fn member(analysis: &Analysis, b: u32, l: u32) -> bool {
    let loops = &analysis.loops.loops;
    let mut at = analysis.loops.innermost[b as usize];
    for _ in 0..64 {
        if at == l {
            return true;
        }
        if at as usize >= loops.len() {
            return false;
        }
        at = loops[at as usize].parent;
    }
    false
}

/// The blocks that use each value (as an operand or a branch condition).
fn uses(f: &Function) -> HashMap<Value, Vec<u32>> {
    let mut at: HashMap<Value, Vec<u32>> = HashMap::new();
    for (b, block) in f.blocks.iter().enumerate() {
        for &v in block.phis.iter().chain(&block.body) {
            for &a in f.args(v) {
                at.entry(a).or_default().push(b as u32);
            }
        }
        if let Terminator::Branch { condition, .. } = block.terminator {
            at.entry(condition).or_default().push(b as u32);
        }
    }
    at
}

/// The loop's blocks: the header and every block that reaches a latch without passing it.
fn body(cfg: &Cfg, header: u32, latches: &[u32]) -> Vec<u32> {
    let mut blocks = vec![header];
    let mut seen = HashSet::from([header]);
    let mut work = latches.to_vec();
    while let Some(b) = work.pop() {
        if seen.insert(b) {
            blocks.push(b);
            work.extend(cfg.predecessors(b).iter().copied());
        }
    }
    blocks
}

/// Blocks run after the exit test on the way back to the header.
fn after_test(cfg: &Cfg, stay: u32, header: u32, inside: &[bool]) -> Vec<u32> {
    if stay == header {
        return Vec::new();
    }
    let mut seen = HashSet::from([stay]);
    let mut work = vec![stay];
    let mut out = Vec::new();
    while let Some(b) = work.pop() {
        out.push(b);
        for &s in cfg.successors(b) {
            if s != header && inside[s as usize] && seen.insert(s) {
                work.push(s);
            }
        }
    }
    out
}

/// Whether `back`, the value `r` comes round with, is true for lanes that stay and false for lanes that
/// leave: `and` factors drawn from `r` and `next`, `next` among them.
fn carries(f: &Function, back: Value, r: Value, next: Value) -> bool {
    let fb = factors(f, back, r, r);
    let fnext = factors(f, next, r, r);
    fb.iter().all(|x| *x == r || *x == next || fnext.contains(x)) && (fb.contains(&next) || fnext.iter().all(|x| fb.contains(x)))
}

/// Whether every lane that reaches the end of `from` has `c`: it is true, or `from` lies where a per-lane
/// branch on `c` went its true way.
fn true_at(f: &Function, analysis: &Analysis, c: Value, from: u32) -> bool {
    if f.op(c) == Op::Bool(true) {
        return true;
    }
    let (cfg, dom) = (&analysis.cfg, &analysis.dominators);
    let mut at = from;
    while let Some(up) = dom.idom(at) {
        if let Terminator::Branch { condition, taken, fall } = f.blocks[up as usize].terminator
            && condition == c
            && taken != fall
            && cfg.predecessors(taken) == [up]
            && dom.dominates(taken, from)
        {
            return true;
        }
        if up == at {
            break;
        }
        at = up;
    }
    false
}

/// Values made inside and read outside are, once `r` is false, a header phi that comes round with exactly
/// them on the round the lane leaves (`next` false after the test) and with itself on later rounds (`r`
/// false): so it holds the lane's last value.
fn frozen(f: &mut Function, header: u32, slots: &[usize], r: Value, next: Value, inside: &[bool], late: &[bool], live: &[Value]) -> bool {
    let phis = f.blocks[header as usize].phis.clone();
    let seeded = |f: &Function| Memo::known(f.blocks[header as usize].phis.iter().copied());
    let no = f.boolean(false);
    live.iter().all(|&v| {
        if v == next {
            let mut memo = seeded(f);
            return when_false(f, v, r, inside, &mut memo, 0) == Some(no);
        }
        let mut memo = seeded(f);
        let Some(h) = when_false(f, v, r, inside, &mut memo, 0) else { return false };
        if !phis.contains(&h) {
            return false;
        }
        h != r
            && slots.iter().all(|&i| {
                let back = f.args(h)[i];
                let mut memo = seeded(f);
                let idle = when_false(f, back, r, inside, &mut memo, 0) == Some(h);
                let mut memo = Memo::default();
                idle && when_false(f, back, next, late, &mut memo, 0) == Some(v)
            })
    })
}

/// Boolean header phis that are provably the same (their incoming values agree once one stands for the
/// other, as sets of `and` factors) merge into one.
fn merge_equal_phis(f: &mut Function, header: u32) -> bool {
    let phis: Vec<Value> = f.blocks[header as usize].phis.iter().copied().filter(|&p| f.ty(p) == Type::Bool).collect();
    if phis.len() < 2 || phis.len() > 16 {
        return false;
    }
    for (i, &p) in phis.iter().enumerate() {
        for &q in &phis[i + 1..] {
            let same = f.args(p).iter().zip(f.args(q)).all(|(&a, &b)| factors(f, a, p, q) == factors(f, b, p, q));
            if same {
                f.map_args(|a| if a == p { q } else { a });
                return true;
            }
        }
    }
    false
}

fn factors(f: &Function, v: Value, p: Value, q: Value) -> Vec<Value> {
    let mut out = Vec::new();
    let mut work = vec![v];
    while let Some(x) = work.pop() {
        if out.len() > 32 {
            return vec![v];
        }
        if x.0 != u32::MAX && f.op(x) == Op::Logic(LogicOp::And) {
            work.extend(f.args(x).iter().copied());
        } else {
            out.push(if x == p { q } else { x });
        }
    }
    out.sort_unstable_by_key(|x| x.0);
    out.dedup();
    out
}
