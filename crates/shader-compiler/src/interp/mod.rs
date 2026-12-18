//! A reference interpreter: runs one console wave of a program on the CPU with each operation's hardware
//! meaning, against a `World` made up from a seed. Two versions of a program run in the same world must leave
//! the same memory and outputs, wherever those do not depend on undefined values.

mod format;
pub mod lanes;
mod memory;
pub mod texture;
mod wave;
pub mod world;

use std::collections::HashMap;

use crate::cfg::{Analysis, NONE};
use crate::ir::{Function, Input, LogicOp, Op, Terminator, Type, Value};
pub use lanes::NUDGE;
pub use memory::initial;
pub use world::{Gpu, World};

pub type Key = (u8, u64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub value: u32,
    pub undefined: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    Export { target: u8, values: [Option<u32>; 4] },
    Message { id: u16, m0: Option<u32>, lanes: u64 },
    Barrier { lanes: u64 },
    Machine { index: u32, lanes: u64, args: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Done,
    OutOfSteps,
    /// A half waits at a trade its other half never reaches (see `Group::trading`).
    Deadlock,
}

pub struct Outcome {
    pub status: Status,
    /// Why the run's control flow or addresses depended on undefined values, if they did.
    pub doubtful: Option<&'static str>,
    pub memory: HashMap<Key, Cell>,
    pub lanes: Vec<Vec<Event>>,
    /// Every wave's lanes' events, wave by wave.
    pub every: Vec<Vec<Event>>,
    pub wave: Vec<Event>,
    pub steps: u64,
    /// Texture slots the run used, and how (GPU mode).
    pub textures: std::collections::BTreeMap<u32, texture::Use>,
}

fn full(lanes: u32) -> u64 {
    if lanes >= 64 { u64::MAX } else { (1 << lanes) - 1 }
}

/// Runs one console wave of the program (every lane live).
pub fn run(f: &Function, analysis: &Analysis, world: &World, budget: u64) -> Outcome {
    let lanes = if f.wave32 { 32 } else { 64 };
    let mut r = Run::new(f, world, lanes, 0, full(lanes as u32), false, None);
    let status = match r.execute(analysis, budget) {
        Pause::OutOfSteps => Status::OutOfSteps,
        _ => Status::Done,
    };
    Outcome { status, doubtful: r.doubtful, memory: r.memory, every: r.events.clone(), lanes: r.events, wave: r.wave_events, steps: r.steps, textures: r.textures }
}

/// One workgroup: how many threads, whether a wave64 program runs as 32-lane halves (as on PC), and whether
/// waves take turns last to first. With `trading` (the compiled program's trades, `emit::trading`), halves meet
/// at each of those operations and get the whole console wave's answer, as the compiled program does.
#[derive(Clone, Copy)]
pub struct Group<'t> {
    pub threads: u32,
    pub halves: bool,
    pub reverse: bool,
    pub trading: Option<&'t std::collections::HashSet<Value>>,
}

