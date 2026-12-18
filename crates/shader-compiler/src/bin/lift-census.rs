use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::ir::Op;
use shader_compiler::lift::lift;

#[derive(Default)]
struct Totals {
    programs: usize,
    instructions: usize,
    nodes: usize,
    phis: usize,
    machine: BTreeMap<&'static str, usize>,
    machine_total: usize,
    time: Duration,
    invalid: usize,
    invalid_example: String,
    unpredicted: usize,
    unpredicted_example: String,
}

impl Totals {
    fn merge(mut self, o: Totals) -> Totals {
        self.programs += o.programs;
        self.instructions += o.instructions;
        self.nodes += o.nodes;
        self.phis += o.phis;
        self.machine_total += o.machine_total;
        self.time += o.time;
        self.invalid += o.invalid;
        self.unpredicted += o.unpredicted;
        if self.unpredicted_example.is_empty() {
            self.unpredicted_example = o.unpredicted_example;
        }
        if self.invalid_example.is_empty() {
            self.invalid_example = o.invalid_example;
        }
        o.machine.into_iter().for_each(|(k, v)| *self.machine.entry(k).or_default() += v);
        self
    }
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let units = corpus::load(&root);
    if let Some(name) = env::args().nth(2) {
        return units.iter().filter(|u| u.name == name).for_each(show);
    }

    let started = Instant::now();
    let t = units.par_iter().map(measure).reduce(Totals::default, Totals::merge);
    let wall = started.elapsed();

    println!("{} programs, {} instructions lifted in {wall:.2?} wall ({:.1?} per program)", t.programs, t.instructions, t.time / t.programs as u32);
    println!("{} nodes, {} phis", t.nodes, t.phis);
    println!("invalid SSA: {} programs {}", t.invalid, t.invalid_example);
    println!("reads outside the access prediction: {} {}", t.unpredicted, t.unpredicted_example);
    let lifted = 100.0 * (1.0 - t.machine_total as f64 / t.instructions as f64);
    println!("instructions with full semantics: {lifted:.1}% ({} still machine)", t.machine_total);
    println!("\nmost common machine instructions:");
    let mut by_count: Vec<_> = t.machine.into_iter().collect();
    by_count.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (name, n) in by_count.iter().take(usize::MAX) {
        println!("  {n:>9}  {name}");
    }
}

fn measure(unit: &Unit) -> Totals {
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let analysis = Analysis::of(&program);
    let started = Instant::now();
    let f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    let time = started.elapsed();

    let mut t = Totals { programs: 1, instructions: program.insts.len(), nodes: f.nodes.len(), time, ..Default::default() };
    t.phis = f.blocks.iter().map(|b| b.phis.len()).sum();
    t.unpredicted = f.unpredicted_reads as usize;
    if t.unpredicted > 0 {
        t.unpredicted_example = format!("e.g. {}", unit.name);
    }
    if let Err(e) = shader_compiler::ir::verify(&f, &analysis.cfg, &analysis.dominators) {
        t.invalid = 1;
        t.invalid_example = format!("e.g. {}: {e}", unit.name);
    }
    for node in &f.nodes {
        if let Op::Machine(i) = node.op {
            *t.machine.entry(program.insts[i as usize].name()).or_default() += 1;
            t.machine_total += 1;
        }
    }
    t
}

fn show(unit: &Unit) {
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let analysis = Analysis::of(&program);
    let f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    println!("== {} ({})\n{f}", unit.name, unit.group);
}
