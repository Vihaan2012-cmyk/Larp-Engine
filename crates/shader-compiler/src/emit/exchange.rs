//! Whole-wave operations of wave64 compute and mesh programs. PC waves are 32 lanes, so each console wave runs
//! as two waves of one workgroup; where an operation needs the other half, the halves trade words through a
//! record in the runtime's exchange view (root word `EXCHANGE`) and each waits for the other's flag.
//!
//! Record (`RECORD` bytes, one per console wave in flight): flags at 0 (low half) and 4 (high half), payloads
//! from `PAYLOADS`, `PAYLOAD` bytes each, double-buffered by the exchange's parity. A flag is the record's tag in
//! its top half and the half's exchange count in its bottom half; the other half is never more than one ahead.

use crate::dxil::function::{BinOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use std::collections::HashSet;

use crate::cfg::Analysis;
use crate::ir::{Function, LogicOp, Op, Terminator, Value, WaveOp};

use super::abi;
use super::context::Emitter;

pub const RECORD: u32 = 1024;
const PAYLOADS: u32 = 64;
const PAYLOAD: u32 = 224;
const GLOBALLY_COHERENT_RAW_UAV: u32 = 11 | 1 << 12 | 1 << 14;
/// Polls of the other half's flag before giving up: a wrong value rather than a hung GPU if halves ever part.
const SPIN_LIMIT: u32 = 1 << 20;

#[derive(Clone, Copy)]
pub struct Record {
    index: V,
    base: V,
    tag: V,
    upper: V,
    other_exists: V,
}

/// Whether this whole-wave operation reads the other half of a wave64.
pub fn crosses(op: WaveOp) -> bool {
    matches!(op, WaveOp::Ballot | WaveOp::Any | WaveOp::Count | WaveOp::FirstTrue | WaveOp::ReadFirstLane | WaveOp::ReadLane | WaveOp::Gather)
}

/// The cross-half operations that must trade. Reads of a value the whole console wave agrees on need not. An `Any` that only steers branches may stay within its half
/// unless the code it steers into trades or waits at a barrier: a half whose lanes are all off may skip work the
/// other half does.
pub fn trading(f: &Function, analysis: &Analysis, uniform: &[bool]) -> HashSet<Value> {
    let mut set = trading_once(f, analysis, uniform, uniform);
    for _ in 0..4 {
        let local: HashSet<Value> = f.blocks.iter().flat_map(|b| b.body.iter().copied()).filter(|v| matches!(f.op(*v), Op::Wave(w) if crosses(w)) && !set.contains(v)).collect();
        let on_pc = crate::ir::uniform_except(f, analysis, &local);
        let next = trading_once(f, analysis, uniform, &on_pc);
        if next.is_subset(&set) {
            break;
        }
        set.extend(next);
    }
    set
}

/// One round of `trading`: `same` says which values both halves agree on (for reads that need no trade).
fn trading_once(f: &Function, analysis: &Analysis, uniform: &[bool], same: &[bool]) -> HashSet<Value> {
    let nodes: Vec<Value> = f.blocks.iter().flat_map(|b| b.body.iter().copied()).collect();
    let still = crate::ir::still(f);
    let local = half_local_ballots(f, &nodes);
    let divergent = divergent_blocks(f, analysis, uniform);
    if std::env::var("DEBUG_TRADING").is_ok() {
        let d: Vec<usize> = (0..divergent.len()).filter(|&b| divergent[b]).collect();
        let l: Vec<u32> = local.iter().map(|v| v.0).collect();
        eprintln!("divergent blocks {d:?}, half-local ballots {l:?}");
    }
    let mut set: HashSet<Value> = nodes
        .iter()
        .copied()
        .filter(|&v| matches!(f.op(v), Op::Wave(w) if crosses(w) && w != WaveOp::Any) && !local.contains(&v))
        .filter(|&v| !matches!(f.op(v), Op::Wave(WaveOp::ReadFirstLane | WaveOp::ReadLane)) || !crate::ir::agreed(f, v, same, still))
        .filter(|&v| !crate::ir::first_meshlet_lane(f, v))
        .filter(|&v| !divergent[f.node(v).block as usize])
        .collect();
    set.extend(lds_meetings(f, analysis, &divergent));
    let anys: Vec<Value> = nodes.iter().copied().filter(|&v| f.op(v) == Op::Wave(WaveOp::Any)).collect();
    if anys.is_empty() {
        return set;
    }
    let mut users: std::collections::HashMap<Value, Vec<Value>> = Default::default();
    for &v in nodes.iter().chain(f.blocks.iter().flat_map(|b| b.phis.iter())) {
        for &a in f.args(v) {
            users.entry(a).or_default().push(v);
        }
    }
    let mut steers: std::collections::HashMap<Value, Vec<u32>> = Default::default();
    for (b, block) in f.blocks.iter().enumerate() {
        if let Terminator::Branch { condition, .. } = block.terminator {
            steers.entry(condition).or_default().push(b as u32);
        }
    }
    let only_steers = |v: Value| users.get(&v).is_none_or(|u| u.is_empty());
    let mut branches: Vec<(Value, Vec<u32>)> = Vec::new();
    for &a in &anys {
        let mut blocks = steers.get(&a).cloned().unwrap_or_default();
        let mut data = false;
        for &u in users.get(&a).map(|u| u.as_slice()).unwrap_or(&[]) {
            if f.op(u) == Op::Logic(LogicOp::Not) && only_steers(u) {
                blocks.extend(steers.get(&u).cloned().unwrap_or_default());
            } else {
                data = true;
            }
        }
        if data {
            set.insert(a);
        } else {
            branches.push((a, blocks));
        }
    }
    let waits = super::shares(f);
    let exit = f.blocks.len() as u32;
    let regions: Vec<(Value, Vec<u32>)> = branches
        .into_iter()
        .map(|(a, blocks)| {
            let mut seen = vec![false; f.blocks.len()];
            let mut region = Vec::new();
            for b in blocks {
                let stop = analysis.post_dominators.idom(b).unwrap_or(exit);
                let mut work: Vec<u32> = analysis.cfg.successors(b).to_vec();
                while let Some(x) = work.pop() {
                    if x == stop || std::mem::replace(&mut seen[x as usize], true) {
                        continue;
                    }
                    region.push(x);
                    work.extend_from_slice(analysis.cfg.successors(x));
                }
            }
            (a, region)
        })
        .collect();
    loop {
        let before = set.len();
        for (a, region) in &regions {
            if !set.contains(a) && !divergent[f.node(*a).block as usize] && region.iter().any(|&b| f.blocks[b as usize].body.iter().any(|v| set.contains(v) || waits && f.op(*v) == Op::Barrier)) {
                set.insert(*a);
            }
        }
        if set.len() == before {
            return set;
        }
    }
}

/// Shared-memory accesses that may conflict with one of the same wave since the last barrier (a read after a
/// write, a write after either): a console wave's lanes run in step, so their order holds, but the halves of a
/// PC wave do not, so they meet first.
fn lds_meetings(f: &Function, analysis: &Analysis, divergent: &[bool]) -> Vec<Value> {
    use crate::ir::{Action, Space};
    let shared = |v: Value| match f.op(v) {
        Op::Memory(m) if m.space == Space::Shared => Some(m.action),
        _ => None,
    };
    let writes = |v: Value| matches!(shared(v), Some(Action::Store | Action::Atomic { .. }));
    if !f.blocks.iter().flat_map(|b| &b.body).any(|&v| writes(v)) {
        return Vec::new();
    }
    // What this wave did to shared memory since the halves last met: bit 0 read, bit 1 wrote.
    let n = f.blocks.len();
    let mut out = vec![0u8; n];
    let walk = |b: usize, mut state: u8, meet: &mut Vec<Value>| {
        for &v in &f.blocks[b].body {
            if f.op(v) == Op::Barrier {
                state = 0;
            }
            let Some(action) = shared(v) else { continue };
            let access = if writes(v) { 2 | (action != Action::Store) as u8 } else { 1 };
            let conflicts = if access & 2 != 0 { state != 0 } else { state & 2 != 0 };
            if conflicts && !divergent[b] {
                meet.push(v);
                state = 0;
            }
            state |= access;
        }
        state
    };
    loop {
        let mut changed = false;
        for &b in &analysis.rpo {
            let b = b as usize;
            let state = analysis.cfg.predecessors(b as u32).iter().fold(0, |s, &p| s | out[p as usize]);
            let after = walk(b, state, &mut Vec::new());
            if after != out[b] {
                out[b] = after;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut meet = Vec::new();
    for b in 0..n {
        let state = analysis.cfg.predecessors(b as u32).iter().fold(0, |s, &p| s | out[p as usize]);
        walk(b, state, &mut meet);
    }
    meet
}

/// Both halves reach this point before either goes on, their shared-memory writes visible to each other.
pub fn meet(e: &mut Emitter) {
    if e.exchange.is_some() {
        let zero = e.u32(0);
        trade_word(e, zero);
    }
}

/// Blocks some lanes may skip while others run them: those under a per-lane branch, up to where it rejoins.
/// A half may have no lanes there, so a trade there could wait forever; operations there stay within the half.
fn divergent_blocks(f: &Function, analysis: &Analysis, uniform: &[bool]) -> Vec<bool> {
    let exit = f.blocks.len() as u32;
    let mut divergent = vec![false; f.blocks.len()];
    for (b, block) in f.blocks.iter().enumerate() {
        let Terminator::Branch { condition, .. } = block.terminator else { continue };
        if uniform[condition.0 as usize] {
            continue;
        }
        let stop = analysis.post_dominators.idom(b as u32).unwrap_or(exit);
        let mut work: Vec<u32> = analysis.cfg.successors(b as u32).to_vec();
        while let Some(x) = work.pop() {
            if x == stop || std::mem::replace(&mut divergent[x as usize], true) {
                continue;
            }
            work.extend_from_slice(analysis.cfg.successors(x));
        }
    }
    divergent
}

/// Which dwords of console masks a value is made of: constants, the low dword, the high dword, or a mix.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Role {
    Constant,
    Low,
    High,
    Mixed,
}

fn join(a: Role, b: Role) -> Role {
    match (a, b) {
        (Role::Constant, x) | (x, Role::Constant) => x,
        (x, y) if x == y => x,
        _ => Role::Mixed,
    }
}

/// Ballots whose words only ever reach per-lane bit tests of each lane's own half (through mask logic, selects
/// and phis): their other half's bits are never read, so each half may ballot alone.
fn half_local_ballots(f: &Function, nodes: &[Value]) -> HashSet<Value> {
    use crate::ir::IntOp;
    let ballots: Vec<Value> = nodes.iter().copied().filter(|&v| f.op(v) == Op::Wave(WaveOp::Ballot)).collect();
    if ballots.is_empty() {
        return HashSet::new();
    }
    let all: Vec<Value> = nodes.iter().copied().chain(f.blocks.iter().flat_map(|b| b.phis.iter().copied())).collect();
    let mut users: std::collections::HashMap<Value, Vec<Value>> = Default::default();
    for &v in &all {
        for &a in f.args(v) {
            users.entry(a).or_default().push(v);
        }
    }
    let carries = |v: Value| matches!(f.op(v), Op::Int(IntOp::And | IntOp::Or | IntOp::Xor | IntOp::Not) | Op::Phi) || (f.op(v) == Op::Select && f.ty(v) == crate::ir::Type::Bits);
    let mut role: std::collections::HashMap<Value, Role> = Default::default();
    let mut work: Vec<Value> = Vec::new();
    for &b in &ballots {
        for &x in users.get(&b).map(|u| u.as_slice()).unwrap_or(&[]) {
            if let Op::Extract(k) = f.op(x) {
                role.insert(x, if k == 0 { Role::Low } else { Role::High });
                work.push(x);
            }
        }
    }
    let of = |role: &std::collections::HashMap<Value, Role>, v: Value| match f.op(v) {
        Op::Const(_) => Some(Role::Constant),
        _ => role.get(&v).copied(),
    };
    while let Some(v) = work.pop() {
        for &u in users.get(&v).map(|u| u.as_slice()).unwrap_or(&[]) {
            if !carries(u) {
                continue;
            }
            let args = f.args(u);
            let data = if f.op(u) == Op::Select { &args[1..] } else { args };
            let r = data.iter().filter_map(|&a| of(&role, a)).fold(Role::Constant, join);
            if role.get(&u).is_none_or(|&old| join(old, r) != old) {
                role.insert(u, role.get(&u).map_or(r, |&old| join(old, r)));
                work.push(u);
            }
        }
    }
    let fine = |u: Value, from: Value| match f.op(u) {
        Op::Wave(WaveOp::LaneBit) => {
            let a = f.args(u);
            let ok = |x: Value, want: Role| of(&role, x).is_none_or(|r| r == Role::Constant || r == want);
            (a[0] != from || ok(a[0], Role::Low)) && (a[1] != from || ok(a[1], Role::High))
        }
        Op::Wave(WaveOp::CountBelowHigh) => f.args(u)[0] == from && of(&role, from).is_some_and(|r| r <= Role::High && r != Role::Low),
        Op::Select if f.args(u)[0] == from => false,
        _ => carries(u),
    };
    ballots
        .into_iter()
        .filter(|&b| {
            let mut seen = HashSet::new();
            let mut stack: Vec<Value> = users.get(&b).cloned().unwrap_or_default();
            while let Some(x) = stack.pop() {
                if !seen.insert(x) {
                    continue;
                }
                if !matches!(f.op(x), Op::Extract(_)) && !carries(x) {
                    return false;
                }
                for &u in users.get(&x).map(|u| u.as_slice()).unwrap_or(&[]) {
                    if !fine(u, x) {
                        return false;
                    }
                    if carries(u) {
                        stack.push(u);
                    }
                }
                if f.blocks.iter().any(|blk| matches!(blk.terminator, Terminator::Branch { condition, .. } if condition == x)) {
                    return false;
                }
            }
            true
        })
        .collect()
}

/// The group's threads, when the program is a wave64 group program that needs the exchange.
pub fn threads(e: &Emitter) -> Option<u32> {
    if e.target.wave32 || e.target.single_lane() || e.trading.is_empty() {
        return None;
    }
    let threads = e.target.compute.map(|c| c.threads).or(e.target.mesh.map(|m| m.threads))?.iter().product::<u32>();
    (threads > 32).then_some(threads)
}

/// Finds this console wave's record and claims this half's flag (in the entry block).
pub fn prologue(e: &mut Emitter, threads: u32) {
    let flat = e.flat_id.expect("thread id");
    let gid: Vec<V> = (0..3)
        .map(|k| {
            let c = e.u32(k);
            e.op(ops::GROUP_ID, Some(e.t.i32), e.t.i32, &[e.t.i32], &[c])
        })
        .collect();
    let (x, y, mask) = (abi::root_dword(e, abi::GROUPS_X), abi::root_dword(e, abi::GROUPS_Y), abi::root_dword(e, abi::EXCHANGE_MASK));
    let zy = e.bin(BinOp::Mul, gid[2], y);
    let row = e.add(zy, gid[1]);
    let rows = e.bin(BinOp::Mul, row, x);
    let group = e.add(rows, gid[0]);
    let waves = e.u32(threads.div_ceil(64));
    let first = e.bin(BinOp::Mul, group, waves);
    let wave = e.lshr_c(flat, 6);
    let index = e.add(first, wave);
    let slot = e.and(index, mask);
    let base = e.shl_c(slot, RECORD.trailing_zeros());
    let bits = e.op(ops::COUNTBITS, Some(e.t.i32), e.t.i32, &[e.t.i32], &[mask]);
    let lap = e.lshr(index, bits);
    let epoch = abi::root_dword(e, abi::EPOCH);
    let tag = e.add(epoch, lap);
    let tag = e.shl_c(tag, 16);
    let upper = {
        let h = e.lshr_c(flat, 5);
        let h = e.and_c(h, 1);
        let zero = e.u32(0);
        e.icmp(Pred::Ne, h, zero)
    };
    let other_exists = {
        let other = e.u32(32);
        let o = e.bin(BinOp::Xor, flat, other);
        let o = e.and_c(o, !31);
        let n = e.u32(threads);
        e.icmp(Pred::Ult, o, n)
    };
    let index = abi::root_dword(e, abi::EXCHANGE);
    let record = Record { index, base, tag, upper, other_exists };
    e.exchange = Some(record);
    let handle = view(e, index);
    let mine = flag(e, record, false);
    store(e, handle, mine, &[tag]);
}

fn view(e: &mut Emitter, index: V) -> V {
    e.features.resource_heap = true;
    let no = e.bool(false);
    let h = e.op(ops::CREATE_HANDLE_FROM_HEAP, None, e.t.handle, &[e.t.i32, e.t.i1, e.t.i1], &[index, no, no]);
    abi::annotate(e, h, GLOBALLY_COHERENT_RAW_UAV, 0)
}

/// The byte offset of this half's flag, or the other half's.
fn flag(e: &mut Emitter, r: Record, other: bool) -> V {
    let upper = if other { e.not(r.upper) } else { r.upper };
    let (four, zero) = (e.u32(4), e.u32(0));
    let at = e.select(upper, four, zero);
    e.add(r.base, at)
}

fn payload(e: &mut Emitter, r: Record, parity: V, other: bool) -> V {
    let upper = if other { e.not(r.upper) } else { r.upper };
    let one = e.u32(1);
    let zero = e.u32(0);
    let h = e.select(upper, one, zero);
    let pair = e.shl_c(parity, 1);
    let slot = e.add(pair, h);
    let size = e.u32(PAYLOAD);
    let at = e.bin(BinOp::Mul, slot, size);
    let at = e.add_c(at, PAYLOADS);
    e.add(r.base, at)
}

fn store(e: &mut Emitter, handle: V, at: V, words: &[V]) {
    for (k, chunk) in words.chunks(4).enumerate() {
        let i32 = e.t.i32;
        let undef = e.undef(i32);
        let mut v = [undef; 4];
        v[..chunk.len()].copy_from_slice(chunk);
        let mask = e.i8c(((1u32 << chunk.len()) - 1) as u8);
        let align = e.u32(4);
        let offset = e.add_c(at, 16 * k as u32);
        e.op(ops::RAW_BUFFER_STORE, Some(i32), e.t.void, &[e.t.handle, i32, i32, i32, i32, i32, i32, e.t.i8, i32], &[handle, offset, undef, v[0], v[1], v[2], v[3], mask, align]);
    }
}

fn load(e: &mut Emitter, handle: V, at: V, n: u32) -> Vec<V> {
    let i32 = e.t.i32;
    let mut out = Vec::with_capacity(n as usize);
    let mut k = 0;
    while k < n {
        let take = (n - k).min(4);
        let undef = e.undef(i32);
        let (mask, align) = (e.i8c(((1u32 << take) - 1) as u8), e.u32(4));
        let offset = e.add_c(at, 4 * k);
        let r = e.op(ops::RAW_BUFFER_LOAD, Some(i32), e.t.resret_i32, &[e.t.handle, i32, i32, e.t.i8, i32], &[handle, offset, undef, mask, align]);
        out.extend((0..take).map(|j| e.extract(r, j)));
        k += take;
    }
    out
}

fn atomic(e: &mut Emitter, handle: V, at: V, code: u32, value: V) -> V {
    let i32 = e.t.i32;
    let (c, undef) = (e.u32(code), e.undef(i32));
    e.op(ops::ATOMIC_BINOP, Some(i32), i32, &[e.t.handle, i32, i32, i32, i32, i32], &[handle, c, at, undef, undef, value])
}

/// Orders this half's device and shared memory writes before the other half sees its flag.
fn fence(e: &mut Emitter) {
    let mode = e.u32(2 | 8);
    e.op(ops::BARRIER_OP, None, e.t.void, &[e.t.i32], &[mode]);
}

/// Trades `n` words with the other half: `words` (the same in every lane) or, with `lanes`, one word per lane
/// at its lane index followed by `words`. Returns the other half's `lanes` words then `words`, read at
/// `read_at` when given (else `n` words from the start); zeros when the other half has no threads.
/// The record's values as a shared function's leading arguments.
fn arguments(e: &mut Emitter, r: Record) -> [V; 5] {
    let i32 = e.t.i32;
    [r.index, r.base, r.tag, e.zext(r.upper, i32), e.zext(r.other_exists, i32)]
}

fn from_arguments(e: &mut Emitter, a: &[V]) -> Record {
    let zero = e.u32(0);
    let upper = e.icmp(Pred::Ne, a[3], zero);
    let other_exists = e.icmp(Pred::Ne, a[4], zero);
    Record { index: a[0], base: a[1], tag: a[2], upper, other_exists }
}

/// The other half's `word` (0 when the other half has no threads).
fn trade_word(e: &mut Emitter, word: V) -> V {
    let r = e.exchange.expect("exchange record");
    let mut args = arguments(e, r).to_vec();
    args.push(word);
    let i32 = e.t.i32;
    e.call_effect("exchange_word", i32, &[i32; 6], &args, |e, a| {
        let r = from_arguments(e, a);
        trade(e, r, Some(a[5]), None)
    })
}

/// `value` in lane `lane` of the other half.
fn trade_lane(e: &mut Emitter, value: V, lane: V) -> V {
    let r = e.exchange.expect("exchange record");
    let mut args = arguments(e, r).to_vec();
    args.extend([value, lane]);
    let i32 = e.t.i32;
    e.call_effect("exchange_lane", i32, &[i32; 7], &args, |e, a| {
        let r = from_arguments(e, a);
        trade(e, r, None, Some((a[5], a[6])))
    })
}

/// One trade: this half publishes `word` (or every lane's value), raises its flag, waits for the other half's,
/// and reads the other half's word (or its value in the given lane).
fn trade(e: &mut Emitter, r: Record, word: Option<V>, lane: Option<(V, V)>) -> V {
    let handle = view(e, r.index);
    let mine = flag(e, r, false);
    let theirs = flag(e, r, true);
    let last = load(e, handle, mine, 1)[0];
    let count = e.add_c(last, 1);
    let count = e.and_c(count, 0xFFFF);
    let parity = e.and_c(count, 1);
    let out = payload(e, r, parity, false);
    match (word, lane) {
        (Some(w), _) => store(e, handle, out, &[w]),
        (_, Some((value, _))) => {
            e.features.wave_ops = true;
            let me = super::wave::hw_lane(e);
            let at = e.shl_c(me, 2);
            let at = e.add(out, at);
            store(e, handle, at, &[value]);
        }
        _ => {}
    }
    fence(e);
    let now = e.or(r.tag, count);
    atomic(e, handle, mine, 8, now);
    let ahead = {
        let c = e.add_c(count, 1);
        let c = e.and_c(c, 0xFFFF);
        e.or(r.tag, c)
    };
    let entry = e.b.current().expect("in a block");
    let spin = e.b.new_block();
    let done = e.b.new_block();
    e.b.cond_br(r.other_exists, spin, done);
    e.b.start(spin);
    let zero = e.u32(0);
    let tries = e.b.phi(e.t.i32);
    let seen = atomic(e, handle, theirs, 2, zero);
    let same = e.icmp(Pred::Eq, seen, now);
    let next = e.icmp(Pred::Eq, seen, ahead);
    let ready = e.or(same, next);
    let more = e.add_c(tries, 1);
    let limit = e.u32(SPIN_LIMIT);
    let out_of_time = e.icmp(Pred::Uge, more, limit);
    let stop = e.or(ready, out_of_time);
    e.b.set_incoming(tries, vec![(zero, entry), (more, spin)]);
    e.b.cond_br(stop, done, spin);
    e.b.start(done);
    fence(e);
    let from = payload(e, r, parity, true);
    let at = match lane {
        Some((_, l)) => {
            let l = e.shl_c(l, 2);
            e.add(from, l)
        }
        None => from,
    };
    let got = load(e, handle, at, 1)[0];
    e.select(r.other_exists, got, zero)
}

fn ballot(e: &mut Emitter, b: V) -> V {
    super::wave::ballot(e, b)
}

/// (low, high) dwords of the console wave's mask of `b`.
fn mask(e: &mut Emitter, b: V) -> (V, V) {
    let mine = ballot(e, b);
    let other = trade_word(e, mine);
    let r = e.exchange.unwrap();
    (e.select(r.upper, other, mine), e.select(r.upper, mine, other))
}

/// The cross-half operations; `None` when `op` stays within a half.
pub fn emit(e: &mut Emitter, v: Value, op: WaveOp, a: &[V]) -> Option<V> {
    e.exchange?;
    if !e.trading.contains(&v) {
        return None;
    }
    let zero = e.u32(0);
    Some(match op {
        WaveOp::Any => {
            let (lo, hi) = mask(e, a[0]);
            let both = e.or(lo, hi);
            e.icmp(Pred::Ne, both, zero)
        }
        WaveOp::Count => {
            let (lo, hi) = mask(e, a[0]);
            let x = e.op(ops::COUNTBITS, Some(e.t.i32), e.t.i32, &[e.t.i32], &[lo]);
            let y = e.op(ops::COUNTBITS, Some(e.t.i32), e.t.i32, &[e.t.i32], &[hi]);
            e.add(x, y)
        }
        WaveOp::FirstTrue => {
            let (lo, hi) = mask(e, a[0]);
            first(e, lo, hi)
        }
        WaveOp::ReadFirstLane => {
            let mine_mask = ballot(e, a[1]);
            let none = e.icmp(Pred::Eq, mine_mask, zero);
            let at = e.op(ops::FIRSTBIT_LO, Some(e.t.i32), e.t.i32, &[e.t.i32], &[mine_mask]);
            let at = e.select(none, zero, at);
            let mine = read(e, a[0], at);
            let got = [trade_word(e, mine_mask), trade_word(e, mine)];
            let r = e.exchange.unwrap();
            let low_mask = e.select(r.upper, got[0], mine_mask);
            let low = e.select(r.upper, got[1], mine);
            let high = e.select(r.upper, mine, got[1]);
            let low_none = e.icmp(Pred::Eq, low_mask, zero);
            let high_mask = e.select(r.upper, mine_mask, got[0]);
            let high_some = e.icmp(Pred::Ne, high_mask, zero);
            let use_high = e.and(low_none, high_some);
            e.select(use_high, high, low)
        }
        WaveOp::ReadLane => {
            let lane = e.and_c(a[1], 31);
            let mine = read(e, a[0], lane);
            let other = trade_word(e, mine);
            let r = e.exchange.unwrap();
            let want = e.lshr_c(a[1], 5);
            let want = e.and_c(want, 1);
            let want = e.icmp(Pred::Ne, want, zero);
            let here = e.icmp(Pred::Eq, want, r.upper);
            e.select(here, mine, other)
        }
        WaveOp::Gather => {
            let source = e.lshr_c(a[0], 2);
            let lane = e.and_c(source, 31);
            let mine_active = ballot(e, a[2]);
            let got = [trade_lane(e, a[1], lane), trade_word(e, mine_active)];
            let r = e.exchange.unwrap();
            let mine = read(e, a[1], lane);
            let want = e.lshr_c(source, 5);
            let want = e.and_c(want, 1);
            let want = e.icmp(Pred::Ne, want, zero);
            let here = e.icmp(Pred::Eq, want, r.upper);
            let value = e.select(here, mine, got[0]);
            let active = e.select(here, mine_active, got[1]);
            let bit = e.lshr(active, lane);
            let bit = e.and_c(bit, 1);
            let on = e.icmp(Pred::Ne, bit, zero);
            e.select(on, value, zero)
        }
        _ => return None,
    })
}

/// Ballot keeps its two results: handled apart because it returns both dwords.
pub fn ballot_pair(e: &mut Emitter, b: V) -> Option<(V, V)> {
    e.exchange?;
    Some(mask(e, b))
}

fn first(e: &mut Emitter, lo: V, hi: V) -> V {
    let zero = e.u32(0);
    let low = e.op(ops::FIRSTBIT_LO, Some(e.t.i32), e.t.i32, &[e.t.i32], &[lo]);
    let high = e.op(ops::FIRSTBIT_LO, Some(e.t.i32), e.t.i32, &[e.t.i32], &[hi]);
    let high = e.add_c(high, 32);
    let in_low = e.icmp(Pred::Ne, lo, zero);
    let in_high = e.icmp(Pred::Ne, hi, zero);
    let none = e.u32(u32::MAX);
    let r = e.select(in_high, high, none);
    e.select(in_low, low, r)
}

fn read(e: &mut Emitter, value: V, lane: V) -> V {
    let i32 = e.t.i32;
    e.op(ops::WAVE_READ_LANE_AT, Some(i32), i32, &[i32, i32], &[value, lane])
}

/// This console wave's starting `exec` dword (`low` or high): its live lanes, from the group's size.
pub fn exec(e: &mut Emitter, threads: u32, low: bool) -> V {
    let flat = e.flat_id.expect("thread id");
    let start = e.and_c(flat, !63);
    let n = e.u32(threads);
    let left = e.bin(BinOp::Sub, n, start);
    let base = if low { 0 } else { 32 };
    let k = e.add_c(left, (base as u32).wrapping_neg());
    let (zero, full) = (e.u32(0), e.u32(32));
    let k = e.binary_op(ops::IMAX, e.t.i32, k, zero);
    let k = e.binary_op(ops::UMIN, e.t.i32, k, full);
    let one = e.u32(1);
    let k5 = e.and_c(k, 31);
    let bit = e.shl(one, k5);
    let part = e.add_c(bit, u32::MAX);
    let all = e.icmp(Pred::Eq, k, full);
    let ones = e.u32(u32::MAX);
    e.select(all, ones, part)
}
