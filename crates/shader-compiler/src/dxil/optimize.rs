//! Clean-up before writing: dead instructions go, identical pure ones merge (dominator-scoped value
//! numbering), casts of casts fold, phis with one incoming value disappear, and unused declarations and
//! constants are dropped from the module.

use std::collections::HashMap as StdMap;

type HashMap<K, V> = StdMap<K, V, std::hash::BuildHasherDefault<crate::ir::FxHasher>>;

use super::function::{Body, CastOp, Inst};
use super::module::{Attrs, GlobalKind, Module, Value};

pub static PASS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

pub fn optimize(m: &mut Module) {
    let t = std::time::Instant::now();
    let (twins, resret) = float_overloads(m);
    let mut bodies = std::mem::take(&mut m.bodies);
    for body in &mut bodies {
        retype_loads(body, &twins, resret);
    }
    PASS[4].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    let pure = pure_functions(m);
    let speculatable = speculatable_functions(m, &pure);
    for body in &mut bodies {
        while thread(body) | flatten(body, &speculatable) {}
    }
    for body in &mut bodies {
        for _ in 0..4 {
            let t = std::time::Instant::now();
            hoist(body, &pure);
            PASS[0].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            let t = std::time::Instant::now();
            let merged = number(body, &pure);
            PASS[1].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            let t = std::time::Instant::now();
            let folded = fold(body);
            PASS[2].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            let t = std::time::Instant::now();
            let removed = dead(body, &pure);
            PASS[3].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            if !(merged || folded || removed) {
                break;
            }
        }
    }
    m.bodies = bodies;
}

/// Calls without side effects whose result depends only on their operands.
fn pure_functions(m: &Module) -> Vec<bool> {
    m.globals
        .iter()
        .map(|g| match g.kind {
            GlobalKind::Function { attrs, .. } => {
                attrs.0 & Attrs::READNONE.0 != 0 || g.name.starts_with("dx.op.cbufferLoadLegacy")
            }
            _ => false,
        })
        .collect()
}

/// Calls that may run where the program would have skipped them: pure ones, and reads that cannot fault
/// (out-of-range buffer reads return 0) and depend on no other lane.
fn speculatable_functions(m: &Module, pure: &[bool]) -> Vec<bool> {
    const READS: [&str; 4] = ["dx.op.rawBufferLoad", "dx.op.cbufferLoadLegacy", "dx.op.createHandleFromHeap", "dx.op.annotateHandle"];
    m.globals.iter().zip(pure).map(|(g, &p)| p || READS.iter().any(|r| g.name.starts_with(r))).collect()
}

/// Instructions both sides of a small branch may hold for it to become straight-line code.
const FLATTEN_LIMIT: usize = 40;

fn speculatable(inst: &Inst, calls: &[bool]) -> bool {
    match inst {
        Inst::Binary { .. } | Inst::Cast { .. } | Inst::Compare { .. } | Inst::Select { .. } | Inst::ExtractValue { .. } | Inst::Gep { .. } | Inst::Load { .. } => true,
        Inst::Call { function, .. } => calls[*function as usize],
        _ => false,
    }
}

