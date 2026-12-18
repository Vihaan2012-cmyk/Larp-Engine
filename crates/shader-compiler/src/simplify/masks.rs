//! Lane masks back to per-lane booleans. Mask data is kept as `Extract(k, Ballot(b))`: the initial `exec`
//! is the ballot of `true` (a thread exists only for a live lane), zero is the ballot of `false`, and
//! `and`/`or`/`xor` of ballot words is the ballot of the per-lane operation (bits of lanes that do not
//! exist stay zero). `not` alone is not (it would set those bits), but `x & !y` is.

use super::rewrite::Rewriter;
use crate::decoder::EXEC;
use crate::ir::{Compare, Function, Input, IntOp, LogicOp, Number, Op, Test, Type, Value, WaveOp};

fn ballot_word(rw: &mut Rewriter, v: Value) -> Option<(Option<u8>, Value)> {
    word(rw.f, v)
}

/// A dword of mask data as (which dword, per-lane boolean); `None` for the dword means either.
pub fn word(f: &mut Function, v: Value) -> Option<(Option<u8>, Value)> {
    match f.op(v) {
        Op::Extract(k) => {
            let tuple = f.args(v)[0];
            (f.op(tuple) == Op::Wave(WaveOp::Ballot)).then(|| (Some(k), f.args(tuple)[0]))
        }
        Op::Input(Input::Scalar(r)) if r == EXEC => Some((Some(0), initial_exec(f))),
        Op::Input(Input::Scalar(r)) if r == EXEC + 1 && !f.wave32 => Some((Some(1), initial_exec(f))),
        Op::Const(0) => Some((None, f.boolean(false))),
        _ => None,
    }
}

fn same_dword(a: Option<u8>, b: Option<u8>) -> Option<Option<u8>> {
    match (a, b) {
        (Some(x), Some(y)) if x != y => None,
        _ => Some(a.or(b)),
    }
}

fn ballot(rw: &mut Rewriter, k: u8, bit: Value) -> Value {
    let tuple = rw.emit(Op::Wave(WaveOp::Ballot), Type::Tuple(2), &[bit]);
    rw.emit(Op::Extract(k), Type::Bits, &[tuple])
}

/// Bitwise operations on ballot words become the per-lane operation inside one ballot.
pub fn int_rule(rw: &mut Rewriter, v: Value, op: IntOp) -> Option<Value> {
    let a = rw.args(v);
    match op {
        IntOp::And | IntOp::Or | IntOp::Xor => {
            let (x, y) = (a[0], a[1]);
            let not_of = |rw: &Rewriter, p: Value| (rw.op(p) == Op::Int(IntOp::Not)).then(|| rw.arg(p, 0));
            if op == IntOp::And {
                for (p, q) in [(x, y), (y, x)] {
                    if let Some(inner) = not_of(rw, q)
                        && let (Some((kp, bp)), Some((kq, bq))) = (ballot_word(rw, p), ballot_word(rw, inner))
                        && let Some(k) = same_dword(kp, kq)
                    {
                        let negated = rw.logic(LogicOp::Not, &[bq]);
                        let both = rw.logic(LogicOp::And, &[bp, negated]);
                        return Some(ballot(rw, k.unwrap_or(0), both));
                    }
                }
            }
            let ((kx, bx), (ky, by)) = (ballot_word(rw, x)?, ballot_word(rw, y)?);
            let k = same_dword(kx, ky)?;
            let logic = match op {
                IntOp::And => LogicOp::And,
                IntOp::Or => LogicOp::Or,
                _ => LogicOp::Xor,
            };
            let combined = rw.logic(logic, &[bx, by]);
            Some(ballot(rw, k.unwrap_or(0), combined))
        }
        IntOp::CountOnes if rw.wave32() => {
            let (_, bit) = ballot_word(rw, a[0])?;
            Some(rw.emit(Op::Wave(WaveOp::Count), Type::Bits, &[bit]))
        }
        IntOp::Add => {
            let counted = |rw: &mut Rewriter, p: Value| {
                if rw.op(p) != Op::Int(IntOp::CountOnes) {
                    return None;
                }
                let word = rw.arg(p, 0);
                ballot_word(rw, word)
            };
            let ((kx, bx), (ky, by)) = (counted(rw, a[0])?, counted(rw, a[1])?);
            (bx == by && kx.is_some() && ky.is_some() && kx != ky).then(|| rw.emit(Op::Wave(WaveOp::Count), Type::Bits, &[bx]))
        }
        _ => None,
    }
}

