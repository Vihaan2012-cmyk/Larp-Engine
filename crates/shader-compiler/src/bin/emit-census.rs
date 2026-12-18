//! Compiles every program to signed DXIL: `emit-census <root> [group prefix] [program name]`.
//! Counts successes and failures by reason; with a name, writes that program's container and prints its error.

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::time::Instant;

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Setup, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::dxil::container::Stage;
use shader_compiler::emit::{self, Error, Target};
use shader_compiler::lift::lift;
use shader_compiler::simplify::simplify;

static STATS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

static FRONT: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

fn compile(unit: &Unit) -> Result<Vec<u8>, Error> {
    compile_linked(unit, None)
}

/// With the attribute channels the paired pixel stage reads (a mesh program too big to stand alone).
fn compile_linked(unit: &Unit, reads: Option<BTreeMap<u8, u8>>) -> Result<Vec<u8>, Error> {
    let base = Target {
        stage: Stage::Compute,
        wave32: unit.wave32,
        compute: None,
        pixel: None,
        mesh: None,
        geometry: None,
        export_stage: false,
        declared_inputs: corpus::declared(&unit.inputs),
        declared_outputs: corpus::declared(&unit.outputs),
        user_sgprs: 0,
        code: unit.code.clone(),
        attribute_reads: None,
        pixel_inputs: None,
    };
    let target = match unit.setup {
        Setup::Compute(cs) => Target { compute: Some(cs), ..base },
        Setup::Pixel(p) => Target { stage: Stage::Pixel, pixel: Some(p), user_sgprs: p.user_sgprs, ..base },
        Setup::Mesh(m) => Target { stage: Stage::Mesh, mesh: Some(m), user_sgprs: m.user_sgprs, attribute_reads: reads, ..base },
        Setup::Geometry(g) => Target { stage: Stage::Geometry, geometry: Some(g), user_sgprs: g.user_sgprs, ..base },
        Setup::Export { user_sgprs } => Target { stage: Stage::Vertex, export_stage: true, user_sgprs, ..base },
        Setup::Graphics { slot: 4, user_sgprs } => Target { stage: Stage::Vertex, user_sgprs, ..base },
        Setup::Graphics { .. } => return Err(Error::unsupported("graphics stage")),
    };
    let t = Instant::now();
    let program = Program::decode(&unit.code, unit.wave32).map_err(|e| Error::Internal(format!("decode: {e:?}")))?;
    let analysis = Analysis::of(&program);
    let t1 = Instant::now();
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    let t2 = Instant::now();
    simplify(&mut f, &analysis);
    for (k, d) in [t1 - t, t2 - t1, t2.elapsed()].into_iter().enumerate() {
        FRONT[k].fetch_add(d.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    }
    if env::var("ANY_STATS").is_ok() {
        use shader_compiler::ir::{Op, Terminator, WaveOp, LogicOp};
        let (mut back, mut fwd) = (0usize, 0usize);
        for (b, block) in f.blocks.iter().enumerate() {
            let Terminator::Branch { condition, taken, fall } = block.terminator else { continue };
            let any = match f.op(condition) {
                Op::Wave(WaveOp::Any) => true,
                Op::Logic(LogicOp::Not) => f.op(f.args(condition)[0]) == Op::Wave(WaveOp::Any),
                _ => false,
            };
            if any {
                if taken as usize <= b || fall as usize <= b { back += 1 } else { fwd += 1 }
            }
        }
        STATS.fetch_add(back << 32 | fwd, std::sync::atomic::Ordering::Relaxed);
    }
    if let Ok(dir) = env::var("IR_DUMP") {
        std::fs::write(PathBuf::from(dir).join(format!("{}.ir", unit.name.replace([':', '/'], "_"))), f.to_string()).unwrap();
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| emit::compile(&mut f, &analysis, &target)))
        .unwrap_or_else(|p| Err(Error::Internal(format!("panic: {}", p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()))))
}

/// What the pixel programs of the same effect (same name suffix) read of each attribute slot.
fn pixel_reads(all: &[Unit], name: &str) -> BTreeMap<u8, u8> {
    let suffix = name.rsplit('_').nth(1).unwrap_or("");
    let mut reads: BTreeMap<u8, u8> = BTreeMap::new();
    for u in all.iter().filter(|u| u.name.starts_with("PS_") && u.name.rsplit('_').nth(1) == Some(suffix)) {
        let Setup::Pixel(p) = u.setup else { continue };
        let Ok(program) = Program::decode(&u.code, u.wave32) else { continue };
        let analysis = Analysis::of(&program);
        let mut f = lift(&program, &analysis, u.vector_inputs, u.pixel);
        simplify(&mut f, &analysis);
        for (slot, mask) in emit::attribute_reads(&f, &p) {
            *reads.entry(slot).or_default() |= mask;
        }
    }
    reads
}