/// Runs every wave of one workgroup: they share memory and wait for each other at barriers. `budget` bounds
/// each wave.
pub fn run_group(f: &Function, analysis: &Analysis, world: &World, group: Group<'_>, budget: u64) -> Outcome {
    let halves = group.halves && !f.wave32;
    let size = if f.wave32 || halves { 32 } else { 64 };
    let threads = group.threads;
    let waves = threads.div_ceil(size).max(1);
    let mut runs: Vec<Run> = (0..waves)
        .map(|w| {
            let mut r = Run::new(f, world, size as usize, w, full(threads.saturating_sub(w * size).clamp(1, size)), true, halves.then_some(w % 2 == 1));
            r.pause_at_barriers = true;
            r.trading = if halves { group.trading } else { None };
            r
        })
        .collect();
    let mut memory = HashMap::new();
    let mut done = vec![false; runs.len()];
    let mut status = Status::Done;
    let order: Vec<usize> = if group.reverse { (0..runs.len()).rev().collect() } else { (0..runs.len()).collect() };
    let mut held = vec![false; runs.len()];
    'outer: loop {
        let mut waiting = false;
        for &k in &order {
            let r = &mut runs[k];
            if done[k] || held[k] || r.trade.is_some() {
                continue;
            }
            std::mem::swap(&mut r.memory, &mut memory);
            let pause = r.execute(analysis, budget);
            std::mem::swap(&mut r.memory, &mut memory);
            match pause {
                Pause::Done => done[k] = true,
                Pause::Barrier => held[k] = true,
                Pause::Slice => waiting = true,
                Pause::Trade => {}
                Pause::OutOfSteps => {
                    status = Status::OutOfSteps;
                    break 'outer;
                }
            }
        }
        let mut resolved = false;
        for low in (0..runs.len()).step_by(2) {
            let high = low + 1;
            let (a, b) = (runs[low].trade, runs.get(high).and_then(|r| r.trade));
            let partner_gone = high >= runs.len();
            match (a, b) {
                (Some((v, _)), Some((u, _))) if v == u => {}
                (Some(_), Some(_)) => {
                    status = Status::Deadlock;
                    break 'outer;
                }
                (Some(_), None) if partner_gone => {}
                (Some(_), None) if done[high] => {
                    status = Status::Deadlock;
                    break 'outer;
                }
                (None, Some(_)) if done[low] => {
                    status = Status::Deadlock;
                    break 'outer;
                }
                _ => continue,
            }
            let cut = high.min(runs.len());
            let (left, right) = runs.split_at_mut(cut);
            wave::trade(&mut left[low], right.first_mut());
            resolved = true;
        }
        if waiting || resolved {
            continue;
        }
        let blocked = (0..runs.len()).filter(|&k| !done[k]).collect::<Vec<_>>();
        if blocked.is_empty() {
            break;
        }
        if blocked.iter().all(|&k| held[k]) {
            held.iter_mut().for_each(|h| *h = false);
            continue;
        }
        status = Status::Deadlock;
        break;
    }
    let doubtful = runs.iter().find_map(|r| r.doubtful);
    let steps = runs.iter().map(|r| r.steps).sum();
    let mut textures = std::collections::BTreeMap::new();
    for r in &runs {
        for (&slot, &u) in &r.textures {
            texture::merge(&mut textures, slot, u);
        }
    }
    let every = runs.iter().flat_map(|r| r.events.iter().cloned()).collect();
    let first = runs.swap_remove(0);
    Outcome { status, doubtful, memory, lanes: first.events, every, wave: first.wave_events, steps, textures }
}

pub(crate) struct Run<'a> {
    f: &'a Function,
    world: &'a World,
    lanes: usize,
    /// This wave's index in its workgroup.
    index: u32,
    /// Running one 32-lane half of a console wave64 (as on PC): whether it is the upper half.
    pub(crate) half: Option<bool>,
    slot: Vec<u32>,
    data: Vec<u32>,
    undef: Vec<u64>,
    pred: Vec<u32>,
    memory: HashMap<Key, Cell>,
    events: Vec<Vec<Event>>,
    wave_events: Vec<Event>,
    doubtful: Option<&'static str>,
    steps: u64,
    alive: u64,
    stack: Vec<Frame>,
    started: bool,
    /// The compiled program's trades between halves, and the one this half waits at (with its lanes).
    trading: Option<&'a std::collections::HashSet<Value>>,
    pub(crate) trade: Option<(Value, u64)>,
    /// A meeting point (not a whole-wave operation) both halves have reached: run it now.
    pub(crate) met: Option<Value>,
    /// The lanes that exist (threads of the group); others hold nothing defined.
    pub(crate) live: u64,
    pub(crate) current: Value,
    /// What this instruction stored where so far (to spot lanes racing for one place).
    pub(crate) written: HashMap<Key, u32>,
    pub(crate) textures: std::collections::BTreeMap<u32, texture::Use>,
    /// Stop at each barrier, and every `SLICE` steps, so the workgroup's other waves can catch up (and set
    /// what a wave may be waiting for).
    pause_at_barriers: bool,
    slice_end: u64,
}

const SLICE: u64 = 20_000;

