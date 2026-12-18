//! Cross-lane operations. A wave64 program runs each 32-lane half as its own wave: masks keep the other half's
//! bits clear, and reads from the other half fall back to the same lane of this half.

use crate::dxil::function::{BinOp, CastOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Dpp, Value, WaveOp};

use super::context::{Emitter, Lowered};
use super::Error;

pub fn emit(e: &mut Emitter, v: Value, op: WaveOp) -> Result<Lowered, Error> {
    if e.target.single_lane() {
        return single(e, v, op);
    }
    let a = e.args(v)?;
    // A value every lane of the console wave holds is its own first lane, any lane, and (as a condition) any.
    if crate::ir::agreed(e.f, v, &e.uniform, e.still) {
        let x = e.f.args(v)[0];
        if op != WaveOp::ReadFirstLane {
            return Ok(Lowered::One(e.get(x)?));
        }
        let active = e.f.args(v)[1];
        let (r, _) = agreed_value(e, x, active, &mut Default::default())?;
        return Ok(r);
    }
    if let Some(k) = e.carried.iter().position(|&c| c == v) {
        return super::carry::emit(e, k, v, op, &a);
    }
    if let Some(mesh) = e.target.mesh
        && crate::ir::first_meshlet_lane(e.f, v)
    {
        return Ok(Lowered::One(super::mesh::first_lane(e, &mesh)));
    }
    e.features.wave_ops = true;
    if op == WaveOp::Ballot
        && let Some((lo, hi)) = super::exchange::ballot_pair(e, a[0])
    {
        return Ok(Lowered::Many(vec![lo, hi]));
    }
    if let Some(x) = super::exchange::emit(e, v, op, &a) {
        return Ok(Lowered::One(x));
    }
    let one = |x: V| Ok(Lowered::One(x));
    match op {
        WaveOp::Ballot => {
            let b = ballot(e, a[0]);
            let (lo, hi) = place(e, b);
            Ok(Lowered::Many(vec![lo, hi]))
        }
        WaveOp::LaneBit => {
            let word = if e.target.wave32 {
                a[0]
            } else {
                let h = half(e);
                e.select(h, a[1], a[0])
            };
            let l = hw_lane(e);
            let bit = e.lshr(word, l);
            let bit = e.and_c(bit, 1);
            let zero = e.u32(0);
            one(e.icmp(Pred::Ne, bit, zero))
        }
        WaveOp::Any => one(e.op(ops::WAVE_ANY_TRUE, None, e.t.i1, &[e.t.i1], &[a[0]])),
        WaveOp::Count => one(e.op(ops::WAVE_ALL_BIT_COUNT, None, e.t.i32, &[e.t.i1], &[a[0]])),
        WaveOp::FirstTrue => {
            let b = ballot(e, a[0]);
            let first = e.op(ops::FIRSTBIT_LO, Some(e.t.i32), e.t.i32, &[e.t.i32], &[b]);
            if e.target.wave32 {
                return one(first);
            }
            let base = half_base(e);
            let shifted = e.add(first, base);
            let none = e.u32(u32::MAX);
            let missing = e.icmp(Pred::Eq, first, none);
            one(e.select(missing, none, shifted))
        }
        WaveOp::QuadAny => {
            let z = e.zext(a[0], e.t.i32);
            let mut any = z;
            for dir in 0..3 {
                let d = e.i8c(dir);
                let other = e.op(ops::QUAD_OP, Some(e.t.i32), e.t.i32, &[e.t.i32, e.t.i8], &[z, d]);
                any = e.or(any, other);
            }
            let zero = e.u32(0);
            one(e.icmp(Pred::Ne, any, zero))
        }
        WaveOp::ReadFirstLane => one(first_active(e, a[0], a[1])),
        WaveOp::ReadLane => {
            let lane = e.and_c(a[1], 31);
            one(read(e, a[0], lane))
        }
        WaveOp::WriteLane => {
            let mine = console_lane(e);
            let lane = e.and_c(a[2], if e.target.wave32 { 31 } else { 63 });
            let here = e.icmp(Pred::Eq, mine, lane);
            one(e.select(here, a[1], a[0]))
        }
        WaveOp::DppRead(dpp) => {
            let (source, valid) = dpp_source(e, dpp.control)?;
            let ok = source_ok(e, valid, a[1], source, dpp.fetch_inactive);
            let x = read(e, a[0], source);
            let zero = e.u32(0);
            one(e.select(ok, x, zero))
        }
        WaveOp::DppWrites(dpp) => dpp_writes(e, dpp, a[0]).map(Lowered::One),
        WaveOp::Dpp8Read { lanes, fetch_inactive } => {
            let l = hw_lane(e);
            let group = e.and_c(l, !7);
            let within = e.and_c(l, 7);
            let three = e.u32(3);
            let shift = e.bin(BinOp::Mul, within, three);
            let pattern = e.u32(lanes);
            let pick = e.lshr(pattern, shift);
            let pick = e.and_c(pick, 7);
            let source = e.or(group, pick);
            let yes = e.bool(true);
            let ok = source_ok(e, yes, a[1], source, fetch_inactive);
            let x = read(e, a[0], source);
            let zero = e.u32(0);
            one(e.select(ok, x, zero))
        }
        WaveOp::Swizzle(offset) => {
            let source = swizzle_source(e, offset);
            let yes = e.bool(true);
            let ok = source_ok(e, yes, a[1], source, false);
            let x = read(e, a[0], source);
            let zero = e.u32(0);
            one(e.select(ok, x, zero))
        }
        WaveOp::Permute16 { cross, fetch_inactive, bound_ctrl } => {
            let l = hw_lane(e);
            let within = e.and_c(l, 15);
            let eight = e.u32(8);
            let low = e.icmp(Pred::Ult, within, eight);
            let selects = e.select(low, a[2], a[3]);
            let nibble = e.and_c(l, 7);
            let shift = e.shl_c(nibble, 2);
            let pick = e.lshr(selects, shift);
            let pick = e.and_c(pick, 15);
            let row = e.and_c(l, !15);
            let sixteen = e.u32(16);
            let row = if cross { e.bin(BinOp::Xor, row, sixteen) } else { row };
            let source = e.or(row, pick);
            let yes = e.bool(true);
            let ok = source_ok(e, yes, a[4], source, fetch_inactive);
            let x = read(e, a[1], source);
            let otherwise = if bound_ctrl { e.u32(0) } else { a[0] };
            one(e.select(ok, x, otherwise))
        }
        WaveOp::Gather => {
            let source = e.lshr_c(a[0], 2);
            let source = e.and_c(source, 31);
            let yes = e.bool(true);
            let ok = source_ok(e, yes, a[2], source, false);
            let x = read(e, a[1], source);
            let zero = e.u32(0);
            one(e.select(ok, x, zero))
        }
        WaveOp::Scatter => Err(Error::unsupported("ds_permute")),
        WaveOp::CountBelowLow | WaveOp::CountBelowHigh => {
            let low = op == WaveOp::CountBelowLow;
            let l = hw_lane(e);
            let below = {
                let one = e.u32(1);
                let bit = e.shl(one, l);
                let mask = e.add_c(bit, u32::MAX);
                let m = e.and(a[0], mask);
                e.op(ops::COUNTBITS, Some(e.t.i32), e.t.i32, &[e.t.i32], &[m])
            };
            let counted = if e.target.wave32 {
                if low { below } else { e.u32(0) }
            } else {
                let all = e.op(ops::COUNTBITS, Some(e.t.i32), e.t.i32, &[e.t.i32], &[a[0]]);
                let h = half(e);
                let zero = e.u32(0);
                if low { e.select(h, all, below) } else { e.select(h, below, zero) }
            };
            one(e.add(counted, a[1]))
        }
        WaveOp::LaneIndex => one(console_lane(e)),
    }
}

