//! Runs every compiler stage on every program: `pipeline-census <root> [program name]`.
//! With a name, prints that program's IR after lifting and after simplifying.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::ir::{Op, verify};
use shader_compiler::lift::lift;
use shader_compiler::simplify::{simplify, size};

#[derive(Default)]
struct Totals {
    programs: usize,
    instructions: usize,
    lifted: usize,
    simplified: usize,
    phis_lifted: usize,
    phis_simplified: usize,
    lift_time: Duration,
    simplify_time: Duration,
    invalid: usize,
    invalid_example: String,
    rounds: BTreeMap<usize, usize>,
    remaining: BTreeMap<String, usize>,
}

impl Totals {
    fn merge(mut self, o: Totals) -> Totals {
        self.programs += o.programs;
        self.instructions += o.instructions;
        self.lifted += o.lifted;
        self.simplified += o.simplified;
        self.phis_lifted += o.phis_lifted;
        self.phis_simplified += o.phis_simplified;
        self.lift_time += o.lift_time;
        self.simplify_time += o.simplify_time;
        self.invalid += o.invalid;
        o.rounds.into_iter().for_each(|(k, v)| *self.rounds.entry(k).or_default() += v);
        if self.invalid_example.is_empty() {
            self.invalid_example = o.invalid_example;
        }
        o.remaining.into_iter().for_each(|(k, v)| *self.remaining.entry(k).or_default() += v);
        self
    }
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let units = corpus::load(&root);
    match env::args().nth(2).as_deref() {
        Some("waves") => return waves(&units),
        Some(name) => return units.iter().filter(|u| u.name == name).for_each(show),
        None => {}
    }

    let started = Instant::now();
    let t = units.par_iter().map(measure).reduce(Totals::default, Totals::merge);
    let wall = started.elapsed();

    let per = |d: Duration| d / t.programs as u32;
    println!("{} programs, {} instructions, {wall:.2?} wall", t.programs, t.instructions);
    println!("  lift      {:>10.2?} total, {:>8.1?} per program", t.lift_time, per(t.lift_time));
    println!("  simplify  {:>10.2?} total, {:>8.1?} per program", t.simplify_time, per(t.simplify_time));
    {
        let t: Vec<f64> = shader_compiler::simplify::TIMES.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9).collect();
        println!("  settle {:.1}s, guards {:.1}s, loops {:.1}s", t[0], t[1], t[2]);
    }
    println!("nodes: {} lifted -> {} simplified ({:.1}%)", t.lifted, t.simplified, 100.0 * t.simplified as f64 / t.lifted as f64);
    println!("phis:  {} lifted -> {} simplified", t.phis_lifted, t.phis_simplified);
    println!("nodes per instruction: {:.2} -> {:.2}", t.lifted as f64 / t.instructions as f64, t.simplified as f64 / t.instructions as f64);
    println!("invalid SSA after simplifying: {} {}", t.invalid, t.invalid_example);
    println!("rounds to settle: {:?}", t.rounds);
    println!("\nmost common operations left:");
    let mut left: Vec<_> = t.remaining.into_iter().collect();
    left.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (op, n) in left.iter().take(40) {
        println!("  {n:>11}  {op}");
    }
}

fn phis(f: &shader_compiler::ir::Function) -> usize {
    f.blocks.iter().map(|b| b.phis.len()).sum()
}

fn measure(unit: &Unit) -> Totals {
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let analysis = Analysis::of(&program);
    let started = Instant::now();
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    let lift_time = started.elapsed();
    let (lifted, phis_lifted) = (size(&f), phis(&f));
    let started = Instant::now();
    let rounds = simplify(&mut f, &analysis);
    if rounds >= 32 && std::env::var("SHOW_SLOW").is_ok() {
        eprintln!("{rounds} rounds: {}", unit.name);
    }
    let simplify_time = started.elapsed();

    let mut t = Totals {
        programs: 1,
        instructions: program.insts.len(),
        lifted,
        simplified: size(&f),
        phis_lifted,
        phis_simplified: phis(&f),
        lift_time,
        simplify_time,
        rounds: BTreeMap::from([(rounds, 1)]),
        ..Default::default()
    };
    if let Err(e) = verify(&f, &analysis.cfg, &analysis.dominators) {
        t.invalid = 1;
        t.invalid_example = format!("e.g. {}: {e}", unit.name);
    }
    for block in &f.blocks {
        for &v in block.phis.iter().chain(&block.body) {
            *t.remaining.entry(category(f.op(v))).or_default() += 1;
        }
    }
    t
}

fn category(op: Op) -> String {
    match op {
        Op::Int(o) => format!("Int::{o:?}"),
        Op::Float(o) => format!("Float::{o:?}"),
        Op::Wave(o) => format!("Wave::{o:?}").split(['(', ' ', '{']).next().unwrap().to_string(),
        Op::Logic(o) => format!("Logic::{o:?}"),
        Op::Compare(c) => format!("Compare::{:?}", c.ty),
        Op::Memory(m) => format!("Memory::{:?}::{:?}", m.space, m.action).split(" {").next().unwrap().to_string(),
        Op::Image(i) => format!("Image::{:?}", i.action).split(" {").next().unwrap().to_string(),
        other => format!("{other:?}").split(['(', ' ', '{']).next().unwrap().to_string(),
    }
}

fn show(unit: &Unit) {
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let analysis = Analysis::of(&program);
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    println!("== {} lifted: {} nodes\n{f}", unit.name, size(&f));
    simplify(&mut f, &analysis);
    println!("== simplified: {} nodes\n{f}", size(&f));
}

/// Per stage group: how many programs still need cross-lane operations after simplifying, and which.
fn waves(units: &[Unit]) {
    let per: Vec<(String, BTreeMap<String, usize>)> = units
        .par_iter()
        .map(|unit| {
            let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
            let analysis = Analysis::of(&program);
            let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
            simplify(&mut f, &analysis);
            let mut kinds = BTreeMap::new();
            for block in &f.blocks {
                for &v in block.phis.iter().chain(&block.body) {
                    if let Op::Wave(_) = f.op(v) {
                        *kinds.entry(category(f.op(v))).or_insert(0) += 1;
                    }
                }
            }
            (unit.group.clone(), kinds)
        })
        .collect();
    let mut groups: BTreeMap<String, (usize, usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for (group, kinds) in per {
        let g = groups.entry(group).or_default();
        g.0 += 1;
        g.1 += !kinds.is_empty() as usize;
        for (k, n) in kinds {
            *g.2.entry(k).or_default() += n;
        }
    }
    for (group, (programs, crossing, kinds)) in groups {
        println!("{group:<28} {programs:>6} programs, {crossing:>6} with cross-lane ops");
        for (k, n) in kinds {
            println!("    {n:>9}  {k}");
        }
    }
}
