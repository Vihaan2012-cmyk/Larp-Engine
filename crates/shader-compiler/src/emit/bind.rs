//! Where each image, sampler and buffer descriptor came from: the console address of its first dword, as IR values
//! built beside the descriptor (through phis, selects and first-lane reads), so the emitter can index the heap.
//! Where a register holds a descriptor on some paths and other data on the rest (register reuse), the
//! paths without one are taken never to reach the image operation.

use std::collections::HashMap;

use crate::ir::{Function, ImageAction, IntOp, Memory, Op, Space, Type, Value, WaveOp};

pub fn addresses(f: &mut Function) -> HashMap<Value, Value> {
    let mut map: HashMap<Value, Option<Value>> = HashMap::new();
    let roots: Vec<Value> = f
        .blocks
        .iter()
        .flat_map(|b| b.body.iter().copied())
        .filter_map(|v| match f.op(v) {
            Op::Image(i) => Some((v, matches!(i.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod))),
            Op::Memory(Memory { space: Space::Buffer | Space::ConstantBuffer, .. }) => Some((v, false)),
            _ => None,
        })
        .flat_map(|(v, samples)| {
            let a = f.args(v);
            let mut r = vec![a[0]];
            if samples {
                r.push(a[8]);
            }
            r
        })
        .collect();
    for r in roots {
        address(f, r, &mut map);
    }
    map.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect()
}

/// Places `op` right after `after` in its block (or among the inputs).
fn after(f: &mut Function, after: Value, op: Op, args: &[Value]) -> Value {
    let block = f.node(after).block;
    let v = f.create(block, op, Type::Bits, args);
    if block == crate::ir::NO_BLOCK {
        f.inputs.push(v);
    } else {
        let body = &mut f.blocks[block as usize].body;
        let at = body.iter().position(|&x| x == after).map_or(0, |p| p + 1);
        body.insert(at, v);
    }
    v
}

fn address(f: &mut Function, v: Value, map: &mut HashMap<Value, Option<Value>>) -> Option<Value> {
    if let Some(&r) = map.get(&v) {
        return r;
    }
    let r = match f.op(v) {
        Op::Extract(k) => {
            let load = f.args(v)[0];
            match f.op(load) {
                Op::Memory(Memory { space: Space::Constant, .. }) => {
                    let (lo, off) = (f.args(load)[0], f.args(load)[2]);
                    let base = after(f, load, Op::Int(IntOp::Add), &[lo, off]);
                    let step = f.constant(4 * k as u32);
                    Some(after(f, base, Op::Int(IntOp::Add), &[base, step]))
                }
                Op::Memory(Memory { space: Space::ConstantBuffer, .. }) => {
                    let (lo, off) = (f.args(load)[0], f.args(load)[4]);
                    let base = after(f, load, Op::Int(IntOp::Add), &[lo, off]);
                    let step = f.constant(4 * k as u32);
                    Some(after(f, base, Op::Int(IntOp::Add), &[base, step]))
                }
                _ => None,
            }
        }
        Op::Phi => {
            let block = f.node(v).block;
            let args = f.args(v).to_vec();
            let phi = f.add_phi(block, Type::Bits, args.len());
            map.insert(v, Some(phi));
            let zero = f.constant(0);
            let mut any = false;
            for (i, a) in args.into_iter().enumerate() {
                let r = if a.0 == u32::MAX { None } else { address(f, a, map) };
                any |= r.is_some();
                f.set_arg(phi, i, r.unwrap_or(zero));
            }
            any.then_some(phi)
        }
        Op::Select => {
            let (c, a, b) = (f.args(v)[0], f.args(v)[1], f.args(v)[2]);
            match (address(f, a, map), address(f, b, map)) {
                (Some(x), Some(y)) => Some(after(f, v, Op::Select, &[c, x, y])),
                (one, other) => one.or(other),
            }
        }
        Op::Wave(WaveOp::ReadFirstLane) => {
            let (x, active) = (f.args(v)[0], f.args(v)[1]);
            address(f, x, map).map(|a| after(f, v, Op::Wave(WaveOp::ReadFirstLane), &[a, active]))
        }
        _ => None,
    };
    map.insert(v, r);
    r
}