/// `x` as the lanes where `active` holds compute it (selects on `active` taken), lowered again where that differs,
/// and whether it does.
fn agreed_value(e: &mut Emitter, x: Value, active: Value, done: &mut std::collections::HashMap<Value, (Lowered, bool)>) -> Result<(Lowered, bool), Error> {
    if e.uniform[x.0 as usize] {
        return Ok((e.values[x.0 as usize].clone(), false));
    }
    if let Some(r) = done.get(&x) {
        return Ok(r.clone());
    }
    let r = if e.f.op(x) == crate::ir::Op::Select {
        let y = crate::ir::chosen(e.f, x, active).ok_or_else(|| Error::Internal("agreed select".into()))?;
        let (r, _) = agreed_value(e, y, active, done)?;
        (r, true)
    } else {
        let mut changed = Vec::new();
        for &y in e.f.args(x) {
            if y.0 == u32::MAX {
                continue;
            }
            let (r, differs) = agreed_value(e, y, active, done)?;
            if differs {
                changed.push((y, r));
            }
        }
        if changed.is_empty() {
            (e.values[x.0 as usize].clone(), false)
        } else {
            let saved: Vec<(Value, Lowered)> = changed.into_iter().map(|(y, r)| (y, std::mem::replace(&mut e.values[y.0 as usize], r))).collect();
            let own = std::mem::replace(&mut e.values[x.0 as usize], Lowered::Missing);
            let lowered = super::flow::lower(e, x);
            let r = std::mem::replace(&mut e.values[x.0 as usize], own);
            for (y, old) in saved {
                e.values[y.0 as usize] = old;
            }
            lowered?;
            (r, true)
        }
    };
    done.insert(x, r.clone());
    Ok(r)
}

