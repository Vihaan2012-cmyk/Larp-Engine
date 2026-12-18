//! Cross-lane operations over the console wave: lanes outside `mask` are not running.

use crate::ir::{Op, Value, WaveOp};

use super::{Run, each};

pub fn run(r: &mut Run, v: Value, op: WaveOp, mask: u64) {
    let a = r.f.args(v).to_vec();
    let n = r.lanes;
    let on = |r: &Run, x: Value, l: usize| r.get(x, 0, l) != 0;
    let gathered = |r: &Run, x: Value| each(mask).filter(|&l| on(r, x, l)).fold(0u64, |m, l| m | 1 << l);
    let undefined_any = |r: &Run, x: Value| each(mask).any(|l| r.undefined(x, 0, l));
    match op {
        WaveOp::Ballot | WaveOp::Any | WaveOp::Count | WaveOp::FirstTrue => {
            let bits = gathered(r, a[0]);
            let u = undefined_any(r, a[0]);
            let placed = if r.half == Some(true) { bits << 32 } else { bits };
            let first = if bits == 0 { u32::MAX } else { r.console_lane(bits.trailing_zeros() as usize) as u32 };
            for l in each(mask) {
                match op {
                    WaveOp::Ballot => {
                        r.set(v, 0, l, placed as u32, u);
                        r.set(v, 1, l, (placed >> 32) as u32, u);
                    }
                    WaveOp::Any => r.set(v, 0, l, (bits != 0) as u32, u),
                    WaveOp::Count => r.set(v, 0, l, bits.count_ones(), u),
                    _ => r.set(v, 0, l, first, u),
                }
            }
        }
        WaveOp::LaneBit => {
            for l in each(mask) {
                let k = if r.console_lane(l) < 32 { 0 } else { 1 };
                let (word, u) = (r.get(a[k], 0, l), r.undefined(a[k], 0, l));
                r.set(v, 0, l, (word >> (l & 31)) & 1, u);
            }
        }
        WaveOp::QuadAny => {
            for l in each(mask) {
                let quad = mask & (0xF << (l & !3));
                let any = each(quad).any(|q| on(r, a[0], q));
                let u = each(quad).any(|q| r.undefined(a[0], 0, q));
                r.set(v, 0, l, any as u32, u);
            }
        }
        WaveOp::ReadFirstLane => {
            let active = gathered(r, a[1]);
            let src = if active == 0 { 0 } else { active.trailing_zeros() as usize };
            let (x, u) = (r.get(a[0], 0, src), r.undefined(a[0], 0, src) || undefined_any(r, a[1]));
            each(mask).for_each(|l| r.set(v, 0, l, x, u));
        }
        WaveOp::ReadLane => {
            for l in each(mask) {
                let lane = r.get(a[1], 0, l) as usize;
                let src = lane & (n - 1);
                let gone = r.live >> src & 1 == 0 || (r.half.is_none() && lane & 63 >= n);
                let (x, u) = (r.get(a[0], 0, src), r.undefined(a[0], 0, src) || r.undefined(a[1], 0, l) || gone);
                r.set(v, 0, l, x, u);
            }
        }
        WaveOp::WriteLane => {
            for l in each(mask) {
                let here = r.get(a[2], 0, l) as usize & if r.half.is_some() { 63 } else { n - 1 } == r.console_lane(l);
                let pick = if here { a[1] } else { a[0] };
                let (x, u) = (r.get(pick, 0, l), r.undefined(pick, 0, l) || r.undefined(a[2], 0, l));
                r.set(v, 0, l, x, u);
            }
        }
        WaveOp::DppRead(dpp) => {
            let active = gathered(r, a[1]);
            read(r, v, a[0], mask, |l| {
                let (src, valid) = dpp_source(dpp.control, l);
                (src, valid && (dpp.fetch_inactive || active >> src & 1 != 0))
            });
        }
        WaveOp::DppWrites(dpp) => {
            let active = gathered(r, a[0]);
            for l in each(mask) {
                let ok = dpp.bound_ctrl || {
                    let (src, valid) = dpp_source(dpp.control, l);
                    valid && (dpp.fetch_inactive || active >> src & 1 != 0)
                };
                let cl = r.console_lane(l);
                let (row, bank) = ((cl >> 4) & 3, (cl >> 2) & 3);
                let writes = ok && dpp.row_mask >> row & 1 != 0 && dpp.bank_mask >> bank & 1 != 0;
                r.set(v, 0, l, writes as u32, false);
            }
        }
        WaveOp::Dpp8Read { lanes, fetch_inactive } => {
            let active = gathered(r, a[1]);
            read(r, v, a[0], mask, |l| {
                let src = (l & !7) | ((lanes >> (3 * (l & 7))) & 7) as usize;
                (src, fetch_inactive || active >> src & 1 != 0)
            });
        }
        WaveOp::Swizzle(offset) => {
            let active = gathered(r, a[1]);
            read(r, v, a[0], mask, |l| {
                let o = offset as usize;
                let src = if o & 0x8000 != 0 {
                    (l & !3) | ((o >> (2 * (l & 3))) & 3)
                } else {
                    (l & 32) | ((((l & 31) & (o & 31)) | ((o >> 5) & 31)) ^ ((o >> 10) & 31))
                };
                (src, active >> src & 1 != 0)
            });
        }
        WaveOp::Permute16 { cross, fetch_inactive, bound_ctrl } => {
            let active = gathered(r, a[4]);
            for l in each(mask) {
                let selects = if l & 15 < 8 { r.get(a[2], 0, l) } else { r.get(a[3], 0, l) };
                let pick = ((selects >> (4 * (l & 7))) & 15) as usize;
                let row = if cross { (l & !15) ^ 16 } else { l & !15 };
                let src = (row | pick) & (n - 1);
                let ok = fetch_inactive || active >> src & 1 != 0;
                let (x, u) = if ok {
                    (r.get(a[1], 0, src), r.undefined(a[1], 0, src))
                } else if bound_ctrl {
                    (0, false)
                } else {
                    (r.get(a[0], 0, l), r.undefined(a[0], 0, l))
                };
                r.set(v, 0, l, x, u);
            }
        }
        WaveOp::Gather => {
            let active = gathered(r, a[2]);
            let sources: Vec<usize> = (0..n).map(|l| (r.get(a[0], 0, l) >> 2) as usize & (n - 1)).collect();
            read(r, v, a[1], mask, |l| (sources[l], active >> sources[l] & 1 != 0));
        }
        WaveOp::Scatter => {
            let active = gathered(r, a[2]);
            let mut out = vec![(0u32, false); n];
            for l in each(active) {
                let to = (r.get(a[0], 0, l) >> 2) as usize & (n - 1);
                out[to] = (r.get(a[1], 0, l), r.undefined(a[1], 0, l));
            }
            each(mask).for_each(|l| r.set(v, 0, l, out[l].0, out[l].1));
        }
        WaveOp::CountBelowLow | WaveOp::CountBelowHigh => {
            for l in each(mask) {
                let m = r.get(a[0], 0, l);
                let below = |k: usize| (m & ((1u64 << k) - 1) as u32).count_ones();
                let cl = r.console_lane(l);
                let count = match (op, cl < 32) {
                    (WaveOp::CountBelowLow, true) => below(cl),
                    (WaveOp::CountBelowLow, false) => m.count_ones(),
                    (_, true) => 0,
                    (_, false) => below(cl - 32),
                };
                let u = r.undefined(a[0], 0, l) || r.undefined(a[1], 0, l);
                r.set(v, 0, l, count.wrapping_add(r.get(a[1], 0, l)), u);
            }
        }
        WaveOp::LaneIndex => each(mask).for_each(|l| {
            let cl = r.console_lane(l) as u32;
            r.set(v, 0, l, cl, false)
        }),
    }
}

