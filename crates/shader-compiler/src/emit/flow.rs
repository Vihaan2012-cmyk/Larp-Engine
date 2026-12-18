use crate::cfg::Analysis;
use crate::dxil::function::Pred;
use crate::dxil::module::Value as V;
use crate::ir::{LogicOp, Op, Terminator, Type, Value};

use super::context::{Emitter, Lowered};
use super::{abi, compare, esgs, float, image, int, memory, mesh, pixel, vertex, wave, Error};

/// A strongly connected region with several entry blocks (irreducible flow): every edge into an entry goes
/// through one dispatch block that switches on which entry was meant, making the region a natural loop.
struct Dispatch {
    block: u32,
    entries: Vec<u32>,
    selector: V,
    /// (entry index, IR phi, dispatch phi)
    phis: Vec<(usize, Value, V)>,
    /// (edge block, entry index, source IR block or `u32::MAX` for the prologue)
    edges: Vec<(u32, usize, u32)>,
}

/// Emits the whole program: a prologue for its inputs, then its blocks in reverse postorder.
pub fn body(e: &mut Emitter, analysis: &Analysis) -> Result<(), Error> {
    let f = e.f;
    let prologue = e.b.new_block();
    e.blocks = vec![u32::MAX; f.blocks.len()];
    for &b in &analysis.rpo {
        e.blocks[b as usize] = e.b.new_block();
    }
    let (group_of, mut groups) = dispatches(e, analysis);
    let mut exit_block = None;
    e.b.start(prologue);
    abi::prologue(e)?;
    if e.lanes > 1 {
        open_lanes(e);
        if let Some(threads) = super::exchange::threads(e) {
            super::exchange::prologue(e, threads);
        }
    }
    for &v in &f.inputs {
        node(e, v)?;
    }
    let to_entry = edge(e, &group_of, &mut groups, 0, u32::MAX);
    let prologue = e.b.current().ok_or_else(|| Error::Internal("prologue ended early".into()))?;
    e.b.br(to_entry);

    e.floats = floats(f);
    let mut ends = vec![u32::MAX; f.blocks.len()];
    let mut phis = Vec::new();
    for &b in &analysis.rpo {
        if let Some(g) = group_of[b as usize]
            && groups[g].entries[0] == b
        {
            open_dispatch(e, &mut groups[g])?;
        }
        let block = &f.blocks[b as usize];
        e.b.start(e.blocks[b as usize]);
        let mut float_phis = Vec::new();
        for &p in &block.phis {
            let float = e.floats[p.0 as usize];
            let ty = if f.ty(p) == Type::Bool { e.t.i1 } else if float { e.t.f32 } else { e.t.i32 };
            let phi = e.b.phi(ty);
            e.values[p.0 as usize] = Lowered::One(phi);
            if float {
                float_phis.push((p, phi));
            }
            match group_of[b as usize] {
                Some(g) => {
                    let d = &groups[g];
                    let (_, _, hv) = *d.phis.iter().find(|(_, q, _)| *q == p).expect("dispatch phi");
                    e.b.set_incoming(phi, vec![(hv, d.block)]);
                }
                None => phis.push((b, p, phi)),
            }
        }
        for (p, phi) in float_phis {
            let bits = e.to_bits(phi);
            e.values[p.0 as usize] = Lowered::One(bits);
        }
        for &v in &block.body {
            node(e, v)?;
        }
        ends[b as usize] = e.b.current().ok_or_else(|| Error::Internal("block ended early".into()))?;
        match block.terminator {
            Terminator::Jump(t) => {
                let target = edge(e, &group_of, &mut groups, t, b);
                if analysis.post_dominators.reaches(b) {
                    e.b.br(target);
                } else {
                    let exit = *exit_block.get_or_insert_with(|| e.b.new_block());
                    let yes = e.bool(true);
                    e.b.cond_br(yes, target, exit);
                }
            }
            Terminator::Branch { condition, taken, fall } => {
                let c = e.get(condition)?;
                let t = edge(e, &group_of, &mut groups, taken, b);
                let fl = edge(e, &group_of, &mut groups, fall, b);
                e.b.cond_br(c, t, fl);
            }
            Terminator::Exit => end(e),
        }
    }
    if let Some(exit) = exit_block {
        e.b.start(exit);
        end(e);
    }
    close_lanes(e);

    for (b, p, phi) in phis {
        let preds = analysis.cfg.predecessors(b);
        let mut incoming = Vec::with_capacity(preds.len() + 1);
        for (slot, &a) in f.args(p).iter().enumerate() {
            let from = match preds.get(slot) {
                Some(&pred) => ends[pred as usize],
                None => prologue,
            };
            if from == u32::MAX {
                continue;
            }
            let x = e.get(a)?;
            incoming.push((if e.floats[p.0 as usize] { e.float_view(x) } else { x }, from));
        }
        e.b.set_incoming(phi, incoming);
    }
    for d in &groups {
        close_dispatch(e, analysis, d)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub struct LaneLoop {
    from: u32,
    head: u32,
    latch: u32,
    round: V,
}

impl LaneLoop {
    /// The round's number (0 for the first console wave's lower half).
    pub fn round(&self) -> V {
        self.round
    }
}

/// Starts the loop over this thread's console lanes: lane `n c + t` in round `c` of a group of `n` threads, so
/// each round's warps are one console half or wave.
fn open_lanes(e: &mut Emitter) {
    let thread = e.flat_id.expect("mesh thread id");
    super::carry::prologue(e, thread);
    let (head, latch) = (e.b.new_block(), e.b.new_block());
    let from = e.b.current().expect("prologue");
    e.b.br(head);
    e.b.start(head);
    let round = e.b.phi(e.t.i32);
    let threads: u32 = e.target.mesh.expect("mesh").threads.iter().product();
    let base = e.shl_c(round, (threads / e.lanes).trailing_zeros());
    e.flat_id = Some(e.or(base, thread));
    e.lane_loop = Some(LaneLoop { from, head, latch, round });
    super::carry::round(e);
}

/// The program's end: the next round of the lane loop, if any.
fn end(e: &mut Emitter) {
    match e.lane_loop {
        Some(l) => e.b.br(l.latch),
        None => e.b.ret(None),
    }
}

fn close_lanes(e: &mut Emitter) {
    let Some(l) = e.lane_loop else { return };
    let done = e.b.new_block();
    e.b.start(l.latch);
    super::carry::latch(e);
    let next = e.add_c(l.round, 1);
    let limit = e.u32(e.lanes);
    let more = e.icmp(Pred::Ult, next, limit);
    e.b.cond_br(more, l.head, done);
    let zero = e.u32(0);
    e.b.set_incoming(l.round, vec![(zero, l.from), (next, l.latch)]);
    e.b.start(done);
    e.b.ret(None);
}

/// Multi-entry regions (nested ones too), and which region each entry block opens.
fn dispatches(e: &mut Emitter, analysis: &Analysis) -> (Vec<Option<usize>>, Vec<Dispatch>) {
    let n = e.f.blocks.len();
    let mut group_of = vec![None; n];
    let mut groups = Vec::new();
    if analysis.loops.irreducible.is_empty() {
        return (group_of, groups);
    }
    let mut position = vec![usize::MAX; n];
    analysis.rpo.iter().enumerate().for_each(|(i, &b)| position[b as usize] = i);
    let mut inside = vec![true; n];
    let mut regions = vec![analysis.rpo.clone()];
    while let Some(region) = regions.pop() {
        let mut member = vec![false; n];
        region.iter().for_each(|&b| member[b as usize] = inside[b as usize]);
        let component = components(analysis, &member);
        let mut by_component: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
        for &b in &region {
            if !member[b as usize] {
                continue;
            }
            let c = component[b as usize];
            by_component.entry(c).or_default();
            let outside = b == 0 || analysis.cfg.predecessors(b).iter().any(|&p| !member[p as usize] || component[p as usize] != c);
            if outside {
                by_component.get_mut(&c).unwrap().push(b);
            }
        }
        for (c, mut entries) in by_component {
            let blocks: Vec<u32> = region.iter().copied().filter(|&b| member[b as usize] && component[b as usize] == c).collect();
            let cyclic = blocks.len() > 1 || blocks.iter().any(|&b| analysis.cfg.successors(b).contains(&b));
            if !cyclic {
                continue;
            }
            entries.sort_by_key(|&b| position[b as usize]);
            if entries.len() >= 2 {
                let g = groups.len();
                entries.iter().for_each(|&b| group_of[b as usize] = Some(g));
                let block = e.b.new_block();
                groups.push(Dispatch { block, entries: entries.clone(), selector: V::Constant(0), phis: Vec::new(), edges: Vec::new() });
            }
            entries.iter().for_each(|&b| inside[b as usize] = false);
            regions.push(blocks);
        }
    }
    (group_of, groups)
}

/// Strongly connected components of the blocks in `member` (Tarjan, iterative).
fn components(analysis: &Analysis, member: &[bool]) -> Vec<u32> {
    let cfg = &analysis.cfg;
    let n = cfg.len();
    let (mut index, mut low, mut on) = (vec![u32::MAX; n], vec![0u32; n], vec![false; n]);
    let mut comp = vec![u32::MAX; n];
    let (mut next, mut count) = (0u32, 0u32);
    let mut stack = Vec::new();
    for root in 0..n as u32 {
        if !member[root as usize] || index[root as usize] != u32::MAX {
            continue;
        }
        let mut work = vec![(root, 0usize)];
        while let Some(&mut (v, ref mut i)) = work.last_mut() {
            if *i == 0 && index[v as usize] == u32::MAX {
                index[v as usize] = next;
                low[v as usize] = next;
                next += 1;
                stack.push(v);
                on[v as usize] = true;
            }
            let succ = cfg.successors(v);
            if *i < succ.len() {
                let w = succ[*i];
                *i += 1;
                if !member[w as usize] {
                    continue;
                }
                if index[w as usize] == u32::MAX {
                    work.push((w, 0));
                } else if on[w as usize] {
                    low[v as usize] = low[v as usize].min(index[w as usize]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent as usize] = low[parent as usize].min(low[v as usize]);
            }
            if low[v as usize] == index[v as usize] {
                while let Some(w) = stack.pop() {
                    on[w as usize] = false;
                    comp[w as usize] = count;
                    if w == v {
                        break;
                    }
                }
                count += 1;
            }
        }
    }
    comp
}

/// The block an edge from `source` to IR block `target` branches to.
fn edge(e: &mut Emitter, group_of: &[Option<usize>], groups: &mut [Dispatch], target: u32, source: u32) -> u32 {
    match group_of[target as usize] {
        None => e.blocks[target as usize],
        Some(g) => {
            let d = &mut groups[g];
            let k = d.entries.iter().position(|&x| x == target).unwrap();
            let via = e.b.new_block();
            d.edges.push((via, k, source));
            via
        }
    }
}

fn open_dispatch(e: &mut Emitter, d: &mut Dispatch) -> Result<(), Error> {
    let f = e.f;
    e.b.start(d.block);
    d.selector = e.b.phi(e.t.i32);
    for (k, &entry) in d.entries.iter().enumerate() {
        for &p in &f.blocks[entry as usize].phis {
            let ty = if f.ty(p) == Type::Bool { e.t.i1 } else if e.floats[p.0 as usize] { e.t.f32 } else { e.t.i32 };
            let hv = e.b.phi(ty);
            d.phis.push((k, p, hv));
        }
    }
    let cases = (1..d.entries.len()).map(|k| (e.u32(k as u32), e.blocks[d.entries[k] as usize])).collect();
    e.b.push(crate::dxil::function::Inst::Switch { value: d.selector, default: e.blocks[d.entries[0] as usize], cases });
    Ok(())
}

fn close_dispatch(e: &mut Emitter, analysis: &Analysis, d: &Dispatch) -> Result<(), Error> {
    let f = e.f;
    let mut selector = Vec::new();
    let mut incoming: Vec<Vec<(V, u32)>> = vec![Vec::new(); d.phis.len()];
    for &(via, k, source) in &d.edges {
        e.b.start(via);
        selector.push((e.u32(k as u32), via));
        for (i, &(owner, p, _)) in d.phis.iter().enumerate() {
            let value = if owner == k {
                let entry = d.entries[k];
                let preds = analysis.cfg.predecessors(entry);
                let slot = if source == u32::MAX { preds.len() } else { preds.iter().position(|&x| x == source).unwrap_or(0) };
                let x = e.get(f.args(p)[slot])?;
                if e.floats[p.0 as usize] { e.float_view(x) } else { x }
            } else if f.ty(p) == Type::Bool {
                e.bool(false)
            } else if e.floats[p.0 as usize] {
                e.f32c(0.0)
            } else {
                e.u32(0)
            };
            incoming[i].push((value, via));
        }
        e.b.br(d.block);
    }
    e.b.set_incoming(d.selector, selector);
    for (i, &(_, _, hv)) in d.phis.iter().enumerate() {
        e.b.set_incoming(hv, std::mem::take(&mut incoming[i]));
    }
    Ok(())
}

/// Names of what produced each instruction (tag 0: control flow and setup), for `dxil::write::SIZES`.
pub static TAGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn node(e: &mut Emitter, v: Value) -> Result<(), Error> {
    if crate::dxil::write::SIZES.lock().unwrap().is_none() {
        return lower(e, v);
    }
    let key = match e.f.op(v) {
        Op::Memory(m) => format!("Memory {:?} {:?} {:?}", m.space, m.action, m.element).split(" {").next().unwrap().to_string(),
        Op::Image(i) => format!("Image {:?}", i.action),
        op => format!("{op:?}"),
    };
    let key: String = key.chars().take(60).collect();
    e.b.tag = {
        let mut tags = TAGS.lock().unwrap();
        if tags.is_empty() {
            tags.push("control flow and setup".into());
        }
        match tags.iter().position(|t| *t == key) {
            Some(i) => i as u16,
            None => {
                tags.push(key);
                tags.len() as u16 - 1
            }
        }
    };
    let r = lower(e, v);
    e.b.tag = 0;
    r
}

pub(super) fn lower(e: &mut Emitter, v: Value) -> Result<(), Error> {
    let f = e.f;
    let lowered = match f.op(v) {
        Op::Const(c) => Lowered::One(e.u32(c)),
        Op::Bool(b) => Lowered::One(e.bool(b)),
        Op::Undef => Lowered::One(if f.ty(v) == Type::Bool { e.bool(false) } else { e.u32(0) }),
        Op::Input(input) => Lowered::One(abi::input(e, input, f.ty(v))?),
        Op::Phi => return Err(Error::Internal("phi in a block body".into())),
        Op::Extract(k) => match &e.values[f.args(v)[0].0 as usize] {
            Lowered::Many(parts) => Lowered::One(*parts.get(k as usize).ok_or_else(|| Error::Internal(format!("extract {k} of {} from {:?}", parts.len(), f.op(f.args(v)[0]))))?),
            _ => return Err(Error::Internal("extract from a non-tuple".into())),
        },
        Op::Int(op) => Lowered::One(int::emit(e, v, op)?),
        Op::Float(op) => Lowered::One(float::emit(e, v, op)?),
        Op::Float64(op) => float::wide(e, v, op)?,
        Op::Compare(c) => Lowered::One(compare::emit(e, v, c)?),
        Op::Logic(op) => Lowered::One(logic(e, v, op)?),
        Op::Select if e.floats[v.0 as usize] => {
            let a = e.args(v)?;
            let (x, y) = (e.float_view(a[1]), e.float_view(a[2]));
            let r = e.select(a[0], x, y);
            Lowered::One(e.to_bits(r))
        }
        Op::Select => {
            let a = e.args(v)?;
            Lowered::One(e.select(a[0], a[1], a[2]))
        }
        Op::Wave(op) => wave::emit(e, v, op)?,
        Op::Memory(m) => memory::emit(e, v, m)?,
        Op::Image(i) => image::emit(e, v, i)?,
        Op::Interp(i) if e.target.pixel.is_some() => Lowered::One(pixel::interp(e, v, i)?),
        Op::Export(x) if e.target.pixel.is_some() => {
            pixel::export(e, v, x)?;
            Lowered::Missing
        }
        Op::Export(x) if e.target.stage == crate::dxil::container::Stage::Vertex => {
            vertex::export(e, v, x)?;
            Lowered::Missing
        }
        Op::Export(x) if e.target.mesh.is_some() => {
            let m = e.target.mesh.unwrap();
            mesh::export(e, v, x, &m)?;
            Lowered::Missing
        }
        Op::VertexFetch if e.target.stage == crate::dxil::container::Stage::Vertex => vertex::fetch(e)?,
        Op::Barrier => {
            memory::barrier(e)?;
            Lowered::Missing
        }
        Op::Message(id) if e.target.geometry.is_some() => {
            let g = e.target.geometry.unwrap();
            esgs::message(e, id, &g);
            Lowered::Missing
        }
        Op::Message(_) | Op::SetRegister(_) => Lowered::Missing,
        op @ (Op::Export(_) | Op::Interp(_) | Op::GetRegister(_) | Op::VertexFetch | Op::Machine(_)) => {
            return Err(Error::unsupported(format!("{op:?}").split(['(', ' ', '{']).next().unwrap_or("").to_string()));
        }
    };
    e.values[v.0 as usize] = lowered;
    Ok(())
}

fn logic(e: &mut Emitter, v: Value, op: LogicOp) -> Result<V, Error> {
    use crate::dxil::function::BinOp;
    let a = e.args(v)?;
    Ok(match op {
        LogicOp::And => e.bin(BinOp::And, a[0], a[1]),
        LogicOp::Or => e.bin(BinOp::Or, a[0], a[1]),
        LogicOp::Xor => e.bin(BinOp::Xor, a[0], a[1]),
        LogicOp::Not => e.not(a[0]),
    })
}

/// Values that are floats wherever they come from: float results, and selects and phis of those (and
/// constants). Their selects and phis are emitted as floats, so no casts surround them.
fn floats(f: &crate::ir::Function) -> Vec<bool> {
    use crate::ir::{FloatOp, InterpStep};
    let mut float = vec![false; f.nodes.len()];
    for (i, node) in f.nodes.iter().enumerate() {
        float[i] = match node.op {
            Op::Float(op) => !matches!(op, FloatOp::ToI32 | FloatOp::ToU32 | FloatOp::ToF16 | FloatOp::ToF16TowardZero | FloatOp::ToU8 | FloatOp::FmaToF16 | FloatOp::Neg),
            Op::Interp(i) => !i.half && matches!(i.step, InterpStep::P1 | InterpStep::P2 | InterpStep::Constant(_)),
            Op::Phi => node.ty == Type::Bits,
            _ => false,
        };
    }
    let order: Vec<Value> = f.blocks.iter().flat_map(|b| b.phis.iter().chain(b.body.iter()).copied()).collect();
    let usable = |float: &[bool], a: Value| a.0 != u32::MAX && (float[a.0 as usize] || matches!(f.op(a), Op::Const(_)));
    loop {
        let mut changed = false;
        for &v in &order {
            let now = match f.op(v) {
                Op::Phi => float[v.0 as usize] && f.args(v).iter().all(|&a| usable(&float, a)) && f.args(v).iter().any(|&a| a.0 != u32::MAX && float[a.0 as usize]),
                Op::Select => {
                    let a = f.args(v);
                    f.ty(v) == Type::Bits && usable(&float, a[1]) && usable(&float, a[2]) && (float[a[1].0 as usize] || float[a[2].0 as usize])
                }
                _ => continue,
            };
            if now != float[v.0 as usize] {
                float[v.0 as usize] = now;
                changed = true;
            }
        }
        if !changed {
            return float;
        }
    }
}