/// `exec == 0` and the like: whether any lane's bit is set, as a wave-wide test.
pub fn compare_rule(rw: &mut Rewriter, v: Value, c: Compare) -> Option<Value> {
    if !matches!(c.test, Test::Eq | Test::Ne) || c.ty != Number::U32 {
        return None;
    }
    let a = rw.args(v);
    let (word, zero) = if rw.as_const(a[1]) == Some(0) { (a[0], a[1]) } else { (a[1], a[0]) };
    rw.as_const(zero).filter(|&z| z == 0)?;
    let bit = if rw.wave32() {
        match ballot_word(rw, word) {
            Some((_, b)) => b,
            None if reducible(rw, word, word, DEPTH) => lanes(rw, word, word),
            None => return None,
        }
    } else {
        if rw.op(word) != Op::Int(IntOp::Or) {
            return None;
        }
        let (lo, hi) = (rw.arg(word, 0), rw.arg(word, 1));
        match (ballot_word(rw, lo), ballot_word(rw, hi)) {
            (Some((kl, bl)), Some((kh, bh))) if bl == bh && kl != kh => bl,
            _ if reducible(rw, lo, hi, DEPTH) => lanes(rw, lo, hi),
            _ => return None,
        }
    };
    let any = rw.emit(Op::Wave(WaveOp::Any), Type::Bool, &[bit]);
    Some(if c.test == Test::Ne { any } else { rw.logic(LogicOp::Not, &[any]) })
}

pub fn wave_rule(rw: &mut Rewriter, v: Value, op: WaveOp) -> Option<Value> {
    let a = rw.args(v);
    match op {
        WaveOp::LaneBit => lane_bit(rw, a[0], a[1]),
        WaveOp::Any => rw.as_bool(a[0]).map(|b| rw.boolean(b)),
        WaveOp::QuadAny => quad_any(rw, a[0]),
        WaveOp::ReadFirstLane | WaveOp::ReadLane if rw.as_const(a[0]).is_some() => Some(a[0]),
        WaveOp::ReadLane => spilled(rw, a[0], a[1]),
        _ => None,
    }
}

/// `v_readlane` of a lane `v_writelane` set (a scalar spilled into a vector register): the scalar itself;
/// of another lane: the read looks past that write.
fn spilled(rw: &mut Rewriter, value: Value, lane: Value) -> Option<Value> {
    let mask = if rw.wave32() { 31 } else { 63 };
    let read = rw.as_const(lane)? & mask;
    let mut at = value;
    while rw.op(at) == Op::Wave(WaveOp::WriteLane) {
        let wrote = rw.as_const(rw.arg(at, 2))? & mask;
        if wrote == read {
            return Some(rw.arg(at, 1));
        }
        at = rw.arg(at, 0);
    }
    (at != value).then(|| rw.emit(Op::Wave(WaveOp::ReadLane), Type::Bits, &[at, lane]))
}

/// This lane's bit of (lo, hi): the boolean itself for a ballot, or boolean logic over ballots when
/// the mask is per-dword logic over them all the way down.
fn lane_bit(rw: &mut Rewriter, lo: Value, hi: Value) -> Option<Value> {
    let zero = rw.constant(0);
    if rw.wave32() && hi != zero {
        return Some(rw.emit(Op::Wave(WaveOp::LaneBit), Type::Bool, &[lo, zero]));
    }
    reducible(rw, lo, hi, DEPTH).then(|| lanes(rw, lo, hi))
}

const DEPTH: u32 = 24;