/// If-conversion: a branch to small blocks without side effects that meet again at one block becomes
/// straight-line code, the meeting block's phis selects on the branch's condition. Fewer blocks make the
/// driver's compile much faster; the lanes pay a few instructions of the side they did not take.
fn flatten(body: &mut Body, calls: &[bool]) -> bool {
    let n = body.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (b, block) in body.blocks.iter().enumerate() {
        if let Some(&last) = block.last() {
            for s in successors(&body.insts[last as usize]) {
                preds[s as usize].push(b as u32);
            }
        }
    }
    let jump_of = |body: &Body, b: u32| match body.blocks[b as usize].last().map(|&i| &body.insts[i as usize]) {
        Some(Inst::Br { target }) => Some(*target),
        _ => None,
    };
    let simple = |body: &Body, b: u32, a: u32| {
        b != 0
            && preds[b as usize] == [a]
            && body.blocks[b as usize].iter().rev().skip(1).all(|&i| speculatable(&body.insts[i as usize], calls) && !matches!(body.insts[i as usize], Inst::Phi { .. }))
    };
    let size = |body: &Body, b: u32| body.blocks[b as usize].len().saturating_sub(1);
    let mut dead = vec![false; n];
    let mut changed = false;
    for a in 0..n as u32 {
        if dead[a as usize] {
            continue;
        }
        let Some(&term) = body.blocks[a as usize].last() else { continue };
        let Inst::CondBr { cond, then, otherwise } = body.insts[term as usize].clone() else { continue };
        if then == otherwise || dead[then as usize] || dead[otherwise as usize] {
            continue;
        }
        // (blocks moved into `a`, the meeting block, then-value source, otherwise-value source)
        let plan = if simple(body, then, a) && simple(body, otherwise, a) && jump_of(body, then).is_some() && jump_of(body, then) == jump_of(body, otherwise) {
            (vec![then, otherwise], jump_of(body, then).unwrap(), then, otherwise)
        } else if simple(body, then, a) && jump_of(body, then) == Some(otherwise) {
            (vec![then], otherwise, then, a)
        } else if simple(body, otherwise, a) && jump_of(body, otherwise) == Some(then) {
            (vec![otherwise], then, a, otherwise)
        } else {
            continue;
        };
        let (moved, join, from_then, from_else) = plan;
        if moved.iter().map(|&b| size(body, b)).sum::<usize>() > FLATTEN_LIMIT || moved.contains(&join) || join == a {
            continue;
        }
        let mut code: Vec<u32> = Vec::new();
        for &b in &moved {
            let block = &body.blocks[b as usize];
            code.extend_from_slice(&block[..block.len() - 1]);
        }
        let phis: Vec<u32> = body.blocks[join as usize].iter().copied().take_while(|&i| matches!(body.insts[i as usize], Inst::Phi { .. })).collect();
        let mut selects = Vec::new();
        for p in phis {
            let Inst::Phi { incoming, .. } = &body.insts[p as usize] else { unreachable!() };
            let pick = |from: u32| incoming.iter().find(|(_, b)| *b == from).map(|(v, _)| *v);
            let (Some(x), Some(y)) = (pick(from_then), pick(from_else)) else { continue };
            let s = body.insts.len() as u32;
            body.insts.push(Inst::Select { cond, then: x, otherwise: y });
            body.types.push(body.types[p as usize]);
            body.tags.push(0);
            selects.push(s);
            let Inst::Phi { incoming, .. } = &mut body.insts[p as usize] else { unreachable!() };
            incoming.retain(|(_, b)| *b != from_then && *b != from_else);
            incoming.push((Value::Inst(s), a));
        }
        let br = body.insts.len() as u32;
        body.insts.push(Inst::Br { target: join });
        body.types.push(None);
        body.tags.push(0);
        let block = &mut body.blocks[a as usize];
        block.pop();
        block.extend(code);
        block.extend(selects);
        block.push(br);
        for &b in &moved {
            dead[b as usize] = true;
            body.blocks[b as usize].clear();
        }
        changed = true;
    }
    if changed {
        compact(body, &dead);
    }
    changed
}

/// Jump threading: a block that only jumps on, reached from one block, is skipped (its predecessor branches
/// straight to its target, whose phis now name the predecessor).
fn thread(body: &mut Body) -> bool {
    let n = body.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (b, block) in body.blocks.iter().enumerate() {
        if let Some(&last) = block.last() {
            for s in successors(&body.insts[last as usize]) {
                preds[s as usize].push(b as u32);
            }
        }
    }
    let mut dead = vec![false; n];
    let mut changed = false;
    for e in 1..n {
        let [only] = *body.blocks[e].as_slice() else { continue };
        let Inst::Br { target } = body.insts[only as usize] else { continue };
        let [p] = preds[e].as_slice() else { continue };
        let p = *p;
        if target as usize == e || dead[p as usize] || p as usize == e {
            continue;
        }
        let Some(&term) = body.blocks[p as usize].last() else { continue };
        if successors(&body.insts[term as usize]).contains(&target) {
            continue;
        }
        match &mut body.insts[term as usize] {
            Inst::Br { target: t } => *t = target,
            Inst::CondBr { then, otherwise, .. } => {
                for x in [then, otherwise] {
                    if *x == e as u32 {
                        *x = target;
                    }
                }
            }
            Inst::Switch { default, cases, .. } => {
                if *default == e as u32 {
                    *default = target;
                }
                cases.iter_mut().filter(|(_, b)| *b == e as u32).for_each(|(_, b)| *b = target);
            }
            _ => continue,
        }
        for &i in &body.blocks[target as usize] {
            match &mut body.insts[i as usize] {
                Inst::Phi { incoming, .. } => incoming.iter_mut().filter(|(_, b)| *b == e as u32).for_each(|(_, b)| *b = p),
                _ => break,
            }
        }
        preds[target as usize].iter_mut().filter(|x| **x == e as u32).for_each(|x| *x = p);
        dead[e] = true;
        body.blocks[e].clear();
        changed = true;
    }
    if changed {
        compact(body, &dead);
    }
    changed
}

