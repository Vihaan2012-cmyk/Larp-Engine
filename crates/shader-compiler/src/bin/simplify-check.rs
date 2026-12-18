//! Checks that simplifying keeps each program's meaning: `simplify-check <root> [name filter] [seeds]`.
//! Runs the lifted and the simplified program in the interpreter against the same made-up worlds and reports
//! every program whose memory or outputs differ.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::interp::{self, Status, World};
use shader_compiler::lift::lift;
use shader_compiler::simplify::simplify;

const BUDGET: u64 = 2_000_000;

#[derive(Default)]
struct Tally {
    checked: usize,
    compared: usize,
    agreed: usize,
    differ: usize,
    out_of_steps: usize,
    doubtful: BTreeMap<&'static str, usize>,
    panicked: usize,
}

enum Verdict {
    Agree,
    Differ(Vec<String>),
    OutOfSteps,
    Doubtful(&'static str),
}

fn check(unit: &Unit, seeds: u64) -> Vec<Verdict> {
    let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
    let analysis = Analysis::of(&program);
    let lifted = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    let mut simplified = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    simplify(&mut simplified, &analysis);
    (0..seeds)
        .map(|seed| {
            let world = World::new(seed, unit.code.clone(), unit.pixel);
            let a = interp::run(&lifted, &analysis, &world, BUDGET);
            if a.status == Status::OutOfSteps {
                return Verdict::OutOfSteps;
            }
            if let Some(why) = a.doubtful {
                return Verdict::Doubtful(why);
            }
            let b = interp::run(&simplified, &analysis, &world, BUDGET * 4);
            let d = interp::differences(&a, &b, &world, 6);
            if d.is_empty() { Verdict::Agree } else { Verdict::Differ(d) }
        })
        .collect()
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let filter = env::args().nth(2).unwrap_or_default();
    let seeds = env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(3);
    let units: Vec<Unit> = corpus::load(&root).into_iter().filter(|u| u.name.contains(&filter)).collect();
    let threads = env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get() / 2).max(1));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
    let started = Instant::now();
    let tally = Mutex::new(Tally::default());
    let failures = Mutex::new(Vec::new());
    pool.install(|| {
        units.par_iter().for_each(|unit| {
            let verdicts = std::panic::catch_unwind(|| check(unit, seeds));
            let mut t = tally.lock().unwrap();
            t.checked += 1;
            let Ok(verdicts) = verdicts else {
                t.panicked += 1;
                failures.lock().unwrap().push((unit.name.clone(), vec!["panicked".to_string()]));
                return;
            };
            let mut differs = None;
            for v in verdicts {
                match v {
                    Verdict::Agree => t.compared += 1,
                    Verdict::Differ(d) => {
                        t.compared += 1;
                        differs = differs.or(Some(d))
                    }
                    Verdict::OutOfSteps => t.out_of_steps += 1,
                    Verdict::Doubtful(why) => *t.doubtful.entry(why).or_default() += 1,
                }
            }
            match differs {
                Some(d) => {
                    t.differ += 1;
                    failures.lock().unwrap().push((unit.name.clone(), d));
                }
                None => t.agreed += 1,
            }
        })
    });
    let t = tally.into_inner().unwrap();
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    for (name, d) in failures.iter().take(env::var("SHOW").ok().and_then(|s| s.parse().ok()).unwrap_or(40)) {
        println!("{name}");
        d.iter().for_each(|x| println!("    {x}"));
    }
    println!(
        "{} programs × {seeds} worlds in {:.1?}: {} runs compared; {} programs agree, {} differ, {} panicked; runs out of steps {}, doubtful {:?}",
        t.checked,
        started.elapsed(),
        t.compared,
        t.agreed,
        t.differ,
        t.panicked,
        t.out_of_steps,
        t.doubtful
    );
}