/// Whether (lo, hi) is per-dword logic over ballot words and all-zero/all-one constants all the way
/// down, so this lane's bit can be written as boolean logic over the ballots' booleans.
fn reducible(rw: &mut Rewriter, lo: Value, hi: Value, depth: u32) -> bool {
    let wave32 = rw.wave32();
    if lane_leaf(rw, lo, hi).is_some() {
        return true;
    }
    if depth == 0 || (!wave32 && rw.op(lo) != rw.op(hi)) {
        return false;
    }
    let pair = |rw: &Rewriter, i: usize| (rw.arg(lo, i), if wave32 { lo } else { rw.arg(hi, i) });
    match rw.op(lo) {
        Op::Int(IntOp::And | IntOp::Or | IntOp::Xor) => (0..2).all(|i| {
            let (l, h) = pair(rw, i);
            reducible(rw, l, h, depth - 1)
        }),
        Op::Int(IntOp::Not) => {
            let (l, h) = pair(rw, 0);
            reducible(rw, l, h, depth - 1)
        }
        Op::Select if wave32 || rw.arg(lo, 0) == rw.arg(hi, 0) => (1..3).all(|i| {
            let (l, h) = pair(rw, i);
            reducible(rw, l, h, depth - 1)
        }),
        _ => false,
    }
}

/// A leaf of a reducible mask expression: a ballot's boolean, or a uniform constant.
fn lane_leaf(rw: &mut Rewriter, lo: Value, hi: Value) -> Option<Value> {
    let wave32 = rw.wave32();
    if let Some((kl, bl)) = ballot_word(rw, lo)
        && kl != Some(1)
    {
        if wave32 {
            return Some(bl);
        }
        if let Some((kh, bh)) = ballot_word(rw, hi)
            && bh == bl
            && kh != Some(0)
        {
            return Some(bl);
        }
    }
    let l = rw.as_const(lo)?;
    ((l == 0 || l == u32::MAX) && (wave32 || rw.as_const(hi) == Some(l))).then(|| rw.boolean(l != 0))
}

/// The boolean form of a reducible (lo, hi).
fn lanes(rw: &mut Rewriter, lo: Value, hi: Value) -> Value {
    if let Some(leaf) = lane_leaf(rw, lo, hi) {
        return leaf;
    }
    let wave32 = rw.wave32();
    let pair = |rw: &Rewriter, i: usize| (rw.arg(lo, i), if wave32 { lo } else { rw.arg(hi, i) });
    match rw.op(lo) {
        Op::Int(op @ (IntOp::And | IntOp::Or | IntOp::Xor)) => {
            let ((l0, h0), (l1, h1)) = (pair(rw, 0), pair(rw, 1));
            let (p, q) = (lanes(rw, l0, h0), lanes(rw, l1, h1));
            let logic = match op {
                IntOp::And => LogicOp::And,
                IntOp::Or => LogicOp::Or,
                _ => LogicOp::Xor,
            };
            rw.logic(logic, &[p, q])
        }
        Op::Int(IntOp::Not) => {
            let (l, h) = pair(rw, 0);
            let p = lanes(rw, l, h);
            rw.logic(LogicOp::Not, &[p])
        }
        _ => {
            let c = rw.arg(lo, 0);
            let ((l1, h1), (l2, h2)) = (pair(rw, 1), pair(rw, 2));
            let (p, q) = (lanes(rw, l1, h1), lanes(rw, l2, h2));
            rw.emit(Op::Select, Type::Bool, &[c, p, q])
        }
    }
}

/// A ballot of `false` holds no bits.
pub fn extract_rule(rw: &mut Rewriter, v: Value) -> Option<Value> {
    let tuple = rw.arg(v, 0);
    (rw.op(tuple) == Op::Wave(WaveOp::Ballot) && rw.as_bool(rw.arg(tuple, 0)) == Some(false)).then(|| rw.constant(0))
}

/// This lane's bit of the `exec` the program starts with: set, except on a pixel shader's helper lanes.
fn initial_exec(f: &mut Function) -> Value {
    if f.helpers { f.not_helper() } else { f.boolean(true) }
}

/// Constants, and `!helper`: a PC GPU only runs helper lanes to fill quads that hold a real pixel,
/// so every quad has a lane that is not a helper.
fn quad_any(rw: &mut Rewriter, b: Value) -> Option<Value> {
    if let Some(c) = rw.as_bool(b) {
        return Some(rw.boolean(c));
    }
    let not_helper = rw.op(b) == Op::Logic(LogicOp::Not) && rw.op(rw.arg(b, 0)) == Op::Input(Input::Helper);
    not_helper.then(|| rw.boolean(true))
}