struct Frame {
    pc: u32,
    mask: u64,
    rejoin: u32,
    /// Where in the block's body to go on (after a barrier).
    at: usize,
}

enum Pause {
    Done,
    /// At a barrier: goes on once every wave of the group is at one (or done).
    Barrier,
    /// Out of its time slice.
    Slice,
    Trade,
    OutOfSteps,
}

pub(crate) fn each(mask: u64) -> impl Iterator<Item = usize> {
    let mut m = mask;
    std::iter::from_fn(move || {
        (m != 0).then(|| {
            let l = m.trailing_zeros() as usize;
            m &= m - 1;
            l
        })
    })
}

impl<'a> Run<'a> {
    fn new(f: &'a Function, world: &'a World, lanes: usize, index: u32, live: u64, pause_at_barriers: bool, half: Option<bool>) -> Self {
        let mut slot = vec![u32::MAX; f.nodes.len()];
        let mut next = 0u32;
        for (k, node) in f.nodes.iter().enumerate() {
            slot[k] = next;
            next += match node.ty {
                Type::Bits | Type::Bool => 1,
                Type::Tuple(n) => n as u32,
                Type::Void => 0,
            };
        }
        let mut r = Run {
            f,
            world,
            lanes,
            index,
            half,
            slot,
            data: vec![0; next as usize * lanes],
            undef: vec![0; next as usize],
            pred: vec![NONE; lanes],
            memory: HashMap::new(),
            events: vec![Vec::new(); lanes],
            wave_events: Vec::new(),
            doubtful: None,
            steps: 0,
            alive: live,
            live,
            stack: Vec::new(),
            started: false,
            pause_at_barriers,
            slice_end: SLICE,
            trading: None,
            trade: None,
            met: None,
            current: Value(0),
            written: HashMap::new(),
            textures: Default::default(),
        };
        for &v in &f.inputs {
            r.node(v, live);
        }
        r
    }

    /// Runs the blocks with a reconvergence stack (lanes that split at a branch meet again at its immediate
    /// post-dominator) until the wave ends, reaches a barrier it pauses at, or runs out of steps.
    fn execute(&mut self, analysis: &Analysis, budget: u64) -> Pause {
        let f = self.f;
        let exit = analysis.cfg.len() as u32;
        if !self.started {
            self.started = true;
            self.stack.push(Frame { pc: 0, mask: self.alive, rejoin: exit, at: 0 });
        }
        let trace: Option<Vec<u32>> = std::env::var("INTERP_TRACE").ok().map(|t| t.split(',').filter_map(|x| x.trim_start_matches('v').parse().ok()).collect());
        let mut stack = std::mem::take(&mut self.stack);
        let pause = loop {
            let Some(top) = stack.last_mut() else { break Pause::Done };
            let mask = top.mask & self.alive;
            if mask == 0 || top.pc == top.rejoin {
                stack.pop();
                continue;
            }
            if self.steps > budget {
                break Pause::OutOfSteps;
            }
            if self.pause_at_barriers && self.steps >= self.slice_end {
                self.slice_end = self.steps + SLICE;
                break Pause::Slice;
            }
            let b = top.pc;
            if let Some(next) = self.block(analysis, b, mask, top.at) {
                top.at = next;
                break if self.trade.is_some() { Pause::Trade } else { Pause::Barrier };
            }
            top.at = 0;
            if let Some(watch) = &trace {
                eprint!("w{} b{b} {mask:016x}", self.index);
                for &w in watch.iter().filter(|w| (**w as usize) < f.nodes.len() && f.node(Value(**w)).block == b) {
                    eprint!(" v{w}=[{}]", each(mask).map(|l| format!("{:x}", self.get(Value(w), 0, l))).collect::<Vec<_>>().join(" "));
                }
                eprintln!();
            }
            for l in each(mask) {
                self.pred[l] = b;
            }
            match f.blocks[b as usize].terminator {
                Terminator::Exit => self.alive &= !mask,
                Terminator::Jump(t) => top.pc = t,
                Terminator::Branch { condition, taken, fall } => {
                    let mut yes = 0u64;
                    for l in each(mask) {
                        if self.get(condition, 0, l) != 0 {
                            yes |= 1 << l;
                        }
                        if self.undefined(condition, 0, l) {
                            self.doubt("branch on an undefined value");
                        }
                    }
                    let no = mask & !yes;
                    if no == 0 {
                        top.pc = taken;
                    } else if yes == 0 {
                        top.pc = fall;
                    } else {
                        let rejoin = analysis.post_dominators.idom(b).unwrap_or(exit);
                        if rejoin == top.rejoin {
                            stack.pop();
                        } else {
                            top.pc = rejoin;
                        }
                        stack.push(Frame { pc: fall, mask: no, rejoin, at: 0 });
                        stack.push(Frame { pc: taken, mask: yes, rejoin, at: 0 });
                    }
                }
            }
        };
        self.stack = stack;
        pause
    }

