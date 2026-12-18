//! Exec predication that nothing observes: a value only ever used where condition `c` holds (selected by
//! `c`, or written by an access whose lanes are `c`) can read `x` instead of `select(c, x, old)`, since the
//! other lanes' result is thrown away. Lifted programs select every write in an exec region; this drops the
//! selects whose old value no surviving use needs.

use crate::ir::{Function, Op, Terminator, Type, Value};

const UNGUARDED: u32 = u32::MAX;
const UNKNOWN: u32 = u32::MAX - 1;

pub fn run(f: &mut Function) -> bool {
    let n = f.nodes.len();
    let order: Vec<Value> = f.blocks.iter().flat_map(|b| b.phis.iter().chain(b.body.iter()).copied()).collect();
    let mut start = vec![0u32; n + 1];
    for &v in &order {
        for &a in f.args(v) {
            if a.0 != u32::MAX {
                start[a.0 as usize + 1] += 1;
            }
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut flat = vec![(Value(0), 0usize); start[n] as usize];
    for &v in &order {
        for (slot, &a) in f.args(v).iter().enumerate() {
            if a.0 != u32::MAX {
                flat[fill[a.0 as usize] as usize] = (v, slot);
                fill[a.0 as usize] += 1;
            }
        }
    }
    let users = |v: Value| &flat[start[v.0 as usize] as usize..start[v.0 as usize + 1] as usize];
    let mut pinned = vec![false; n];
    for block in &f.blocks {
        if let Terminator::Branch { condition, .. } = block.terminator {
            pinned[condition.0 as usize] = true;
        }
    }
    let mut guard = vec![UNKNOWN; n];
    for &v in order.iter().rev() {
        guard[v.0 as usize] = guard_of(f, v, users(v), &guard, pinned[v.0 as usize]);
    }
    let mut changed = false;
    for &v in &order {
        let c = guard[v.0 as usize];
        if c == UNGUARDED || c == UNKNOWN || matches!(f.op(v), Op::Phi) {
            continue;
        }
        let replace: Vec<(usize, Value)> = f
            .args(v)
            .iter()
            .enumerate()
            .filter_map(|(slot, &a)| (a.0 != u32::MAX && f.op(a) == Op::Select && f.args(a)[0].0 == c && f.ty(a) != Type::Tuple(0)).then(|| (slot, f.args(a)[1])))
            .collect();
        for (slot, x) in replace {
            f.set_arg(v, slot, x);
            changed = true;
        }
    }
    changed
}

/// The condition every use of `v` is masked by, `UNGUARDED` if some use is not.
fn guard_of(f: &Function, v: Value, users: &[(Value, usize)], guard: &[u32], pinned: bool) -> u32 {
    if pinned || users.is_empty() || matches!(f.op(v), Op::Phi) {
        return UNGUARDED;
    }
    let mut common = UNKNOWN;
    for &(user, slot) in users {
        let args = f.args(user);
        let c = match f.op(user) {
            Op::Select if slot == 1 => args[0].0,
            Op::Memory(_) | Op::Image(_) | Op::Export(_) if slot + 1 != args.len() => args[args.len() - 1].0,
            Op::Phi | Op::Memory(_) | Op::Image(_) | Op::Export(_) | Op::Barrier | Op::Message(_) | Op::SetRegister(_) | Op::Machine(_) => UNGUARDED,
            _ => match guard[user.0 as usize] {
                UNKNOWN => UNGUARDED,
                g => g,
            },
        };
        let c = if matches!(f.op(user), Op::Select) && slot != 1 { guarded_select(guard[user.0 as usize]) } else { c };
        if c == UNGUARDED {
            return UNGUARDED;
        }
        if common == UNKNOWN {
            common = c;
        } else if common != c {
            return UNGUARDED;
        }
    }
    common
}

/// A select's condition or else-arm inherits the select's own guard.
fn guarded_select(g: u32) -> u32 {
    if g == UNKNOWN { UNGUARDED } else { g }
}