/// Drops the dead blocks and renumbers the branches and phis that name blocks.
fn compact(body: &mut Body, dead: &[bool]) {
    let mut new_index = vec![u32::MAX; dead.len()];
    let mut next = 0u32;
    for (b, &d) in dead.iter().enumerate() {
        if !d {
            new_index[b] = next;
            next += 1;
        }
    }
    let blocks: Vec<Vec<u32>> = std::mem::take(&mut body.blocks).into_iter().enumerate().filter(|(b, _)| !dead[*b]).map(|(_, x)| x).collect();
    for &i in blocks.iter().flatten() {
        match &mut body.insts[i as usize] {
            Inst::Br { target } => *target = new_index[*target as usize],
            Inst::CondBr { then, otherwise, .. } => {
                *then = new_index[*then as usize];
                *otherwise = new_index[*otherwise as usize];
            }
            Inst::Switch { default, cases, .. } => {
                *default = new_index[*default as usize];
                cases.iter_mut().for_each(|(_, b)| *b = new_index[*b as usize]);
            }
            Inst::Phi { incoming, .. } => incoming.iter_mut().for_each(|(_, b)| *b = new_index[*b as usize]),
            _ => {}
        }
    }
    body.blocks = blocks;
}

fn is_pure(inst: &Inst, pure: &[bool]) -> bool {
    match inst {
        Inst::Binary { .. } | Inst::Cast { .. } | Inst::Compare { .. } | Inst::Select { .. } | Inst::ExtractValue { .. } | Inst::Gep { .. } | Inst::Phi { .. } => true,
        Inst::Call { function, .. } => pure[*function as usize],
        _ => false,
    }
}

pub(super) fn operands_of(inst: &mut Inst) -> Vec<&mut Value> {
    operands(inst)
}

fn operands(inst: &mut Inst) -> Vec<&mut Value> {
    match inst {
        Inst::Binary { lhs, rhs, .. } | Inst::Compare { lhs, rhs, .. } => vec![lhs, rhs],
        Inst::Cast { value, .. } => vec![value],
        Inst::Select { cond, then, otherwise } => vec![cond, then, otherwise],
        Inst::ExtractValue { aggregate, .. } => vec![aggregate],
        Inst::Call { args, .. } => args.iter_mut().collect(),
        Inst::Phi { incoming, .. } => incoming.iter_mut().map(|(v, _)| v).collect(),
        Inst::Load { ptr, .. } => vec![ptr],
        Inst::Store { ptr, value, .. } => vec![ptr, value],
        Inst::Gep { ptr, indices, .. } => std::iter::once(ptr).chain(indices.iter_mut()).collect(),
        Inst::AtomicRmw { ptr, value, .. } => vec![ptr, value],
        Inst::CmpXchg { ptr, compare, new } => vec![ptr, compare, new],
        Inst::CondBr { cond, .. } => vec![cond],
        Inst::Switch { value, cases, .. } => std::iter::once(value).chain(cases.iter_mut().map(|(c, _)| c)).collect(),
        Inst::Ret { value: Some(v) } => vec![v],
        Inst::Br { .. } | Inst::Ret { value: None } | Inst::Unreachable => vec![],
    }
}

