//! Whole-wave reads in a lane loop (a mesh group of 32 threads running the console's halves one after the other).
//! The lower half's round runs first and its reads are exact over its own lanes; it leaves its part in group
//! memory, and the upper half's round adds it to its own. Every thread of a half runs these reads together, so
//! each keeps its own copy and no thread waits for another. Inside loops each read keeps a slot per time it
//! runs, counted from the round's start: the halves run it in step until one leaves the loop, and a half that
//! has left would have had no lanes on in the iterations it misses. Runs past the slots fall back to the upper
//! half's own answer.

use crate::dxil::function::Inst;
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Function, LogicOp, Op, Terminator, Value, WaveOp};

use super::context::{Emitter, Lowered};
use super::Error;

/// Whether the lane loop can answer this cross-half operation exactly where it matters: a first-lane read, or
/// an any-lane vote that only steers branches.
pub fn carriable(f: &Function, v: Value) -> bool {
    match f.op(v) {
        Op::Wave(WaveOp::ReadFirstLane) => true,
        Op::Wave(WaveOp::Any) => steers(f, v),
        _ => false,
    }
}

/// Whether `v` (or its negation) is only ever a branch condition.
fn steers(f: &Function, v: Value) -> bool {
    let branches = |x: Value| f.blocks.iter().any(|b| matches!(b.terminator, Terminator::Branch { condition, .. } if condition == x));
    let mut users = f.blocks.iter().flat_map(|b| b.phis.iter().chain(b.body.iter())).filter(|&&u| f.args(u).contains(&v));
    users.all(|&u| f.op(u) == Op::Logic(LogicOp::Not) && !f.blocks.iter().flat_map(|b| b.phis.iter().chain(b.body.iter())).any(|&w| f.args(w).contains(&u)) && branches(u))
}

/// Runs of each read kept per round: 1 outside loops, else as many as fit beside the others.
fn runs(e: &Emitter) -> u32 {
    if !e.carry_loops {
        return 1;
    }
    let room = SLOTS_PER_THREAD / (2 * e.carried.len() as u32).max(1);
    (1 << room.max(1).ilog2()).clamp(1, 64)
}

/// Dwords of group memory each thread keeps: a counter per read (in loops), then a value and a mark per run.
const SLOTS_PER_THREAD: u32 = 96;

/// Whether the slots fit beside a mesh program's other needs (D3D allows 28 KiB of group memory).
pub fn fits(e: &Emitter) -> bool {
    per_thread_dwords(e) * 32 * 4 <= 16 * 1024
}

fn per_thread_dwords(e: &Emitter) -> u32 {
    let n = e.carried.len() as u32;
    n * (2 * runs(e) + e.carry_loops as u32)
}

fn slot(e: &mut Emitter, index: V) -> V {
    let total = per_thread_dwords(e) * 32;
    let i32 = e.t.i32;
    let global = match e.lds {
        Some((g, _)) => g,
        None => {
            let array = e.b.module.types.array(total as u64, i32);
            let g = e.b.module.variable("carried", array, 3, 4, None);
            e.lds = Some((g, total));
            g
        }
    };
    let array = e.b.module.types.array(total as u64, i32);
    let zero = e.u32(0);
    e.push(Inst::Gep { ty: array, ptr: V::Global(global), indices: vec![zero, index] })
}

/// This thread's dword `k` of its own slots.
fn own(e: &mut Emitter, k: V) -> V {
    let lane = super::wave::hw_lane(e);
    let row = e.shl_c(k, 5);
    let at = e.add(row, lane);
    slot(e, at)
}