/// `x` in the first lane of this wave where `active` holds (lane 0 when none does).
pub(super) fn first_active(e: &mut Emitter, x: V, active: V) -> V {
    if e.constant_of(active) == Some(1) {
        return e.op(ops::WAVE_READ_LANE_FIRST, Some(e.t.i32), e.t.i32, &[e.t.i32], &[x]);
    }
    let b = ballot(e, active);
    let first = e.op(ops::FIRSTBIT_LO, Some(e.t.i32), e.t.i32, &[e.t.i32], &[b]);
    let zero = e.u32(0);
    let none = e.u32(u32::MAX);
    let missing = e.icmp(Pred::Eq, first, none);
    let lane = e.select(missing, zero, first);
    read(e, x, lane)
}

pub fn hw_lane(e: &mut Emitter) -> V {
    e.op(ops::WAVE_GET_LANE_INDEX, None, e.t.i32, &[], &[])
}

/// Whether this thread is in the upper 32 lanes of its console wave (wave64 compute only).
pub fn half(e: &mut Emitter) -> V {
    match (e.target.wave32, e.flat_id) {
        (false, Some(flat)) => {
            let bit = e.lshr_c(flat, 5);
            let bit = e.and_c(bit, 1);
            let zero = e.u32(0);
            e.icmp(Pred::Ne, bit, zero)
        }
        _ => e.bool(false),
    }
}

fn half_base(e: &mut Emitter) -> V {
    let h = half(e);
    let (zero, base) = (e.u32(0), e.u32(32));
    e.select(h, base, zero)
}

pub fn console_lane(e: &mut Emitter) -> V {
    let l = hw_lane(e);
    if e.target.wave32 {
        return l;
    }
    let base = half_base(e);
    e.or(l, base)
}

pub(super) fn ballot(e: &mut Emitter, b: V) -> V {
    let four = e.op(ops::WAVE_ACTIVE_BALLOT, None, e.t.four_i32, &[e.t.i1], &[b]);
    e.extract(four, 0)
}

/// This half's 32 bits as the console's (low, high) mask.
pub(super) fn place(e: &mut Emitter, bits: V) -> (V, V) {
    let zero = e.u32(0);
    if e.target.wave32 {
        return (bits, zero);
    }
    let h = half(e);
    (e.select(h, zero, bits), e.select(h, bits, zero))
}

fn read(e: &mut Emitter, value: V, lane: V) -> V {
    let i32 = e.t.i32;
    e.op(ops::WAVE_READ_LANE_AT, Some(i32), i32, &[i32, i32], &[value, lane])
}

/// Whether the source lane may be read: in range, and active unless inactive lanes are fetched too.
fn source_ok(e: &mut Emitter, valid: V, active: V, source: V, fetch_inactive: bool) -> V {
    if fetch_inactive || e.constant_of(active) == Some(1) {
        return valid;
    }
    let z = e.zext(active, e.t.i32);
    let there = read(e, z, source);
    let zero = e.u32(0);
    let on = e.icmp(Pred::Ne, there, zero);
    e.and(valid, on)
}

fn dpp_source(e: &mut Emitter, control: u16) -> Result<(V, V), Error> {
    let l = hw_lane(e);
    let row = e.and_c(l, !15);
    let within = e.and_c(l, 15);
    let yes = e.bool(true);
    let c = control as u32;
    Ok(match c {
        0x000..=0x0FF => {
            let quad = e.and_c(l, !3);
            let k = e.and_c(l, 3);
            let shift = e.shl_c(k, 1);
            let pattern = e.u32(c);
            let pick = e.lshr(pattern, shift);
            let pick = e.and_c(pick, 3);
            (e.or(quad, pick), yes)
        }
        0x101..=0x10F => {
            let n = c & 15;
            let limit = e.u32(16 - n);
            let valid = e.icmp(Pred::Ult, within, limit);
            (e.add_c(l, n), valid)
        }
        0x111..=0x11F => {
            let n = c & 15;
            let limit = e.u32(n);
            let valid = e.icmp(Pred::Uge, within, limit);
            (e.add_c(l, n.wrapping_neg()), valid)
        }
        0x121..=0x12F => {
            let n = c & 15;
            let moved = e.add_c(within, 16 - n);
            let moved = e.and_c(moved, 15);
            (e.or(row, moved), yes)
        }
        0x140 => {
            let fifteen = e.u32(15);
            let mirrored = e.bin(BinOp::Sub, fifteen, within);
            (e.or(row, mirrored), yes)
        }
        0x141 => {
            let group = e.and_c(l, !7);
            let seven = e.u32(7);
            let k = e.and_c(l, 7);
            let mirrored = e.bin(BinOp::Sub, seven, k);
            (e.or(group, mirrored), yes)
        }
        0x150..=0x15F => (e.add_c(row, c & 15), yes),
        0x160..=0x16F => {
            let x = e.u32(c & 15);
            let flipped = e.bin(BinOp::Xor, within, x);
            (e.or(row, flipped), yes)
        }
        _ => return Err(Error::unsupported(format!("DPP control {c:#x}"))),
    })
}

