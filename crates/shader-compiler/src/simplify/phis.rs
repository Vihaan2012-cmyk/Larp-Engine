use super::masks::word;
use crate::cfg::Dominators;
use crate::ir::{Function, NO_BLOCK, Op, Type, Value, WaveOp};

/// Phis that choose one value, and phis of mask words, which become a phi of per-lane booleans
/// inside one ballot.
pub fn run(f: &mut Function, dominators: &Dominators) -> bool {
    let mut forward: Vec<Value> = (0..f.nodes.len() as u32).map(Value).collect();
    let mut changed = false;
    loop {
        let mut round = false;
        for b in 0..f.blocks.len() {
            let phis = f.blocks[b].phis.clone();
            for phi in phis {
                if forward[phi.0 as usize] != phi {
                    continue;
                }
                let args: Vec<Value> = f.args(phi).iter().map(|&a| resolve(&forward, a)).collect();
                let defined: Vec<Value> = args.iter().copied().filter(|&a| f.op(a) != Op::Undef).collect();
                let dominating = |v: Value| {
                    let home = f.node(v).block;
                    home == NO_BLOCK || (home != b as u32 && dominators.dominates(home, b as u32))
                };
                let replacement = trivial(phi, &args)
                    .or_else(|| trivial(phi, &defined).filter(|&v| dominating(v)))
                    .or_else(|| mask(f, b as u32, &args));
                if let Some(r) = replacement {
                    while forward.len() < f.nodes.len() {
                        forward.push(Value(forward.len() as u32));
                    }
                    forward[phi.0 as usize] = r;
                    round = true;
                }
            }
        }
        if !round {
            break;
        }
        changed = true;
    }
    if changed {
        f.map_args(|a| resolve(&forward, a));
        for block in &mut f.blocks {
            block.phis.retain(|p| forward.get(p.0 as usize).is_none_or(|&r| r == *p));
        }
    }
    changed
}

fn resolve(forward: &[Value], mut v: Value) -> Value {
    while let Some(&next) = forward.get(v.0 as usize) {
        if next == v {
            break;
        }
        v = next;
    }
    v
}

/// One value apart from the phi itself and undefined operands.
fn trivial(phi: Value, args: &[Value]) -> Option<Value> {
    let mut same = None;
    for &a in args {
        if a == phi || Some(a) == same {
            continue;
        }
        if same.is_some() {
            return None;
        }
        same = Some(a);
    }
    same
}

/// Every operand a word of a ballot (the same dword): the phi of their booleans, balloted once.
fn mask(f: &mut Function, block: u32, args: &[Value]) -> Option<Value> {
    if args.is_empty() || f.ty(args[0]) != Type::Bits {
        return None;
    }
    let mut dword = None;
    let mut bits = Vec::with_capacity(args.len());
    for &a in args {
        let (k, bit) = word(f, a)?;
        if let (Some(d), Some(k)) = (dword, k)
            && d != k
        {
            return None;
        }
        dword = dword.or(k);
        bits.push(bit);
    }
    let phi = f.add_phi(block, Type::Bool, bits.len());
    for (slot, bit) in bits.into_iter().enumerate() {
        f.set_arg(phi, slot, bit);
    }
    let ballot = f.create(block, Op::Wave(WaveOp::Ballot), Type::Tuple(2), &[phi]);
    let extract = f.create(block, Op::Extract(dword.unwrap_or(0)), Type::Bits, &[ballot]);
    let body = &mut f.blocks[block as usize].body;
    body.splice(0..0, [ballot, extract]);
    Some(extract)
}