/// Clears this thread's slots before the loop (group memory starts undefined).
pub fn prologue(e: &mut Emitter, _thread: V) {
    if e.carried.is_empty() {
        return;
    }
    let total = per_thread_dwords(e);
    let zero = e.u32(0);
    let from = e.b.current().expect("prologue");
    let (body, done) = (e.b.new_block(), e.b.new_block());
    e.b.br(body);
    e.b.start(body);
    let k = e.b.phi(e.t.i32);
    let ptr = own(e, k);
    e.push(Inst::Store { ptr, value: zero, align: 4 });
    let next = e.add_c(k, 1);
    let limit = e.u32(total);
    let more = e.icmp(crate::dxil::function::Pred::Ult, next, limit);
    let end = e.b.current().expect("prologue");
    e.b.cond_br(more, body, done);
    let first = e.u32(0);
    e.b.set_incoming(k, vec![(first, from), (next, end)]);
    e.b.start(done);
}

/// The start of a round: each read in a loop has run no times yet.
pub fn round(e: &mut Emitter) {
    if e.carried.is_empty() || !e.carry_loops {
        return;
    }
    let zero = e.u32(0);
    for k in 0..e.carried.len() as u32 {
        let at = e.u32(k);
        let ptr = own(e, at);
        e.push(Inst::Store { ptr, value: zero, align: 4 });
    }
}

/// Nothing to wait for: each thread reads back only what it wrote.
pub fn latch(_e: &mut Emitter) {}

/// A carried read. Every thread of the half runs it (it sits where no lane branched off), so each keeps the
/// lower half's answer in its own slots, marked with the lower round's number plus one.
pub fn emit(e: &mut Emitter, k: usize, v: Value, op: WaveOp, a: &[V]) -> Result<Lowered, Error> {
    e.features.wave_ops = true;
    let i32 = e.t.i32;
    let n = e.carried.len() as u32;
    let runs = runs(e);
    let counters = if e.carry_loops { n } else { 0 };
    let upper = super::wave::half(e);
    let round = e.lane_loop.map(|l| l.round()).expect("lane loop");
    let base = e.u32(counters + 2 * runs * k as u32);
    let (at, kept) = if e.carry_loops {
        let index = e.u32(k as u32);
        let counter = own(e, index);
        let run = e.push(Inst::Load { ptr: counter, ty: i32, align: 4 });
        let next = e.add_c(run, 1);
        e.push(Inst::Store { ptr: counter, value: next, align: 4 });
        let limit = e.u32(runs);
        let kept = e.icmp(crate::dxil::function::Pred::Ult, run, limit);
        let last = e.u32(runs - 1);
        let run = e.binary_op(ops::UMIN, i32, run, last);
        let offset = e.shl_c(run, 1);
        (e.add(base, offset), kept)
    } else {
        (base, e.bool(true))
    };
    let value_ptr = own(e, at);
    let mark_at = e.add_c(at, 1);
    let mark_ptr = own(e, mark_at);
    let (condition, own_value) = match op {
        WaveOp::ReadFirstLane => (a[1], Some(super::wave::first_active(e, a[0], a[1]))),
        WaveOp::Any => (a[0], None),
        _ => return Err(Error::Internal(format!("carried {op:?} at {v:?}"))),
    };
    let any = e.op(ops::WAVE_ANY_TRUE, None, e.t.i1, &[e.t.i1], &[condition]);
    let mark = e.push(Inst::Load { ptr: mark_ptr, ty: i32, align: 4 });
    let from_lower = e.icmp(crate::dxil::function::Pred::Eq, mark, round);
    let from_lower = e.and(upper, from_lower);
    let from_lower = e.and(from_lower, kept);
    let lower = e.not(upper);
    let leave = e.and(lower, any);
    let leave = e.and(leave, kept);
    let stamp = e.add_c(round, 1);
    let value = own_value;
    e.when(leave, |e| {
        if let Some(x) = value {
            e.push(Inst::Store { ptr: value_ptr, value: x, align: 4 });
        }
        e.push(Inst::Store { ptr: mark_ptr, value: stamp, align: 4 });
        Ok(vec![])
    })?;
    Ok(Lowered::One(match own_value {
        Some(x) => {
            let kept = e.push(Inst::Load { ptr: value_ptr, ty: i32, align: 4 });
            e.select(from_lower, kept, x)
        }
        None => e.or(any, from_lower),
    }))
}