    /// Runs the block's phis (when starting it) and its body from `from`; returns where to go on if it stopped
    /// at a barrier.
    fn block(&mut self, analysis: &Analysis, b: u32, mask: u64, from: usize) -> Option<usize> {
        let f = self.f;
        let block = &f.blocks[b as usize];
        if from == 0 {
            let preds = analysis.cfg.predecessors(b);
            let mut staged = Vec::with_capacity(block.phis.len() * mask.count_ones() as usize);
            for &phi in &block.phis {
                for l in each(mask) {
                    let from = self.pred[l];
                    let k = if from == NONE { preds.len() } else { preds.iter().position(|&p| p == from).unwrap_or(usize::MAX) };
                    let cell = match f.args(phi).get(k) {
                        Some(&a) if a.0 != u32::MAX => (self.get(a, 0, l), self.undefined(a, 0, l)),
                        _ => (0, true),
                    };
                    staged.push((phi, l, cell));
                }
            }
            for (phi, l, (value, undefined)) in staged {
                self.set(phi, 0, l, value, undefined);
            }
        }
        for (i, &v) in block.body.iter().enumerate().skip(from) {
            if self.trading.is_some_and(|t| t.contains(&v)) && self.met != Some(v) {
                self.trade = Some((v, mask));
                return Some(i);
            }
            self.met = None;
            self.node(v, mask);
            if self.pause_at_barriers && f.op(v) == Op::Barrier {
                return Some(i + 1);
            }
        }
        None
    }

    pub(crate) fn get(&self, v: Value, k: usize, l: usize) -> u32 {
        self.data[(self.slot[v.0 as usize] as usize + k) * self.lanes + l]
    }

    pub(crate) fn undefined(&self, v: Value, k: usize, l: usize) -> bool {
        self.undef[self.slot[v.0 as usize] as usize + k] >> l & 1 != 0
    }

    pub(crate) fn set(&mut self, v: Value, k: usize, l: usize, value: u32, undefined: bool) {
        let s = self.slot[v.0 as usize] as usize + k;
        self.data[s * self.lanes + l] = value;
        self.undef[s] = self.undef[s] & !(1 << l) | (undefined as u64) << l;
    }

    pub(crate) fn any_undefined(&self, args: &[Value], l: usize) -> bool {
        args.iter().any(|&a| self.undefined(a, 0, l))
    }

    pub(crate) fn doubt(&mut self, why: &'static str) {
        self.doubtful.get_or_insert(why);
    }

    /// Goes on past the trade it waited at, whose results are set.
    pub(crate) fn traded(&mut self) {
        self.trade = None;
        if let Some(top) = self.stack.last_mut() {
            top.at += 1;
        }
    }

    /// The console lane number of lane `l` (its half's base added when running halves).
    pub(crate) fn console_lane(&self, l: usize) -> usize {
        l + if self.half == Some(true) { 32 } else { 0 }
    }

    pub(crate) fn width(&self, v: Value) -> usize {
        match self.f.ty(v) {
            Type::Bits | Type::Bool => 1,
            Type::Tuple(n) => n as usize,
            Type::Void => 0,
        }
    }

