//! Compiles every shader and builds every pipeline the game uses, stage by stage:
//! `larp-build [recorded dir] [pack] [--jobs=N] [--pso-jobs=N] [--debug] [--times=file] [--validate]`. What the pack
//! already holds is not made again; programs are signed without the validator unless `--validate`; pipelines that failed are tried again (they fail at once). `--debug` says why the driver refused.
//! Both default to half the cores: the driver compiles on threads of its own besides ours.

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::compile::{self, Link};
use shader_compiler::corpus::{self, Setup};
use shader_compiler::decoder::Program;
use shader_compiler::emit;
use shader_compiler::ir::Function;
use shader_compiler::lift::lift;
use shader_compiler::simplify::simplify;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

use pipelines::driver::Driver;
use pipelines::list::{self, fnv};
use pipelines::load;
use pipelines::pack::{self, Pack};
use pipelines::programs::{Programs, Shader};

/// Pipelines done between progress lines.
const REPORT_EVERY: usize = 10_000;
/// Seconds between progress lines while pipelines build.
const TICK_SECONDS: u64 = 30;
/// A pipeline the driver takes this long over is named.
const SLOW_SECONDS: u64 = 30;

fn say(what: String, since: Instant) {
    println!("Larp Engine: {what} in {} ms", thousands(since.elapsed().as_millis() as usize));
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn arg(name: &str) -> Option<usize> {
    std::env::args().find_map(|a| a.strip_prefix(&format!("--{name}=")).and_then(|v| v.parse().ok()))
}

fn quiet() {
    // SAFETY: this thread's own priority.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// One program to make, and how it is linked.
type Job<'a> = (&'a Shader, Link);

fn main() {
    let validate = std::env::args().any(|a| a == "--validate");
    shader_compiler::emit::SEAL_ONLY.store(!validate, std::sync::atomic::Ordering::Relaxed);
    let positional: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    let recorded = PathBuf::from(positional.first().map_or("recorded", |s| s.as_str()));
    let pack_path = PathBuf::from(positional.get(1).map_or("out/pipelines.pack", |s| s.as_str()));
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get());
    let jobs = arg("jobs").unwrap_or((threads / 2).max(1));
    let pso_jobs = arg("pso-jobs").unwrap_or((threads / 2).max(1));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).start_handler(|_| quiet()).build().unwrap();
    let all = Instant::now();

    let t = Instant::now();
    let mut records = list::records(&recorded.join("pipelines.list")).expect("pipeline list");
    let containers = list::shaders(&recorded.join("pipelines.shaders")).expect("pipeline shaders");
    let mut exposed = corpus::exposed(&recorded.join("exposed-compute"));
    if let Some(limit) = arg("limit") {
        records.truncate(limit);
        exposed.truncate(limit / 20);
    }
    if let Some(dir) = pack_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let pack = Pack::open(&pack_path).expect("pack");
    let driver = Driver::new(std::env::args().any(|a| a == "--debug")).expect("a D3D12 device");
    say(format!("Read {} pipelines, {} shader containers and {} boot compute programs ({} pack records) for the {}", thousands(records.len()), thousands(containers.len()), thousands(exposed.len()), thousands(pack.len()), driver.adapter), t);

    let t = Instant::now();
    let (shaders, compute): (HashMap<u64, Shader>, Vec<Shader>) = pool.install(|| {
        let shaders = containers.par_iter().filter_map(|(&k, c)| corpus::units("pipeline", c).into_iter().next().map(|u| (k, Shader::new(u)))).collect();
        (shaders, exposed.into_par_iter().map(Shader::new).collect())
    });
    drop(containers);
    let distinct: HashSet<u64> = shaders.values().chain(&compute).map(|s| s.id).collect();
    say(format!("Unpacked {} console programs, {} of them distinct", thousands(shaders.len() + compute.len()), thousands(distinct.len())), t);

    let programs = Programs::new(&pack);
    // `--again`: every program compiled anew though packed (what a build learns while compiling, such as the
    // literal samplers, is then whole again).
    let again = std::env::args().any(|a| a == "--again");
    // The first wave of programs: everything but pixel programs, which link to what comes before them.
    let mut seen: HashSet<u64> = HashSet::new();
    let first: Vec<Job> = shaders
        .values()
        .chain(&compute)
        .filter(|s| !matches!(s.unit.setup, Setup::Pixel(_)) && seen.insert(s.id))
        .map(|s| (s, Link::default()))
        .filter(|(s, link)| again || !programs.packed(s.id, link))
        .collect();
    let made = make(&pool, &first, "vertex, mesh and compute");
    for ((s, link), r) in first.iter().zip(made) {
        programs.insert(s.id, link, r);
    }

    // The second wave: each pixel program as linked to each stage it follows, and mesh programs too big alone.
    let t = Instant::now();
    let stages: HashSet<(u64, u64, u64)> = records.iter().filter(|r| r.vs != 0 || r.ms != 0).map(|r| (r.vs, r.ms, r.ps)).collect();
    let found: Vec<Job> = pool.install(|| {
        stages
            .par_iter()
            .flat_map_iter(|&(vs, ms, ps)| {
                let before = &shaders[&if vs != 0 { vs } else { ms }];
                let pixel = (ps != 0).then(|| &shaders[&ps]);
                let mut out: Vec<Job> = Vec::new();
                match programs.get(before, Link::default()) {
                    Ok(d) => out.extend(pixel.map(|p| (p, Link { reads: None, inputs: Some(compile::attribute_places(&d)) }))),
                    Err(why) if ms != 0 && why.contains("output") => out.extend(pixel.map(|p| (before, Link { reads: Some(p.reads().clone()), inputs: None }))),
                    Err(_) => {}
                }
                out
            })
            .collect()
    });
    let mut linked: HashSet<(u64, Link)> = HashSet::new();
    let second: Vec<Job> = found.into_iter().filter(|(s, link)| linked.insert((s.id, link.clone())) && (again || !programs.packed(s.id, link))).collect();
    say(format!("Linked {} pipeline stage pairs", thousands(stages.len())), t);
    let made = make(&pool, &second, "pixel (linked) and oversized mesh");
    for ((s, link), r) in second.iter().zip(made) {
        programs.insert(s.id, link, r);
    }

    let literals = shader_compiler::emit::abi::literal_samplers();
    if !literals.is_empty() {
        // Kept for the runtime, which puts each slot's sampler in place (merged with what earlier builds kept).
        let mut kept: std::collections::BTreeMap<u32, [u32; 4]> = pack.get(pipelines::pack::SAMPLERS, 0).map(|b| pipelines::pack::samplers(&b)).unwrap_or_default();
        for (&slot, words) in &literals {
            kept.insert(slot, words[0]);
        }
        let _ = pack.put(pipelines::pack::SAMPLERS, 0, &pipelines::pack::samplers_bytes(&kept));
        let shared: Vec<&Vec<[u32; 4]>> = literals.values().filter(|w| w.len() > 1).collect();
        println!("Larp Engine: {} samplers built from constants, {} slots shared by more than one", literals.values().map(|w| w.len()).sum::<usize>(), shared.len());
        if std::env::args().any(|a| a == "--samplers") {
            for (slot, words) in &literals {
                println!("Larp Engine:   slot {slot}: {words:08x?}");
            }
        }
    }
    build(&driver, &pack, &programs, &records, &shaders, &compute, pso_jobs);
    drop(programs);
    let t = Instant::now();
    // Rectangle-list geometry programs and build times outlive compiler changes: kept whatever this build looked at.
    pack.keep_tag(pipelines::rect::TAG);
    pack.keep_tag(pipelines::pack::TIME);
    pack.keep_tag(pipelines::pack::SAMPLERS);
    let saved = pack.compact_when(&pack_path, std::env::args().any(|a| a == "--compact")).expect("pack written");
    if saved > 0 {
        say(format!("Dropped {:.1} GiB of records older builds made", saved as f64 / (1u64 << 30) as f64), t);
    }
    say("Finished".to_string(), all);
}