/// Calls `f` with each value the instruction reads (without copying it).
fn each_operand(inst: &Inst, mut f: impl FnMut(Value)) {
    match inst {
        Inst::Binary { lhs, rhs, .. } | Inst::Compare { lhs, rhs, .. } => {
            f(*lhs);
            f(*rhs);
        }
        Inst::Cast { value, .. } => f(*value),
        Inst::Select { cond, then, otherwise } => {
            f(*cond);
            f(*then);
            f(*otherwise);
        }
        Inst::ExtractValue { aggregate, .. } => f(*aggregate),
        Inst::Call { args, .. } => args.iter().for_each(|&a| f(a)),
        Inst::Phi { incoming, .. } => incoming.iter().for_each(|&(v, _)| f(v)),
        Inst::Load { ptr, .. } => f(*ptr),
        Inst::Store { ptr, value, .. } | Inst::AtomicRmw { ptr, value, .. } => {
            f(*ptr);
            f(*value);
        }
        Inst::Gep { ptr, indices, .. } => {
            f(*ptr);
            indices.iter().for_each(|&i| f(i));
        }
        Inst::CmpXchg { ptr, compare, new } => {
            f(*ptr);
            f(*compare);
            f(*new);
        }
        Inst::CondBr { cond, .. } => f(*cond),
        Inst::Switch { value, cases, .. } => {
            f(*value);
            cases.iter().for_each(|&(c, _)| f(c));
        }
        Inst::Ret { value: Some(v) } => f(*v),
        Inst::Br { .. } | Inst::Ret { value: None } | Inst::Unreachable => {}
    }
}

fn successors(inst: &Inst) -> Vec<u32> {
    match inst {
        Inst::Br { target } => vec![*target],
        Inst::CondBr { then, otherwise, .. } => vec![*then, *otherwise],
        Inst::Switch { default, cases, .. } => std::iter::once(*default).chain(cases.iter().map(|(_, b)| *b)).collect(),
        _ => vec![],
    }
}

fn replace_all(body: &mut Body, map: &HashMap<u32, Value>) {
    if map.is_empty() {
        return;
    }
    let resolve = |mut v: Value| {
        while let Value::Inst(i) = v {
            match map.get(&i) {
                Some(&next) => v = next,
                None => break,
            }
        }
        v
    };
    for &i in body.blocks.iter().flatten() {
        for op in operands(&mut body.insts[i as usize]) {
            *op = resolve(*op);
        }
    }
}

/// Immediate dominators of the blocks (layout order, block 0 the entry).
fn dominators(body: &Body) -> Vec<u32> {
    let n = body.blocks.len();
    let mut succ = vec![Vec::new(); n];
    let mut pred = vec![Vec::new(); n];
    for (b, block) in body.blocks.iter().enumerate() {
        if let Some(&last) = block.last() {
            for s in successors(&body.insts[last as usize]) {
                succ[b].push(s);
                pred[s as usize].push(b as u32);
            }
        }
    }
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack = vec![(0u32, 0usize)];
    seen[0] = true;
    while let Some((b, i)) = stack.pop() {
        if i < succ[b as usize].len() {
            stack.push((b, i + 1));
            let s = succ[b as usize][i];
            if !seen[s as usize] {
                seen[s as usize] = true;
                stack.push((s, 0));
            }
        } else {
            order.push(b);
        }
    }
    order.reverse();
    let mut rank = vec![u32::MAX; n];
    order.iter().enumerate().for_each(|(i, &b)| rank[b as usize] = i as u32);
    let mut idom = vec![u32::MAX; n];
    idom[0] = 0;
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().skip(1) {
            let mut new = u32::MAX;
            for &p in &pred[b as usize] {
                if idom[p as usize] == u32::MAX {
                    continue;
                }
                new = if new == u32::MAX {
                    p
                } else {
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while rank[x as usize] > rank[y as usize] {
                            x = idom[x as usize];
                        }
                        while rank[y as usize] > rank[x as usize] {
                            y = idom[y as usize];
                        }
                    }
                    x
                };
            }
            if new != idom[b as usize] {
                idom[b as usize] = new;
                changed = true;
            }
        }
    }
    idom
}

fn digest(inst: &Inst) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::ir::FxHasher::default();
    inst.hash(&mut h);
    h.finish()
}

