//! Scalars spilled into vector lanes (`v_writelane`) and read back (`v_readlane`), through control flow:
//! each read becomes the scalar written, joined by new phis where the spill register was.

use std::collections::{HashMap, HashSet};

use crate::ir::{Function, Op, Type, Value, WaveOp};

pub fn run(f: &mut Function) -> bool {
    let mask = if f.wave32 { 31 } else { 63 };
    let mut built: HashMap<(Value, u32), Value> = HashMap::new();
    let mut replace: HashMap<Value, Value> = HashMap::new();
    let reads: Vec<Value> = f.blocks.iter().flat_map(|b| b.body.iter().copied()).filter(|&v| f.op(v) == Op::Wave(WaveOp::ReadLane)).collect();
    for v in reads {
        let (source, lane) = (f.args(v)[0], f.args(v)[1]);
        let Op::Const(lane) = f.op(lane) else { continue };
        let lane = lane & mask;
        if matches!(f.op(source), Op::Wave(WaveOp::WriteLane) | Op::Phi) && resolvable(f, source, lane, mask, &mut HashSet::new()) {
            let r = build(f, source, lane, mask, &mut built);
            replace.insert(v, r);
        }
    }
    if replace.is_empty() {
        return false;
    }
    f.map_args(|a| replace.get(&a).copied().unwrap_or(a));
    true
}

fn resolvable(f: &Function, v: Value, lane: u32, mask: u32, seen: &mut HashSet<Value>) -> bool {
    match f.op(v) {
        Op::Wave(WaveOp::WriteLane) => match f.op(f.args(v)[2]) {
            Op::Const(at) if at & mask == lane => true,
            Op::Const(_) => resolvable(f, f.args(v)[0], lane, mask, seen),
            _ => false,
        },
        Op::Phi => !seen.insert(v) || f.args(v).iter().all(|&a| a.0 != u32::MAX && resolvable(f, a, lane, mask, seen)),
        Op::Undef | Op::Const(_) => true,
        _ => false,
    }
}

fn build(f: &mut Function, v: Value, lane: u32, mask: u32, built: &mut HashMap<(Value, u32), Value>) -> Value {
    if let Some(&r) = built.get(&(v, lane)) {
        return r;
    }
    match f.op(v) {
        Op::Wave(WaveOp::WriteLane) => {
            let (old, written, at) = (f.args(v)[0], f.args(v)[1], f.args(v)[2]);
            let r = match f.op(at) {
                Op::Const(c) if c & mask == lane => written,
                _ => build(f, old, lane, mask, built),
            };
            built.insert((v, lane), r);
            r
        }
        Op::Phi => {
            let block = f.node(v).block;
            let args = f.args(v).to_vec();
            let phi = f.add_phi(block, Type::Bits, args.len());
            built.insert((v, lane), phi);
            for (i, a) in args.into_iter().enumerate() {
                let r = build(f, a, lane, mask, built);
                f.set_arg(phi, i, r);
            }
            phi
        }
        _ => v,
    }
}