/// Compiles the jobs stage by stage over all of them, saying how long each stage took.
fn make(pool: &rayon::ThreadPool, jobs: &[Job], what: &str) -> Vec<Result<std::sync::Arc<Vec<u8>>, String>> {
    if jobs.is_empty() {
        println!("Larp Engine: All {what} programs already compiled");
        return Vec::new();
    }
    pool.install(|| {
        let n = thousands(jobs.len());
        let t = Instant::now();
        let decoded: Vec<Result<Program, String>> = jobs.par_iter().map(|(s, _)| Program::decode(&s.unit.code, s.unit.wave32).map_err(|e| format!("decode: {e:?}"))).collect();
        say(format!("Decoded {n} {what} programs"), t);
        let t = Instant::now();
        let analysed: Vec<Option<Analysis>> = decoded.par_iter().map(|p| p.as_ref().ok().map(Analysis::of)).collect();
        say(format!("Recovered Control Flow Graph for {n} shaders"), t);
        let t = Instant::now();
        let mut lifted: Vec<Option<Function>> = jobs
            .par_iter()
            .zip(decoded.par_iter().zip(analysed.par_iter()))
            .map(|((s, _), (p, a))| Some(lift(p.as_ref().ok()?, a.as_ref()?, s.unit.vector_inputs, s.unit.pixel)))
            .collect();
        say(format!("Lifted {n} shaders to SSA"), t);
        let t = Instant::now();
        lifted.par_iter_mut().zip(analysed.par_iter()).for_each(|(f, a)| {
            if let (Some(f), Some(a)) = (f.as_mut(), a.as_ref()) {
                simplify(f, a);
            }
        });
        say(format!("Simplified {n} shaders"), t);
        let t = Instant::now();
        let out: Vec<Result<std::sync::Arc<Vec<u8>>, String>> = jobs
            .par_iter()
            .zip(lifted.into_par_iter().zip(analysed.par_iter().zip(decoded.par_iter())))
            .map(|((s, link), (f, (a, p)))| {
                let (Some(mut f), Some(a)) = (f, a.as_ref()) else { return Err(p.as_ref().err().cloned().unwrap_or_else(|| "no program".into())) };
                let target = compile::target(&s.unit, link.clone()).map_err(|e| e.to_string())?;
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| emit::compile(&mut f, a, &target)))
                    .map_err(|_| "panicked".to_string())?
                    .map(std::sync::Arc::new)
                    .map_err(|e| e.to_string())
            })
            .collect();
        let bytes: usize = out.iter().filter_map(|r| r.as_ref().ok()).map(|d| d.len()).sum();
        let ok = out.iter().filter(|r| r.is_ok()).count();
        say(format!("Emitted signed DXIL for {} of {n} shaders ({:.1} MiB)", thousands(ok), bytes as f64 / (1 << 20) as f64), t);
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for why in out.iter().filter_map(|r| r.as_ref().err()) {
            *reasons.entry(why.chars().take(160).collect()).or_default() += 1;
        }
        let mut reasons: Vec<(String, usize)> = reasons.into_iter().collect();
        reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (why, n) in reasons.iter().take(5) {
            println!("Larp Engine:   {} not compiled: {why}", thousands(*n));
        }
        if std::env::var("EMIT_TIMES").is_ok() {
            let t: Vec<f64> = emit::TIMES.iter().map(|x| x.swap(0, Ordering::Relaxed) as f64 / 1e9).collect();
            let w: Vec<f64> = shader_compiler::dxil::write::WRITE_TIMES.iter().map(|x| x.swap(0, Ordering::Relaxed) as f64 / 1e9).collect();
            let p: Vec<f64> = shader_compiler::dxil::optimize::PASS.iter().map(|x| x.swap(0, Ordering::Relaxed) as f64 / 1e9).collect();
            println!("Larp Engine:   (optimizer: hoist {:.1}, numbering {:.1}, folding {:.1}, dead code {:.1}, load retyping {:.1})", p[0], p[1], p[2], p[3], p[4]);
            println!("Larp Engine:   (thread-seconds: lowering {:.1}, writing {:.1} of which optimizing {:.1} and bitcode {:.1}, validating and signing {:.1})", t[0], t[1], w[0], w[1], t[2]);
        }
        out
    })
}