/// Merges identical pure instructions where one dominates the other. The table holds instruction indices
/// by hash (compared in full on a match), so nothing is copied.
fn number(body: &mut Body, pure: &[bool]) -> bool {
    let idom = dominators(body);
    let n = body.blocks.len();
    let mut children = vec![Vec::new(); n];
    for b in 1..n {
        if idom[b] != u32::MAX && idom[b] as usize != b {
            children[idom[b] as usize].push(b);
        }
    }
    let mut table: HashMap<u64, Vec<u32>> = HashMap::default();
    let mut map: HashMap<u32, Value> = HashMap::default();
    let mut stack: Vec<(usize, bool, Vec<u64>)> = vec![(0, false, Vec::new())];
    while let Some((b, done, added)) = stack.pop() {
        if done {
            for k in added {
                if let Some(list) = table.get_mut(&k) {
                    list.pop();
                }
            }
            continue;
        }
        let mut added = Vec::new();
        for &i in &body.blocks[b] {
            let inst = &mut body.insts[i as usize];
            for op in operands(inst) {
                while let Value::Inst(x) = *op {
                    match map.get(&x) {
                        Some(&v) => *op = v,
                        None => break,
                    }
                }
            }
            if !is_pure(&body.insts[i as usize], pure) || body.types[i as usize].is_none() {
                continue;
            }
            let k = digest(&body.insts[i as usize]);
            let list = table.entry(k).or_default();
            match list.iter().rev().find(|&&j| body.insts[j as usize] == body.insts[i as usize] && body.types[j as usize] == body.types[i as usize]) {
                Some(&j) => {
                    map.insert(i, Value::Inst(j));
                }
                None => {
                    list.push(i);
                    added.push(k);
                }
            }
        }
        stack.push((b, true, added));
        for &c in &children[b] {
            stack.push((c, false, Vec::new()));
        }
    }
    let merged = !map.is_empty();
    replace_all(body, &map);
    merged
}

/// Casts of casts that cancel, and phis whose incoming values are all one value.
fn fold(body: &mut Body) -> bool {
    let mut map: HashMap<u32, Value> = HashMap::default();
    for &i in body.blocks.iter().flatten() {
        match &body.insts[i as usize] {
            Inst::Cast { op: CastOp::BitCast, value: Value::Inst(x), to } => {
                if let Inst::Cast { op: CastOp::BitCast, value: inner, .. } = &body.insts[*x as usize] {
                    let inner_ty = match inner {
                        Value::Inst(y) => body.types[*y as usize],
                        _ => None,
                    };
                    if inner_ty == Some(*to) {
                        map.insert(i, *inner);
                    }
                }
            }
            Inst::Phi { incoming, .. } => {
                let mut values = incoming.iter().map(|(v, _)| *v).filter(|v| *v != Value::Inst(i));
                if let Some(first) = values.next()
                    && values.all(|v| v == first)
                {
                    map.insert(i, first);
                }
            }
            _ => {}
        }
    }
    let folded = !map.is_empty();
    replace_all(body, &map);
    folded
}

/// Drops pure instructions nothing uses.
fn dead(body: &mut Body, pure: &[bool]) -> bool {
    let mut live = vec![false; body.insts.len()];
    let mut work: Vec<u32> = body.blocks.iter().flatten().copied().filter(|&i| !is_pure(&body.insts[i as usize], pure)).collect();
    while let Some(i) = work.pop() {
        if std::mem::replace(&mut live[i as usize], true) {
            continue;
        }
        each_operand(&body.insts[i as usize], |v| {
            if let Value::Inst(x) = v
                && !live[x as usize]
            {
                work.push(x);
            }
        });
    }
    let mut removed = false;
    for block in &mut body.blocks {
        let before = block.len();
        block.retain(|&i| live[i as usize]);
        removed |= block.len() != before;
    }
    removed
}