    fn pure(&mut self, v: Value, mask: u64, op: impl Fn(&[u32]) -> u32) {
        let args = self.f.args(v);
        let mut buf = [0u32; 8];
        for l in each(mask) {
            for (k, &a) in args.iter().enumerate() {
                buf[k] = self.get(a, 0, l);
            }
            let undefined = self.any_undefined(args, l);
            self.set(v, 0, l, op(&buf[..args.len()]), undefined);
        }
    }

    /// Fills every component of `v` per lane with a made-up word from `parts` and the lane's arguments.
    pub(crate) fn made_up(&mut self, v: Value, mask: u64, parts: &[u64], args: &[Value]) {
        for l in each(mask) {
            let mut h = self.world.hash(parts);
            for &a in args {
                h = world::mix(h ^ self.get(a, 0, l) as u64);
            }
            let undefined = self.any_undefined(args, l);
            for k in 0..self.width(v) {
                self.set(v, k, l, world::shaped(world::mix(h ^ k as u64)), undefined);
            }
        }
    }

    fn input(&self, input: Input, l: usize) -> u32 {
        let w = self.world;
        if let Some(gpu) = &w.gpu {
            return gpu.input(w, input, self.index, self.lanes as u32, self.alive, l as u32, self.half);
        }
        match input {
            Input::Scalar(126) => !(w.helpers as u32),
            Input::Scalar(127) if self.lanes == 64 => !((w.helpers >> 32) as u32),
            Input::Scalar(n) => w.word(&[1, n as u64]),
            Input::Vector(n) => w.word(&[2, n as u64, l as u64]),
            Input::Scc => w.word(&[3]) & 1,
            Input::CodeBase => 0,
            Input::CodeBaseHigh => memory::CODE_HIGH,
            Input::Hardware(c) => w.word(&[4, c as u64]),
            Input::Helper => (w.helpers >> l) as u32 & 1,
        }
    }

