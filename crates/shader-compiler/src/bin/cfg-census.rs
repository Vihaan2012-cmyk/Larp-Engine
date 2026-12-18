use std::env;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use shader_compiler::cfg::{Analysis, Exit};
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::Program;

#[derive(Default)]
struct Totals {
    programs: usize,
    blocks: usize,
    edges: usize,
    loops: usize,
    calls: usize,
    unreachable: usize,
    no_exit_path: usize,
    no_exit_example: String,
    irreducible_programs: usize,
    deepest: u32,
    largest: (usize, String),
    decode: Duration,
    analysis: Duration,
    slowest: (Duration, String),
}

impl Totals {
    fn merge(mut self, o: Totals) -> Totals {
        self.programs += o.programs;
        self.blocks += o.blocks;
        self.edges += o.edges;
        self.loops += o.loops;
        self.calls += o.calls;
        self.unreachable += o.unreachable;
        self.no_exit_path += o.no_exit_path;
        if self.no_exit_example.is_empty() {
            self.no_exit_example = o.no_exit_example;
        }
        self.irreducible_programs += o.irreducible_programs;
        self.deepest = self.deepest.max(o.deepest);
        self.decode += o.decode;
        self.analysis += o.analysis;
        if o.largest.0 > self.largest.0 {
            self.largest = o.largest;
        }
        if o.slowest.0 > self.slowest.0 {
            self.slowest = o.slowest;
        }
        self
    }
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let units = corpus::load(&root);
    if let Some(name) = env::args().nth(2) {
        return units.iter().filter(|u| u.name == name).for_each(phases);
    }

    let started = Instant::now();
    let t = units.par_iter().map(analyse).reduce(Totals::default, Totals::merge);
    let wall = started.elapsed();

    println!("{} programs in {wall:.2?} wall", t.programs);
    println!("  decode   {:>10.2?} total, {:>6.1?} per program", t.decode, t.decode / t.programs as u32);
    println!("  cfg      {:>10.2?} total, {:>6.1?} per program (blocks, order, dominators, post-dominators, loops)", t.analysis, t.analysis / t.programs as u32);
    println!("  slowest cfg: {:.2?} in {}", t.slowest.0, t.slowest.1);
    println!("\n{} blocks, {} edges, {} loops (deepest nest {}), {} calls", t.blocks, t.edges, t.loops, t.deepest, t.calls);
    println!("largest: {} blocks in {}", t.largest.0, t.largest.1);
    println!("programs with irreducible flow: {}", t.irreducible_programs);
    println!("blocks unreachable from the entry: {}", t.unreachable);
    println!("blocks that never reach an exit: {} (e.g. {})", t.no_exit_path, t.no_exit_example);
}

fn analyse(unit: &Unit) -> Totals {
    let started = Instant::now();
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let decoded = Instant::now();
    let a = Analysis::of(&program);
    let analysis = decoded.elapsed();

    let n = a.cfg.len();
    let stuck = (0..n as u32).filter(|&b| !a.post_dominators.reaches(b)).count();
    Totals {
        no_exit_example: if stuck > 0 { unit.name.clone() } else { String::new() },
        programs: 1,
        blocks: n,
        edges: a.cfg.successors.count(),
        loops: a.loops.loops.len(),
        calls: a.cfg.blocks.iter().filter(|b| b.exit == Exit::Call).count(),
        unreachable: n - a.rpo.len(),
        no_exit_path: stuck,
        irreducible_programs: !a.loops.irreducible.is_empty() as usize,
        deepest: a.loops.loops.iter().map(|l| l.depth).max().unwrap_or(0),
        largest: (n, unit.name.clone()),
        decode: decoded - started,
        analysis,
        slowest: (analysis, unit.name.clone()),
    }
}

fn phases(unit: &Unit) {
    use shader_compiler::cfg::{Dominators, Loops, build, reverse_postorder};
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let t = Instant::now();
    let cfg = build(&program);
    let t1 = t.elapsed();
    let rpo = reverse_postorder(&cfg);
    let t2 = t.elapsed();
    let dom = Dominators::forward(&cfg, &rpo);
    let t3 = t.elapsed();
    let post = Dominators::backward(&cfg);
    let t4 = t.elapsed();
    let loops = Loops::find(&cfg, &rpo, &dom);
    let t5 = t.elapsed();
    println!(
        "{}: {} insts, {} blocks, {} loops | build {:?} order {:?} dom {:?} postdom {:?} loops {:?}",
        unit.name, program.insts.len(), cfg.len(), loops.loops.len(), t1, t2 - t1, t3 - t2, t4 - t3, t5 - t4
    );
    for b in (0..cfg.len() as u32).filter(|&b| !post.reaches(b)) {
        let block = cfg.blocks[b as usize];
        let (first, last) = (&program.insts[block.first as usize], &program.insts[block.end as usize - 1]);
        println!("  never exits: block {b} {:#x}..{:#x} {:?} -> {:?} last {}", first.pc, last.pc, block.exit, cfg.successors(b), last.name());
    }
}