/// Each lane reads `x` from the lane `source` names, or 0 where that read is not allowed.
fn read(r: &mut Run, v: Value, x: Value, mask: u64, source: impl Fn(usize) -> (usize, bool)) {
    let n = r.lanes;
    let picks: Vec<(u32, bool)> = each(mask)
        .map(|l| match source(l) {
            (src, true) if src < n => (r.get(x, 0, src), r.undefined(x, 0, src) || r.live >> src & 1 == 0),
            _ => (0, false),
        })
        .collect();
    for (l, (value, u)) in each(mask).zip(picks) {
        r.set(v, 0, l, value, u);
    }
}

/// The lane a DPP16 control reads from, and whether that read is in range.
fn dpp_source(control: u16, l: usize) -> (usize, bool) {
    let c = control as usize;
    let (row, within) = (l & !15, l & 15);
    match c {
        0x000..=0x0FF => ((l & !3) | ((c >> (2 * (l & 3))) & 3), true),
        0x101..=0x10F => (l + (c & 15), within < 16 - (c & 15)),
        0x111..=0x11F => (l.wrapping_sub(c & 15), within >= c & 15),
        0x121..=0x12F => (row | ((within + 16 - (c & 15)) & 15), true),
        0x140 => (row | (15 - within), true),
        0x141 => ((l & !7) | (7 - (l & 7)), true),
        0x150..=0x15F => (row | (c & 15), true),
        0x160..=0x16F => (row | (within ^ (c & 15)), true),
        _ => (l, false),
    }
}