enum Work<'a> {
    Graphics(&'a list::Record),
    Compute(&'a Shader),
}

#[allow(clippy::too_many_arguments)]
fn build(driver: &Driver, pack: &Pack, programs: &Programs, records: &[list::Record], shaders: &HashMap<u64, Shader>, compute: &[Shader], jobs: usize) {
    let t = Instant::now();
    let shader = |k: u64| shaders.get(&k);
    // The driver keeps what it compiled of each program, so the first pipeline of a vertex or mesh program (its
    // leader) pays for it and the rest of its group then take milliseconds. Leaders go biggest first; a group's
    // others wait for their leader, since side by side they would each compile the program again.
    let size = |k: u64| shader(k).map_or(0, |s| programs.get(s, Link::default()).map_or(0, |d| d.len()));
    let mut work: Vec<(usize, u64, Work)> = records.iter().map(|r| (size(r.vs) + size(r.ms) + shader(r.ps).map_or(0, |s| 4 * s.unit.code.len()), shader(r.vs.max(r.ms)).map_or(0, |s| s.id), Work::Graphics(r))).collect();
    work.extend(compute.iter().map(|s| (programs.get(s, Link::default()).map_or(0, |d| d.len()), s.id, Work::Compute(s))));
    let mut groups: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, (_, group, _)) in work.iter().enumerate() {
        groups.entry(*group).or_default().push(i);
    }
    let mut leaders: Vec<usize> = groups.values().map(|g| g[0]).collect();
    leaders.sort_by_key(|&i| std::cmp::Reverse(work[i].0));
    say(format!("Planned {} pipelines: {} programs lead, biggest first", thousands(work.len()), thousands(leaders.len())), t);

    let t = Instant::now();
    let (built, known, merged, failed, done) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let reasons: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
    let times = std::env::args().find_map(|a| a.strip_prefix("--times=").map(|p| Mutex::new(std::fs::File::create(p).expect("times file"))));
    let inflight: Mutex<HashSet<u64>> = Mutex::new(HashSet::new());
    let next = AtomicUsize::new(0);
    let ready: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let leading = AtomicUsize::new(leaders.len());
    let total = work.len();
    let fail = |why: String| {
        failed.fetch_add(1, Ordering::Relaxed);
        *reasons.lock().unwrap().entry(why.chars().take(160).collect()).or_default() += 1;
    };
    let line = |n: usize| {
            println!(
                "Larp Engine: {} / {} pipelines in {:.1} s ({} built, {} already in the pack, {} merged, {} failed)",
                thousands(n),
                thousands(total),
                t.elapsed().as_secs_f64(),
                thousands(built.load(Ordering::Relaxed)),
                thousands(known.load(Ordering::Relaxed)),
                thousands(merged.load(Ordering::Relaxed)),
                thousands(failed.load(Ordering::Relaxed))
            );
    };
    let report = |n: usize| {
        if n % REPORT_EVERY == 0 || n == total {
            line(n);
        }
    };
    let name = |w: &Work| match w {
        Work::Graphics(r) => format!("pipeline vs {:x} ms {:x} ps {:x}", r.vs, r.ms, r.ps),
        Work::Compute(s) => s.unit.name.clone(),
    };
    let one = |w: &Work| {
        let (key, made): (u64, Box<dyn Fn() -> windows::core::Result<Vec<u8>>>) = match w {
            Work::Graphics(r) => match load::describe(programs, &shader, r, driver.dynamic_bias) {
                Ok(desc) => {
                    let key = load::key(&desc, driver);
                    (key, Box::new(move || driver.build(&desc, None).and_then(|p| Driver::blob(&p))))
                }
                Err(why) => return fail(why),
            },
            Work::Compute(s) => match programs.get(s, Link::default()) {
                Ok(dxil) => {
                    let key = fnv(format!("{:x}|cs|{:x}", fnv(&dxil), driver.stamp).as_bytes());
                    (key, Box::new(move || driver.compute(&dxil, None).and_then(|p| Driver::blob(&p))))
                }
                Err(why) => return fail(format!("program: {why}")),
            },
        };
        if pack.has(pack::BLOB, key) {
            known.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if !inflight.lock().unwrap().insert(key) {
            merged.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let started = Instant::now();
        let result = made();
        let took = started.elapsed();
        let _ = pack.put(pack::TIME, key, &(took.as_millis() as u32).to_le_bytes());
        if took.as_secs() >= SLOW_SECONDS {
            println!("Larp Engine:   slow: {} took {:.1} s", name(w), took.as_secs_f64());
        }
        if let Some(f) = &times {
            use std::io::Write;
            let _ = writeln!(f.lock().unwrap(), "{}\t{}\t{}", name(w), took.as_millis(), started.duration_since(t).as_millis());
        }
        match result {
            Ok(blob) => {
                let _ = pack.put(pack::BLOB, key, &blob);
                built.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                let mut why = e.message();
                for m in driver.messages() {
                    why += &format!(" | {m}");
                }
                if failed.load(Ordering::Relaxed) < 5 {
                    println!("Larp Engine:   failed: {}: {why}", name(w));
                }
                let _ = pack.put(pack::FAIL, key, why.as_bytes());
                fail(why);
            }
        }
    };
    let finished = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut last = Instant::now();
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if last.elapsed().as_secs() >= TICK_SECONDS {
                    last = Instant::now();
                    line(done.load(Ordering::Relaxed));
                }
            }
        });
        let workers: Vec<_> = (0..jobs)
            .map(|_| {
                s.spawn(|| {
                    quiet();
                    loop {
                        let follower = ready.lock().unwrap().pop();
                        if let Some(i) = follower {
                            one(&work[i].2);
                            report(done.fetch_add(1, Ordering::Relaxed) + 1);
                            continue;
                        }
                        if let Some(&i) = leaders.get(next.fetch_add(1, Ordering::Relaxed)) {
                            one(&work[i].2);
                            report(done.fetch_add(1, Ordering::Relaxed) + 1);
                            ready.lock().unwrap().extend(groups[&work[i].1].iter().skip(1));
                            leading.fetch_sub(1, Ordering::Relaxed);
                            continue;
                        }
                        if leading.load(Ordering::Relaxed) == 0 && ready.lock().unwrap().is_empty() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                })
            })
            .collect();
        for w in workers {
            let _ = w.join();
        }
        finished.store(true, Ordering::Relaxed);
    });
    let mut reasons: Vec<(String, usize)> = reasons.into_inner().unwrap().into_iter().collect();
    reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (why, n) in reasons.iter().take(8) {
        println!("Larp Engine:   {} failed: {why}", thousands(*n));
    }
}
