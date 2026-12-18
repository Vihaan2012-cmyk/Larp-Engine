//! Mask words carried around loops: a cycle of phis over ballot words and mask logic becomes a cycle of
//! per-lane boolean phis, balloted where a word is still needed. Wave64 masks are pairs of phis (low and
//! high dword) that go together. `phis::mask` handles phis whose operands are already ballots; this also
//! handles phis that feed each other. Only wave-uniform words are masks: a per-lane select of all-ones and
//! zero, or a phi where lanes that split meet, is a per-lane value, not a mask.

use std::collections::HashMap;

use super::masks::word;
use crate::cfg::Analysis;
use crate::ir::{Function, IntOp, LogicOp, NO_BLOCK, Op, Type, Value, WaveOp, uniform};

pub fn run(f: &mut Function, analysis: &Analysis) -> bool {
    if !f.wave32 {
        return pairs(f, analysis);
    }
    let phis: Vec<Value> = f.blocks.iter().flat_map(|b| b.phis.iter().copied()).filter(|&p| f.ty(p) == Type::Bits).collect();
    if phis.is_empty() {
        return false;
    }
    let uniform = uniform(f, analysis);
    let phis: Vec<Value> = phis.into_iter().filter(|p| uniform[p.0 as usize]).collect();
    let mut candidate: HashMap<Value, bool> = phis.iter().map(|&p| (p, true)).collect();
    loop {
        let mut changed = false;
        for &p in &phis {
            if !candidate[&p] {
                continue;
            }
            let ok = f.args(p).to_vec().into_iter().all(|a| a.0 != u32::MAX && mask_expr(f, a, &candidate, &uniform, 16));
            if !ok {
                candidate.insert(p, false);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let chosen: Vec<Value> = phis.into_iter().filter(|p| candidate[p]).collect();
    if chosen.is_empty() {
        return false;
    }
    let mut bools: HashMap<Value, Value> = HashMap::new();
    for &p in &chosen {
        let block = f.node(p).block;
        let slots = f.args(p).len();
        let b = f.add_phi(block, Type::Bool, slots);
        bools.insert(p, b);
    }
    let mut memo: HashMap<Value, Value> = HashMap::new();
    let mut replace: HashMap<Value, Value> = HashMap::new();
    for &p in &chosen {
        let args = f.args(p).to_vec();
        for (slot, a) in args.into_iter().enumerate() {
            let bit = lanes(f, a, &bools, &mut memo);
            f.set_arg(bools[&p], slot, bit);
        }
        let block = f.node(p).block;
        let ballot = f.create(block, Op::Wave(WaveOp::Ballot), Type::Tuple(2), &[bools[&p]]);
        let extract = f.create(block, Op::Extract(0), Type::Bits, &[ballot]);
        f.blocks[block as usize].body.splice(0..0, [ballot, extract]);
        replace.insert(p, extract);
    }
    f.map_args(|a| replace.get(&a).copied().unwrap_or(a));
    true
}

fn mask_expr(f: &mut Function, v: Value, candidate: &HashMap<Value, bool>, uniform: &[bool], depth: u32) -> bool {
    if word(f, v).is_some() || candidate.get(&v).copied().unwrap_or(false) {
        return true;
    }
    if depth == 0 || !uniform[v.0 as usize] {
        return false;
    }
    match f.op(v) {
        Op::Const(c) => c == 0 || c == u32::MAX,
        Op::Int(IntOp::And | IntOp::Or | IntOp::Xor) => (0..2).all(|i| {
            let a = f.args(v)[i];
            mask_expr(f, a, candidate, uniform, depth - 1)
        }),
        Op::Int(IntOp::Not) => {
            let a = f.args(v)[0];
            mask_expr(f, a, candidate, uniform, depth - 1)
        }
        Op::Select => (1..3).all(|i| {
            let a = f.args(v)[i];
            mask_expr(f, a, candidate, uniform, depth - 1)
        }),
        _ => false,
    }
}

/// Places a node right after `at` (at the start of the body for a phi or an input).
fn after(f: &mut Function, at: Value, op: Op, ty: Type, args: &[Value]) -> Value {
    let block = f.node(at).block;
    let v = f.create(block, op, ty, args);
    if block == NO_BLOCK {
        f.inputs.push(v);
        return v;
    }
    let body = &mut f.blocks[block as usize].body;
    let pos = body.iter().position(|&x| x == at).map_or(0, |p| p + 1);
    body.insert(pos, v);
    v
}

fn lanes(f: &mut Function, v: Value, bools: &HashMap<Value, Value>, memo: &mut HashMap<Value, Value>) -> Value {
    if let Some(&b) = bools.get(&v) {
        return b;
    }
    if let Some(&b) = memo.get(&v) {
        return b;
    }
    if let Some((_, bit)) = word(f, v) {
        return bit;
    }
    let r = match f.op(v) {
        Op::Const(c) => f.boolean(c != 0),
        Op::Int(op @ (IntOp::And | IntOp::Or | IntOp::Xor)) => {
            let (x, y) = (f.args(v)[0], f.args(v)[1]);
            let (p, q) = (lanes(f, x, bools, memo), lanes(f, y, bools, memo));
            let logic = match op {
                IntOp::And => LogicOp::And,
                IntOp::Or => LogicOp::Or,
                _ => LogicOp::Xor,
            };
            after(f, v, Op::Logic(logic), Type::Bool, &[p, q])
        }
        Op::Int(IntOp::Not) => {
            let x = f.args(v)[0];
            let p = lanes(f, x, bools, memo);
            after(f, v, Op::Logic(LogicOp::Not), Type::Bool, &[p])
        }
        _ => {
            let (c, x, y) = (f.args(v)[0], f.args(v)[1], f.args(v)[2]);
            let (p, q) = (lanes(f, x, bools, memo), lanes(f, y, bools, memo));
            after(f, v, Op::Select, Type::Bool, &[c, p, q])
        }
    };
    memo.insert(v, r);
    r
}

/// Wave64: (low, high) phi pairs a lane-bit test or a zero test reads together.
fn pairs(f: &mut Function, analysis: &Analysis) -> bool {
    let is_phi = |f: &Function, v: Value| f.op(v) == Op::Phi && f.ty(v) == Type::Bits;
    let mut candidates: Vec<(Value, Value)> = Vec::new();
    for b in 0..f.blocks.len() {
        for &v in &f.blocks[b].body {
            let (lo, hi) = match f.op(v) {
                Op::Wave(WaveOp::LaneBit) => (f.args(v)[0], f.args(v)[1]),
                Op::Int(IntOp::Or) => (f.args(v)[0], f.args(v)[1]),
                _ => continue,
            };
            if is_phi(f, lo) && is_phi(f, hi) && lo != hi && f.node(lo).block == f.node(hi).block && !candidates.contains(&(lo, hi)) {
                candidates.push((lo, hi));
            }
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let uniform = uniform(f, analysis);
    candidates.retain(|&(p, q)| uniform[p.0 as usize] && uniform[q.0 as usize]);
    let mut i = 0;
    while i < candidates.len() {
        let (p, q) = candidates[i];
        i += 1;
        let mut found = Vec::new();
        for (x, y) in f.args(p).to_vec().into_iter().zip(f.args(q).to_vec()) {
            if x.0 != u32::MAX && y.0 != u32::MAX {
                pair_expr(f, x, y, None, &uniform, &mut found, 16);
            }
        }
        for pq in found {
            if !candidates.contains(&pq) {
                candidates.push(pq);
            }
        }
    }
    loop {
        let before = candidates.len();
        let current = candidates.clone();
        candidates.retain(|&(p, q)| {
            let (a, b) = (f.args(p).to_vec(), f.args(q).to_vec());
            a.iter().zip(&b).all(|(&x, &y)| x.0 != u32::MAX && y.0 != u32::MAX && pair_expr(f, x, y, Some(&current), &uniform, &mut Vec::new(), 16))
        });
        if candidates.len() == before {
            break;
        }
    }
    let mut used: HashMap<Value, usize> = HashMap::new();
    for &(p, q) in &candidates {
        *used.entry(p).or_default() += 1;
        *used.entry(q).or_default() += 1;
    }
    let chosen: Vec<(Value, Value)> = candidates.into_iter().filter(|(p, q)| used[p] == 1 && used[q] == 1).collect();
    if chosen.is_empty() {
        return false;
    }
    let mut bools: HashMap<(Value, Value), Value> = HashMap::new();
    for &(p, q) in &chosen {
        let block = f.node(p).block;
        let slots = f.args(p).len();
        bools.insert((p, q), f.add_phi(block, Type::Bool, slots));
    }
    let mut memo: HashMap<(Value, Value), Value> = HashMap::new();
    let mut replace: HashMap<Value, Value> = HashMap::new();
    for &(p, q) in &chosen {
        let (a, b) = (f.args(p).to_vec(), f.args(q).to_vec());
        for (slot, (&x, &y)) in a.iter().zip(&b).enumerate() {
            let bit = lanes_pair(f, x, y, &bools, &mut memo);
            f.set_arg(bools[&(p, q)], slot, bit);
        }
        let block = f.node(p).block;
        let ballot = f.create(block, Op::Wave(WaveOp::Ballot), Type::Tuple(2), &[bools[&(p, q)]]);
        let low = f.create(block, Op::Extract(0), Type::Bits, &[ballot]);
        let high = f.create(block, Op::Extract(1), Type::Bits, &[ballot]);
        f.blocks[block as usize].body.splice(0..0, [ballot, low, high]);
        replace.insert(p, low);
        replace.insert(q, high);
    }
    f.map_args(|a| replace.get(&a).copied().unwrap_or(a));
    true
}

/// Whether (lo, hi) is one mask: ballot words of one boolean, equal uniform constants, a phi pair (any,
/// or one of `candidates`), or the same per-dword logic over such pairs (in one block). Phi pairs met on
/// the way are noted.
#[allow(clippy::too_many_arguments)]
fn pair_expr(f: &mut Function, lo: Value, hi: Value, candidates: Option<&[(Value, Value)]>, uniform: &[bool], found: &mut Vec<(Value, Value)>, depth: u32) -> bool {
    if let (Some((kl, bl)), Some((kh, bh))) = (word(f, lo), word(f, hi))
        && bl == bh
        && kl != Some(1)
        && kh != Some(0)
    {
        return true;
    }
    let (ol, oh) = (f.op(lo), f.op(hi));
    if let (Op::Const(a), Op::Const(b)) = (ol, oh) {
        return a == b && (a == 0 || a == u32::MAX);
    }
    if !uniform[lo.0 as usize] || !uniform[hi.0 as usize] {
        return false;
    }
    if ol == Op::Phi && oh == Op::Phi {
        let pair = f.ty(lo) == Type::Bits && f.ty(hi) == Type::Bits && f.node(lo).block == f.node(hi).block && lo != hi;
        if pair {
            found.push((lo, hi));
        }
        return pair && candidates.is_none_or(|c| c.contains(&(lo, hi)));
    }
    if depth == 0 || ol != oh || f.node(lo).block != f.node(hi).block {
        return false;
    }
    let (al, ah) = (f.args(lo).to_vec(), f.args(hi).to_vec());
    match ol {
        Op::Int(IntOp::And | IntOp::Or | IntOp::Xor) => (0..2).all(|i| pair_expr(f, al[i], ah[i], candidates, uniform, found, depth - 1)),
        Op::Int(IntOp::Not) => pair_expr(f, al[0], ah[0], candidates, uniform, found, depth - 1),
        Op::Select if al[0] == ah[0] => (1..3).all(|i| pair_expr(f, al[i], ah[i], candidates, uniform, found, depth - 1)),
        _ => false,
    }
}

fn lanes_pair(f: &mut Function, lo: Value, hi: Value, bools: &HashMap<(Value, Value), Value>, memo: &mut HashMap<(Value, Value), Value>) -> Value {
    if let Some(&b) = bools.get(&(lo, hi)).or_else(|| memo.get(&(lo, hi))) {
        return b;
    }
    if let Some((_, bit)) = word(f, lo) {
        return bit;
    }
    if let Op::Const(c) = f.op(lo) {
        return f.boolean(c != 0);
    }
    let later = {
        let body = &f.blocks[f.node(lo).block as usize].body;
        let at = |v: Value| body.iter().position(|&x| x == v);
        if at(hi) > at(lo) { hi } else { lo }
    };
    let (al, ah) = (f.args(lo).to_vec(), f.args(hi).to_vec());
    let r = match f.op(lo) {
        Op::Int(op @ (IntOp::And | IntOp::Or | IntOp::Xor)) => {
            let (p, q) = (lanes_pair(f, al[0], ah[0], bools, memo), lanes_pair(f, al[1], ah[1], bools, memo));
            let logic = match op {
                IntOp::And => LogicOp::And,
                IntOp::Or => LogicOp::Or,
                _ => LogicOp::Xor,
            };
            after(f, later, Op::Logic(logic), Type::Bool, &[p, q])
        }
        Op::Int(IntOp::Not) => {
            let p = lanes_pair(f, al[0], ah[0], bools, memo);
            after(f, later, Op::Logic(LogicOp::Not), Type::Bool, &[p])
        }
        _ => {
            let (p, q) = (lanes_pair(f, al[1], ah[1], bools, memo), lanes_pair(f, al[2], ah[2], bools, memo));
            after(f, later, Op::Select, Type::Bool, &[al[0], p, q])
        }
    };
    memo.insert((lo, hi), r);
    r
}