fn dpp_writes(e: &mut Emitter, dpp: Dpp, active: V) -> Result<V, Error> {
    let (source, valid) = dpp_source(e, dpp.control)?;
    let ok = source_ok(e, valid, active, source, dpp.fetch_inactive);
    let ok = if dpp.bound_ctrl { e.bool(true) } else { ok };
    let lane = console_lane(e);
    let row = e.lshr_c(lane, 4);
    let row = e.and_c(row, 3);
    let bank = e.lshr_c(lane, 2);
    let bank = e.and_c(bank, 3);
    let enabled = |e: &mut Emitter, mask: u8, index: V| {
        if mask & 15 == 15 {
            return e.bool(true);
        }
        let m = e.u32(mask as u32);
        let bit = e.lshr(m, index);
        let bit = e.and_c(bit, 1);
        let zero = e.u32(0);
        e.icmp(Pred::Ne, bit, zero)
    };
    let r = enabled(e, dpp.row_mask, row);
    let b = enabled(e, dpp.bank_mask, bank);
    let both = e.and(r, b);
    Ok(e.and(both, ok))
}

fn swizzle_source(e: &mut Emitter, offset: u16) -> V {
    let l = hw_lane(e);
    let o = offset as u32;
    if o & 0x8000 != 0 {
        let quad = e.and_c(l, !3);
        let k = e.and_c(l, 3);
        let shift = e.shl_c(k, 1);
        let pattern = e.u32(o & 0xFF);
        let pick = e.lshr(pattern, shift);
        let pick = e.and_c(pick, 3);
        return e.or(quad, pick);
    }
    let (and, or, xor) = (o & 31, (o >> 5) & 31, (o >> 10) & 31);
    let x = e.and_c(l, and);
    let orm = e.u32(or);
    let x = e.or(x, orm);
    let xm = e.u32(xor);
    let x = e.bin(BinOp::Xor, x, xm);
    let _ = CastOp::ZExt;
    x
}

/// A wave of one lane: lane 0, every mask its own bit, every read its own value.
fn single(e: &mut Emitter, v: Value, op: WaveOp) -> Result<Lowered, Error> {
    let a = e.args(v)?;
    let one = |x: V| Ok(Lowered::One(x));
    let zero = e.u32(0);
    match op {
        WaveOp::Ballot => {
            let b = e.zext(a[0], e.t.i32);
            Ok(Lowered::Many(vec![b, zero]))
        }
        WaveOp::LaneBit => {
            let bit = e.and_c(a[0], 1);
            one(e.icmp(Pred::Ne, bit, zero))
        }
        WaveOp::Any | WaveOp::QuadAny => one(a[0]),
        WaveOp::Count => one(e.zext(a[0], e.t.i32)),
        WaveOp::FirstTrue => {
            let none = e.u32(u32::MAX);
            one(e.select(a[0], zero, none))
        }
        WaveOp::ReadFirstLane | WaveOp::ReadLane | WaveOp::Dpp8Read { .. } | WaveOp::Swizzle(_) | WaveOp::Gather => one(a[0]),
        WaveOp::DppRead(_) => one(a[0]),
        WaveOp::DppWrites(_) => one(e.bool(true)),
        WaveOp::Permute16 { .. } => one(a[1]),
        WaveOp::WriteLane => {
            let lane = e.and_c(a[2], 63);
            let here = e.icmp(Pred::Eq, lane, zero);
            one(e.select(here, a[1], a[0]))
        }
        WaveOp::Scatter => one(a[1]),
        WaveOp::CountBelowLow | WaveOp::CountBelowHigh => one(a[1]),
        WaveOp::LaneIndex => one(zero),
    }
}