fn reason(e: &Error) -> String {
    let text = e.to_string();
    let line = text.lines().find(|l| l.contains("error")).unwrap_or(text.lines().next().unwrap_or("")).to_string();
    let mut out = String::new();
    let mut digits = false;
    for c in line.chars().take(160) {
        if c.is_ascii_digit() {
            if !digits {
                out.push('#');
            }
            digits = true;
        } else {
            digits = false;
            out.push(c);
        }
    }
    out
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let prefix = env::args().nth(2).unwrap_or_default();
    let units: Vec<Unit> = corpus::load(&root).into_iter().filter(|u| u.group.starts_with(&prefix) ).collect();
    if let Some(name) = env::args().nth(3) {
        for u in units.iter().filter(|u| u.name.contains(name.as_str())).take(1) {
            let started = Instant::now();
            if env::var("DXIL_PROFILE").is_ok() {
                *shader_compiler::dxil::write::SIZES.lock().unwrap() = Some(Default::default());
            }
            let result = compile(u);
            if let Some(p) = shader_compiler::dxil::write::SIZES.lock().unwrap().take() {
                let tags = shader_compiler::emit::flow::TAGS.lock().unwrap();
                let mut rows: Vec<_> = p.into_iter().collect();
                rows.sort_by_key(|(_, (_, bits))| std::cmp::Reverse(*bits));
                let all: u64 = rows.iter().map(|(_, (_, b))| b).sum();
                for (tag, (n, bits)) in rows.iter().take(25) {
                    let name = match *tag {
                        u16::MAX => "phi",
                        0xFFFE => "branch",
                        0xFFFD => "setup call",
                        0xFFFC => "flow cast",
                        t => tags.get(t as usize).map_or("?", |s| s.as_str()),
                    };
                    println!("  {:>5.1}% {n:>8} insts  {name}", 100.0 * *bits as f64 / all as f64);
                }
            }
            let p: Vec<f64> = shader_compiler::dxil::optimize::PASS.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6).collect();
            let e: Vec<f64> = shader_compiler::emit::TIMES.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6).collect();
            println!("{:.1?} total; ms: lowering {:.1}, writing {:.1}, signing {:.1}; optimizer hoist {:.1}, numbering {:.1}, folding {:.1}, dead {:.1}, retype {:.1}", started.elapsed(), e[0], e[1], e[2], p[0], p[1], p[2], p[3], p[4]);
            match result {
                Ok(blob) => {
                    std::fs::write(format!("{}.dxil", u.name.replace([':', '/'], "_")), &blob).unwrap();
                    println!("{}: {} bytes, signed", u.name, blob.len());
                }
                Err(e) => println!("{name}: {e}"),
            }
        }
        return;
    }
    if env::var("DXIL_PROFILE").is_ok() {
        *shader_compiler::dxil::write::SIZES.lock().unwrap() = Some(Default::default());
    }
    let threads = env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get() / 2).max(1));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
    let started = Instant::now();
    let out = env::var("DXIL_OUT").ok().map(PathBuf::from);
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).unwrap();
    }
    let results: Vec<(String, Result<usize, Error>)> = pool.install(|| {
        units
            .par_iter()
            .enumerate()
            .map(|(i, u)| {
                let started = Instant::now();
                let r = compile(u);
                let took = started.elapsed();
                if took.as_secs() >= 5 {
                    eprintln!("slow: {} {:.1?}", u.name, took);
                }
                if let (Some(dir), Ok(blob)) = (&out, &r) {
                    let _ = std::fs::write(dir.join(format!("{i:05}.dxil")), blob);
                }
                (u.name.clone(), r.map(|b| b.len()))
            })
            .collect()
    });
    let too_big: Vec<&Unit> = units.iter().zip(&results).filter(|(_, (_, r))| matches!(r, Err(Error::Invalid(w)) if w.contains("output size"))).map(|(u, _)| u).collect();
    let mut results = results;
    if !too_big.is_empty() {
        let all = corpus::load(&root);
        for u in too_big {
            let reads = pixel_reads(&all, &u.name);
            let r = compile_linked(u, Some(reads)).map(|b| b.len());
            if let Some(slot) = results.iter_mut().find(|(n, r)| *n == u.name && r.is_err()) {
                slot.1 = r;
            }
        }
    }
    {
        let p: Vec<f64> = shader_compiler::dxil::optimize::PASS.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9).collect();
        let t: Vec<f64> = shader_compiler::emit::TIMES.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9).collect();
        let fr: Vec<f64> = FRONT.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9).collect();
        println!("thread-s: decode+cfg {:.1}, lift {:.1}, simplify {:.1}", fr[0], fr[1], fr[2]);
        let sp: Vec<f64> = shader_compiler::simplify::TIMES.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9).collect();
        let ps: Vec<String> = shader_compiler::simplify::PASSES.iter().zip(["rewrite", "number", "spills", "mask phis", "predication", "phis", "dce"]).map(|(x, n)| format!("{n} {:.1}", x.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9)).collect();
        println!("simplify: settle {:.1}, guards {:.1}, loops {:.1}; passes {}; {} rounds", sp[0], sp[1], sp[2], ps.join(", "), shader_compiler::simplify::ROUNDS.load(std::sync::atomic::Ordering::Relaxed));
        println!("thread-s: lowering {:.1}, writing {:.1}, signing {:.1}; optimizer hoist {:.1}, numbering {:.1}, folding {:.1}, dead {:.1}, retype {:.1}", t[0], t[1], t[2], p[0], p[1], p[2], p[3], p[4]);
    }
    let mut sizes: Vec<usize> = results.iter().filter_map(|(_, r)| r.as_ref().ok().copied()).collect();
    sizes.sort_unstable();
    let pct = |p: usize| sizes.get(sizes.len() * p / 100).copied().unwrap_or(0) / 1024;
    let mut ok = 0usize;
    let mut bytes = 0usize;
    let mut reasons: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for (name, r) in &results {
        match r {
            Ok(n) => {
                ok += 1;
                bytes += n;
            }
            Err(e) => {
                let entry = reasons.entry(reason(e)).or_insert((0, name.clone()));
                entry.0 += 1;
            }
        }
    }
    println!("{} programs, {ok} signed ({:.1}%), {:.1} MiB DXIL, {:.2?} on {threads} threads", results.len(), 100.0 * ok as f64 / results.len().max(1) as f64, bytes as f64 / 1048576.0, started.elapsed());
    println!("DXIL KiB: median {}, 90th {}, 99th {}, max {}", pct(50), pct(90), pct(99), sizes.last().copied().unwrap_or(0) / 1024);
    if env::var("ANY_STATS").is_ok() {
        let s = STATS.load(std::sync::atomic::Ordering::Relaxed);
        println!("wave-any branches: {} back edges, {} forward", s >> 32, s & 0xFFFF_FFFF);
    }
    let mut largest: Vec<(usize, &str)> = results.iter().filter_map(|(n, r)| r.as_ref().ok().map(|&b| (b, n.as_str()))).collect();
    largest.sort_unstable_by(|a, b| b.cmp(a));
    largest.dedup_by_key(|x| x.1);
    for (b, n) in largest.iter().take(5) {
        println!("  {:>6} KiB  {n}", b / 1024);
    }
    if let Some(p) = shader_compiler::dxil::write::SIZES.lock().unwrap().take() {
        let tags = shader_compiler::emit::flow::TAGS.lock().unwrap();
        let mut rows: Vec<_> = p.into_iter().collect();
        rows.sort_by_key(|(_, (_, bits))| std::cmp::Reverse(*bits));
        let all: u64 = rows.iter().map(|(_, (_, b))| b).sum();
        println!("  function bodies: {:.1} MiB", all as f64 / 8.0 / 1048576.0);
        for (tag, (n, bits)) in rows.iter().take(40) {
            println!("  {:>5.1}% {:>8.1} MiB {n:>10} insts {:>5.1} bits/inst  {}", 100.0 * *bits as f64 / all as f64, *bits as f64 / 8.0 / 1048576.0, *bits as f64 / *n as f64, match *tag {
                u16::MAX => "phi",
                0xFFFE => "branch",
                0xFFFD => "setup call",
                0xFFFC => "flow cast",
                t => tags.get(t as usize).map_or("?", |s| s.as_str()),
            });
        }
    }
    let mut list: Vec<_> = reasons.into_iter().collect();
    list.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (why, (n, example)) in list.iter().take(40) {
        println!("  {n:>6}  {why}   (e.g. {example})");
    }
}