    fn node(&mut self, v: Value, mask: u64) {
        self.steps += 1;
        self.current = v;
        if !self.written.is_empty() {
            self.written.clear();
        }
        let f = self.f;
        let args = f.args(v);
        match f.op(v) {
            Op::Const(c) => each(mask).for_each(|l| self.set(v, 0, l, c, false)),
            Op::Bool(b) => each(mask).for_each(|l| self.set(v, 0, l, b as u32, false)),
            Op::Undef => each(mask).for_each(|l| self.set(v, 0, l, 0, true)),
            Op::Input(i) => each(mask).for_each(|l| {
                let x = self.input(i, l);
                self.set(v, 0, l, x, false)
            }),
            Op::Phi => {}
            Op::Extract(k) => each(mask).for_each(|l| {
                let (x, u) = (self.get(args[0], k as usize, l), self.undefined(args[0], k as usize, l));
                self.set(v, 0, l, x, u)
            }),
            Op::Int(op) => self.pure(v, mask, |a| lanes::int(op, a)),
            Op::Float(op) => self.pure(v, mask, |a| lanes::float(op, a)),
            Op::Compare(c) => self.pure(v, mask, |a| lanes::compare(c, a) as u32),
            Op::Logic(op @ (LogicOp::And | LogicOp::Or)) => each(mask).for_each(|l| {
                let settles = (op == LogicOp::Or) as u32;
                let (x, y) = (self.get(args[0], 0, l), self.get(args[1], 0, l));
                let (ux, uy) = (self.undefined(args[0], 0, l), self.undefined(args[1], 0, l));
                let undefined = (ux || uy) && !(!ux && x == settles) && !(!uy && y == settles);
                self.set(v, 0, l, lanes::logic(op, &[x, y]), undefined)
            }),
            Op::Logic(op) => self.pure(v, mask, |a| lanes::logic(op, a)),
            Op::Select => each(mask).for_each(|l| {
                let pick = if self.get(args[0], 0, l) != 0 { args[1] } else { args[2] };
                let undefined = self.undefined(args[0], 0, l) || self.undefined(pick, 0, l);
                let x = self.get(pick, 0, l);
                self.set(v, 0, l, x, undefined)
            }),
            Op::Float64(op) => each(mask).for_each(|l| {
                let a: Vec<u32> = args.iter().map(|&x| self.get(x, 0, l)).collect();
                let undefined = self.any_undefined(args, l);
                for (k, x) in lanes::float64(op, &a).into_iter().enumerate() {
                    self.set(v, k, l, x, undefined);
                }
            }),
            Op::Wave(op) => wave::run(self, v, op, mask),
            Op::Memory(m) => memory::access(self, v, m, mask),
            Op::Image(i) => memory::image(self, v, i, mask),
            Op::Export(x) => {
                for l in each(mask) {
                    if self.get(args[4], 0, l) == 0 {
                        continue;
                    }
                    let values = std::array::from_fn(|k| (x.enable >> k & 1 != 0 && !self.undefined(args[k], 0, l)).then(|| self.get(args[k], 0, l)));
                    self.events[l].push(Event::Export { target: x.target, values });
                }
            }
            Op::Interp(i) => {
                let step = match i.step {
                    crate::ir::InterpStep::P1 => 1,
                    crate::ir::InterpStep::P2 => 2,
                    crate::ir::InterpStep::Constant(k) => 3 + k as u64,
                };
                self.made_up(v, mask, &[6, i.attribute as u64, i.channel as u64, step, i.half as u64, i.high as u64], args);
            }
            Op::Barrier => self.wave_events.push(Event::Barrier { lanes: mask }),
            Op::Message(id) => {
                let first = mask.trailing_zeros() as usize;
                let m0 = args.first().filter(|&&a| !self.undefined(a, 0, first)).map(|&a| self.get(a, 0, first));
                self.wave_events.push(Event::Message { id, m0, lanes: mask });
            }
            Op::SetRegister(field) => memory::set_register(self, field, args[0], mask),
            Op::GetRegister(field) => memory::get_register(self, v, field, mask),
            Op::VertexFetch => self.made_up(v, mask, &[7], args),
            Op::Machine(index) => {
                let mut h = 0u64;
                for l in each(mask) {
                    for &a in args {
                        let x = if self.undefined(a, 0, l) { 0 } else { self.get(a, 0, l) };
                        h = world::mix(h ^ x as u64 ^ (l as u64) << 32);
                    }
                }
                self.wave_events.push(Event::Machine { index, lanes: mask, args: h });
                self.made_up(v, mask, &[8, index as u64], args);
            }
        }
    }
}

/// Where two runs of the same program in the same world disagree (at most `limit` places).
pub fn differences(a: &Outcome, b: &Outcome, world: &World, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    if a.status != b.status {
        out.push(format!("status {:?} vs {:?}", a.status, b.status));
        return out;
    }
    let mut keys: Vec<&Key> = a.memory.keys().chain(b.memory.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let initial = Cell { value: memory::initial(world, *key), undefined: false };
        let (x, y) = (a.memory.get(key).copied().unwrap_or(initial), b.memory.get(key).copied().unwrap_or(initial));
        if !x.undefined && !y.undefined && x.value != y.value {
            out.push(format!("memory {}:{:#x}: {:#x} vs {:#x}", key.0, key.1, x.value, y.value));
        }
    }
    for (l, (x, y)) in a.lanes.iter().zip(&b.lanes).enumerate() {
        if !events_agree(x, y) {
            out.push(format!("lane {l} outputs: {x:?} vs {y:?}"));
        }
    }
    if !events_agree(&a.wave, &b.wave) {
        out.push(format!("wave events: {} vs {}", a.wave.len(), b.wave.len()));
    }
    out.truncate(limit);
    out
}

fn events_agree(a: &[Event], b: &[Event]) -> bool {
    let same = |x: Option<u32>, y: Option<u32>| x.is_none() || y.is_none() || x == y;
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (Event::Export { target: t, values: x }, Event::Export { target: u, values: y }) => t == u && x.iter().zip(y).all(|(p, q)| same(*p, *q)),
            (Event::Message { id: i, m0: x, lanes: m }, Event::Message { id: j, m0: y, lanes: n }) => i == j && m == n && same(*x, *y),
            (x, y) => x == y,
        })
}
