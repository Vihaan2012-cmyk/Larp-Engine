mod dce;
mod floats;
mod guards;
mod ints;
mod logic;
mod loops;
mod mask_phis;
mod masks;
mod number;
mod phis;
mod predication;
mod rewrite;
mod spills;

use crate::cfg::Analysis;
use crate::ir::Function;

const MAX_ROUNDS: usize = 16;

/// Settles the function, then turns `exec` guards into per-lane branches and divergent loops into
/// per-lane loops and settles it again, until nothing is left to lower; returns the rounds run.
pub fn simplify(f: &mut Function, analysis: &Analysis) -> usize {
    let mut rounds = timed(0, || settle(f, analysis));
    while timed(1, || guards::run(f, analysis)) | timed(2, || loops::run(f, analysis)) {
        rounds += timed(0, || settle(f, analysis));
    }
    rounds
}

/// Nanoseconds spent settling, lowering guards and lowering loops.
pub static TIMES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Nanoseconds spent in each settling pass (rewrite, number, spills, mask phis, predication, phis, dce), and rounds.
pub static PASSES: [std::sync::atomic::AtomicU64; 7] = [const { std::sync::atomic::AtomicU64::new(0) }; 7];
pub static ROUNDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pass(k: usize, work: impl FnOnce() -> bool) -> bool {
    let start = std::time::Instant::now();
    let r = work();
    PASSES[k].fetch_add(start.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    r
}

fn timed<T>(k: usize, work: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let r = work();
    TIMES[k].fetch_add(start.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    r
}

/// Rewrites, numbering, phi cleanup and dead code removal until nothing changes.
fn settle(f: &mut Function, analysis: &Analysis) -> usize {
    for round in 1..=MAX_ROUNDS {
        let passes = [
            pass(0, || rewrite::run(f, &analysis.rpo)),
            pass(1, || number::run(f, analysis)),
            pass(2, || spills::run(f)),
            pass(3, || mask_phis::run(f, analysis)),
            pass(4, || predication::run(f)),
            pass(5, || phis::run(f, &analysis.dominators)),
            pass(6, || dce::run(f)),
        ];
        ROUNDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if std::env::var("SIMPLIFY_TRACE").is_ok() {
            eprintln!("round {round}: {passes:?} size {}", size(f));
        }
        let changed = passes.iter().any(|&p| p);
        if !changed {
            return round;
        }
    }
    MAX_ROUNDS
}

/// Nodes the function still holds: inputs, phis and block bodies.
pub fn size(f: &Function) -> usize {
    f.inputs.len() + f.blocks.iter().map(|b| b.phis.len() + b.body.len()).sum::<usize>()
}