/// Moves each pure instruction up to the deepest block where all its operands are available (the
/// earliest place it can run), so copies computed on separate paths meet and merge. Blocks are rebuilt
/// once at the end: moved instructions go before their new block's terminator, in the order met.
fn hoist(body: &mut Body, pure: &[bool]) {
    let idom = dominators(body);
    let n = body.blocks.len();
    let mut depth = vec![u32::MAX; n];
    depth[0] = 0;
    for b in 1..n {
        let mut chain = Vec::new();
        let mut x = b;
        while depth[x] == u32::MAX && idom[x] != u32::MAX && chain.len() <= n {
            chain.push(x);
            x = idom[x] as usize;
        }
        let mut d = if depth[x] == u32::MAX { 0 } else { depth[x] };
        for &c in chain.iter().rev() {
            d += 1;
            depth[c] = d;
        }
    }
    let mut home = vec![0u32; body.insts.len()];
    for (b, block) in body.blocks.iter().enumerate() {
        for &i in block {
            home[i as usize] = b as u32;
        }
    }
    let mut moved = vec![false; body.insts.len()];
    let mut arriving: Vec<Vec<u32>> = vec![Vec::new(); n];
    for b in 1..n {
        if idom[b] == u32::MAX {
            continue;
        }
        for &i in &body.blocks[b] {
            let inst = &body.insts[i as usize];
            if matches!(inst, Inst::Phi { .. }) || inst.terminates() || !is_pure(inst, pure) || body.types[i as usize].is_none() {
                continue;
            }
            let mut target = 0u32;
            each_operand(inst, |v| {
                if let Value::Inst(x) = v {
                    let h = home[x as usize];
                    if depth[h as usize] > depth[target as usize] {
                        target = h;
                    }
                }
            });
            if target as usize == b {
                continue;
            }
            moved[i as usize] = true;
            arriving[target as usize].push(i);
            home[i as usize] = target;
        }
    }
    if arriving.iter().all(Vec::is_empty) {
        return;
    }
    for (b, block) in body.blocks.iter_mut().enumerate() {
        block.retain(|&i| !moved[i as usize]);
        if !arriving[b].is_empty() {
            let at = block.len().saturating_sub(1);
            block.splice(at..at, arriving[b].iter().copied());
        }
    }
}

/// For each i32 raw buffer load declaration, its f32 twin (declared here), and the f32 result type.
fn float_overloads(m: &mut Module) -> (HashMap<u32, u32>, Option<super::types::TypeId>) {
    use super::types::{Type, TypeId};
    let mut twins = HashMap::default();
    let resret = m.types.all().iter().position(|t| matches!(t, Type::Struct { name: Some(n), .. } if n == "dx.types.ResRet.f32")).map(|i| TypeId(i as u32));
    let Some(resret) = resret else { return (twins, None) };
    let found: Vec<(u32, TypeId, Attrs)> = m
        .globals
        .iter()
        .enumerate()
        .filter_map(|(i, g)| match g.kind {
            GlobalKind::Function { ty, attrs, body: None } if g.name == "dx.op.rawBufferLoad.i32" => Some((i as u32, ty, attrs)),
            _ => None,
        })
        .collect();
    for (id, ty, attrs) in found {
        let Type::Function { params, .. } = m.types.of(ty).clone() else { continue };
        let twin = m.declare("dx.op.rawBufferLoad.f32", resret, params, attrs);
        twins.insert(id, twin);
    }
    (twins, Some(resret))
}

/// Raw loads whose every element is only reinterpreted as a float load floats directly.
fn retype_loads(body: &mut Body, twins: &HashMap<u32, u32>, resret: Option<super::types::TypeId>) {
    let Some(resret) = resret else { return };
    if twins.is_empty() {
        return;
    }
    let loads: Vec<u32> = body.blocks.iter().flatten().copied().filter(|&i| matches!(&body.insts[i as usize], Inst::Call { function, .. } if twins.contains_key(function))).collect();
    if loads.is_empty() {
        return;
    }
    let mut users: HashMap<u32, Vec<u32>> = HashMap::default();
    for &i in body.blocks.iter().flatten() {
        each_operand(&body.insts[i as usize], |v| {
            if let Value::Inst(x) = v {
                users.entry(x).or_default().push(i);
            }
        });
    }
    let mut map: HashMap<u32, Value> = HashMap::default();
    for load in loads {
        let Some(extracts) = users.get(&load).cloned() else { continue };
        let mut float_ty = None;
        let only_floats = extracts.iter().all(|&x| {
            matches!(body.insts[x as usize], Inst::ExtractValue { .. })
                && users.get(&x).is_none_or(|u| {
                    u.iter().all(|&c| match body.insts[c as usize] {
                        Inst::Cast { op: CastOp::BitCast, to, .. } => {
                            float_ty = Some(to);
                            true
                        }
                        _ => false,
                    })
                })
        });
        let Some(f32_ty) = float_ty else { continue };
        if !only_floats {
            continue;
        }
        if let Inst::Call { function, .. } = &mut body.insts[load as usize] {
            *function = twins[function];
        }
        body.types[load as usize] = Some(resret);
        for &x in &extracts {
            body.types[x as usize] = Some(f32_ty);
            for &c in users.get(&x).into_iter().flatten() {
                map.insert(c, Value::Inst(x));
            }
        }
    }
    replace_all(body, &map);
}