/// Settles a trade both halves of a console wave wait at (or the low half alone, when the high half has no
/// threads): each gets the whole wave's answer, as the compiled program's exchange gives it.
pub fn trade<'a>(low: &mut Run<'a>, high: Option<&mut Run<'a>>) {
    let (v, low_mask) = low.trade.expect("waiting at a trade");
    let high_mask = high.as_ref().map_or(0, |h| h.trade.expect("waiting at a trade").1);
    let f = low.f;
    let Op::Wave(op) = f.op(v) else {
        let mut halves = [Some(low), high];
        for r in halves.iter_mut().flatten() {
            r.trade = None;
            r.met = Some(v);
        }
        return;
    };
    let a = f.args(v).to_vec();
    let mask = low_mask | high_mask << 32;
    let runs: [Option<&Run>; 2] = [Some(&*low), high.as_deref()];
    let at = |x: Value, l: usize| runs[l / 32].map_or((0, false), |r| (r.get(x, 0, l % 32), r.undefined(x, 0, l % 32)));
    let gathered = |x: Value| each(mask).filter(|&l| at(x, l).0 != 0).fold(0u64, |m, l| m | 1 << l);
    let undefined_any = |x: Value| each(mask).any(|l| at(x, l).1);
    let mut out: Vec<(usize, Vec<(u32, bool)>)> = Vec::new();
    match op {
        WaveOp::Ballot | WaveOp::Any | WaveOp::Count | WaveOp::FirstTrue => {
            let bits = gathered(a[0]);
            let u = undefined_any(a[0]);
            let r = match op {
                WaveOp::Ballot => vec![(bits as u32, u), ((bits >> 32) as u32, u)],
                WaveOp::Any => vec![((bits != 0) as u32, u)],
                WaveOp::Count => vec![(bits.count_ones(), u)],
                _ => vec![(if bits == 0 { u32::MAX } else { bits.trailing_zeros() }, u)],
            };
            out.extend(each(mask).map(|l| (l, r.clone())));
        }
        WaveOp::ReadFirstLane => {
            let active = gathered(a[1]);
            let src = if active == 0 { 0 } else { active.trailing_zeros() as usize };
            let (x, u) = at(a[0], src);
            let u = u || undefined_any(a[1]);
            out.extend(each(mask).map(|l| (l, vec![(x, u)])));
        }
        WaveOp::ReadLane => {
            for l in each(mask) {
                let (lane, lu) = at(a[1], l);
                let (x, u) = at(a[0], lane as usize & 63);
                out.push((l, vec![(x, u || lu)]));
            }
        }
        WaveOp::Gather => {
            let active = gathered(a[2]);
            for l in each(mask) {
                let src = (at(a[0], l).0 >> 2) as usize & 63;
                let r = if active >> src & 1 != 0 { at(a[1], src) } else { (0, false) };
                out.push((l, vec![r]));
            }
        }
        _ => unreachable!("not a trading operation"),
    }
    let mut halves = [Some(low), high];
    for (l, values) in out {
        if let Some(r) = halves[l / 32].as_deref_mut() {
            for (k, (x, u)) in values.into_iter().enumerate() {
                r.set(v, k, l % 32, x, u);
            }
        }
    }
    for r in halves.iter_mut().flatten() {
        r.traded();
    }
}
