//! Runs compiled compute programs on this PC's GPU and compares the memory they leave with what the reference
//! interpreter says the console program leaves: `shader-check <root> [name filter] [worlds] [limit]`.

mod gpu;
mod mesh;
mod textures;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::path::PathBuf;
use std::time::Instant;

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Compute, Setup, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::dxil::container::Stage;
use shader_compiler::emit::{self, Target, abi};
use shader_compiler::interp::texture::{self, Format, Use};
use shader_compiler::interp::{self, Cell, Key, Status, World};
use shader_compiler::ir::{Function, ImageAction, Input, Op, Space, Value};
use shader_compiler::lift::lift;
use shader_compiler::simplify::simplify;

use gpu::{Gpu, Ran};

const WINDOWS: u32 = 4;
const WINDOW_BYTES: u32 = 256 * 1024;
const BUDGET: u64 = 1_000_000;
const TIMEOUT_MS: u32 = 4000;
/// Texture slots: one per 32 bytes of console address from 0, as many as the first window holds.
const SLOT_SHIFT: u32 = 5;
const SLOTS: u32 = WINDOW_BYTES >> SLOT_SHIFT;

struct Job {
    name: String,
    dxil: Vec<u8>,
    code: Vec<u32>,
    compute: Compute,
    worlds: Vec<Settled>,
    /// A wave64 program whose result changes when its halves run apart, as they do on PC.
    needs_wave64: bool,
}

/// One world's expectation: memory after, and the texture slots used (with the view each gets).
struct Settled {
    seed: u64,
    memory: HashMap<Key, Cell>,
    textures: BTreeMap<u32, (Use, Format)>,
    descriptors_seen: bool,
}

/// Memory after both turn orders of the waves: cells the order decides are undefined. With `pc` (the compiled
/// program's trades), a wave64 program runs as the compiled program does: halves that trade where it trades.
fn settled(f: &Function, analysis: &Analysis, w: &World, threads: u32, pc: Option<&HashSet<Value>>) -> Result<(HashMap<Key, Cell>, BTreeMap<u32, Use>), &'static str> {
    let group = |reverse| interp::Group { threads, halves: pc.is_some(), reverse, trading: pc };
    let runs = [false, true].map(|reverse| interp::run_group(f, analysis, w, group(reverse), BUDGET));
    if runs.iter().any(|o| o.status == Status::Deadlock) {
        return Err("deadlock");
    }
    if env::var("DEBUG_STEPS").is_ok() {
        for o in &runs {
            eprintln!("pc {}: {:?} {:?} {} steps", pc.is_some(), o.status, o.doubtful, o.steps);
        }
    }
    if runs.iter().any(|o| o.status == Status::OutOfSteps) {
        return Err("out of steps");
    }
    if runs.iter().any(|o| o.doubtful.is_some()) {
        return Err("doubtful");
    }
    let [a, b] = runs;
    interp::NUDGE.with(|n| n.set(true));
    let nudged = interp::run_group(f, analysis, w, group(false), BUDGET);
    interp::NUDGE.with(|n| n.set(false));
    let mut uses = a.textures.clone();
    for (&slot, &u) in &b.textures {
        texture::merge(&mut uses, slot, u);
    }
    let keys: Vec<Key> = a.memory.keys().chain(b.memory.keys()).copied().collect();
    let mut memory = HashMap::new();
    for key in keys {
        let initial = Cell { value: interp::initial(w, key), undefined: false };
        let (x, y) = (a.memory.get(&key).copied().unwrap_or(initial), b.memory.get(&key).copied().unwrap_or(initial));
        memory.insert(key, Cell { value: x.value, undefined: x.undefined || y.undefined || x.value != y.value });
    }
    if nudged.status == Status::Done {
        let keys: Vec<Key> = memory.keys().chain(nudged.memory.keys()).copied().collect();
        for key in keys {
            let initial = Cell { value: interp::initial(w, key), undefined: false };
            let z = nudged.memory.get(&key).copied().unwrap_or(initial);
            let x = memory.entry(key).or_insert(initial);
            if z.value != x.value {
                x.undefined = true;
            }
        }
    }
    Ok((memory, uses))
}

/// Whether two settled memories disagree on a cell both define.
fn disagree(a: &HashMap<Key, Cell>, b: &HashMap<Key, Cell>, w: &World) -> bool {
    a.keys().chain(b.keys()).any(|key| {
        let initial = Cell { value: interp::initial(w, *key), undefined: false };
        let (x, y) = (a.get(key).copied().unwrap_or(initial), b.get(key).copied().unwrap_or(initial));
        let differ = !x.undefined && !y.undefined && x.value != y.value;
        if differ && env::var("DEBUG_STEPS").is_ok() {
            eprintln!("differs at {}:{:#x}: console {:#x}, PC {:#x}", key.0, key.1, x.value, y.value);
        }
        differ
    })
}

/// Why a program is not checked on the GPU (yet), if it is not.
fn unsupported(f: &Function) -> Option<&'static str> {
    let nodes = f.inputs.iter().chain(f.blocks.iter().flat_map(|b| b.body.iter()));
    for &v in nodes {
        let why = match f.op(v) {
            Op::Image(i) if matches!(i.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod) => "image sampling",
            Op::Image(i) if i.action == ImageAction::Intersect => "ray tracing",
            Op::Image(i) if !texture::supported(i.dim) => "image dimensions",
            Op::Interp(_) | Op::Export(_) | Op::VertexFetch | Op::Message(_) => "graphics operations",
            Op::Machine(_) => "unmodelled instructions",
            Op::GetRegister(_) | Op::Input(Input::Hardware(_)) => "hardware registers",
            Op::Memory(m) if m.space == Space::Scratch => "scratch",
            _ => continue,
        };
        return Some(why);
    }
    None
}

fn world(seed: u64, code: &[u32], compute: Compute, descriptors: HashMap<Value, Value>, formats: Option<HashMap<u32, Format>>) -> World {
    let mut w = World::new(seed, code.to_vec(), false);
    w.gpu = Some(interp::Gpu { windows: WINDOWS, window_bytes: WINDOW_BYTES, compute, descriptors, slots: (0, SLOT_SHIFT, SLOTS), formats, mesh: None });
    w
}

/// Settles a world twice: once to find the texture slots and their uses, then with each slot's view fixed.
fn settle_with_textures(f: &Function, analysis: &Analysis, seed: u64, unit: &Unit, cs: Compute, descriptors: &HashMap<Value, Value>, threads: u32, pc: Option<&HashSet<Value>>) -> Result<(HashMap<Key, Cell>, BTreeMap<u32, (Use, Format)>), &'static str> {
    let first = world(seed, &unit.code, cs, descriptors.clone(), None);
    let (memory, uses) = settled(f, analysis, &first, threads, pc)?;
    if uses.is_empty() {
        return Ok((memory, BTreeMap::new()));
    }
    if uses.values().any(|u| u.dim.is_none()) {
        return Err("doubtful");
    }
    let formats: HashMap<u32, Format> = uses.iter().map(|(&slot, &u)| (slot, texture::format(slot, u))).collect();
    let second = world(seed, &unit.code, cs, descriptors.clone(), Some(formats.clone()));
    let (memory, uses) = settled(f, analysis, &second, threads, pc)?;
    if uses.keys().any(|slot| !formats.contains_key(slot)) {
        return Err("doubtful");
    }
    Ok((memory, uses.into_iter().map(|(slot, u)| (slot, (u, formats[&slot]))).collect()))
}

/// The program as compiled (simplified) and the operations its halves trade on PC.
fn as_compiled(program: &Program, analysis: &Analysis, unit: &Unit, threads: u32) -> (Function, HashSet<Value>, HashMap<Value, Value>) {
    let mut f = lift(program, analysis, unit.vector_inputs, unit.pixel);
    simplify(&mut f, analysis);
    let descriptors = emit::descriptor_addresses(&mut f);
    let trading = if threads > 32 { emit::trading(&f, analysis, &shader_compiler::ir::uniform(&f, analysis)) } else { HashSet::new() };
    if env::var("DEBUG_STEPS").is_ok() {
        let mut t: Vec<u32> = trading.iter().map(|v| v.0).collect();
        t.sort();
        eprintln!("threads {threads} trading {t:?}");
    }
    (f, trading, descriptors)
}

fn prepare(unit: &Unit, seeds: u64) -> Result<Job, String> {
    let Setup::Compute(cs) = unit.setup else { return Err("not compute".into()) };
    let program = Program::decode(&unit.code, unit.wave32).map_err(|e| format!("decode: {e:?}"))?;
    let analysis = Analysis::of(&program);
    let mut lifted = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    if let Some(why) = unsupported(&lifted) {
        return Err(why.into());
    }
    let descriptors = emit::descriptor_addresses(&mut lifted);
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    simplify(&mut f, &analysis);
    let target = Target {
        stage: Stage::Compute,
        wave32: unit.wave32,
        compute: Some(cs),
        pixel: None,
        mesh: None,
        geometry: None,
        export_stage: false,
        declared_inputs: corpus::declared(&unit.inputs),
        declared_outputs: corpus::declared(&unit.outputs),
        attribute_reads: None,
        pixel_inputs: None,
        user_sgprs: 0,
        code: unit.code.clone(),
    };
    let dxil = emit::compile(&mut f, &analysis, &target).map_err(|e| "compile: ".to_string() + e.to_string().split(':').next().unwrap_or(""))?;
    let threads = cs.threads.iter().product::<u32>();
    let compiled = (!unit.wave32).then(|| as_compiled(&program, &analysis, unit, threads));
    let mut worlds = Vec::new();
    let mut needs_wave64 = false;
    for seed in 0..seeds {
        let Ok((console, textures)) = settle_with_textures(&lifted, &analysis, seed, unit, cs, &descriptors, threads, None) else { continue };
        let entry = |memory| Settled { seed, memory, textures: textures.clone(), descriptors_seen: !descriptors.is_empty() };
        let Some((f, trading, pc_descriptors)) = &compiled else {
            worlds.push(entry(console));
            continue;
        };
        let pc = match settle_with_textures(f, &analysis, seed, unit, cs, pc_descriptors, threads, Some(trading)) {
            Ok((pc, _)) => pc,
            Err("deadlock") => return Err("wave64: halves would deadlock on PC".into()),
            Err("out of steps") => return Err("wave64: would not finish on PC".into()),
            Err(_) => continue,
        };
        let w = world(seed, &unit.code, cs, HashMap::new(), None);
        if disagree(&console, &pc, &w) {
            needs_wave64 = true;
            worlds.push(entry(pc));
        } else {
            worlds.push(entry(console));
        }
    }
    if worlds.is_empty() {
        return Err("no world the interpreter can settle".into());
    }
    Ok(Job { name: unit.name.clone(), dxil, code: unit.code.clone(), compute: cs, worlds, needs_wave64 })
}

fn key(i: usize) -> Key {
    let dwords = (WINDOW_BYTES / 4) as usize;
    (0, ((i / dwords) as u64) << 32 | (4 * (i % dwords)) as u64)
}

fn close(a: u32, b: u32) -> bool {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    if x.is_nan() && y.is_nan() {
        return true;
    }
    let nan16 = |h: u32| h >> 10 & 31 == 31 && h & 1023 != 0;
    if [0, 16].iter().all(|&s| (a >> s & 0xFFFF) == (b >> s & 0xFFFF) || nan16(a >> s & 0xFFFF) && nan16(b >> s & 0xFFFF)) {
        return true;
    }
    x.is_finite() && y.is_finite() && ((x - y).abs() <= 1e-6 || (x - y).abs() <= 1e-4 * x.abs().max(y.abs()))
}

enum Verdict {
    Same,
    Close(usize),
    Differ(Vec<String>),
    Rejected(String),
    Hung(String),
}

fn check(gpu: &mut Gpu, job: &Job) -> windows::core::Result<Verdict> {
    let total = (WINDOWS * WINDOW_BYTES / 4) as usize;
    let mut close_words = 0;
    for settled in &job.worlds {
        let (seed, memory) = (&settled.seed, &settled.memory);
        let _ = settled.descriptors_seen;
        let w = world(*seed, &job.code, job.compute, HashMap::new(), None);
        let initial: Vec<u32> = (0..total).map(|i| interp::initial(&w, key(i))).collect();
        let mut root = [0u32; abi::ROOT_DWORDS as usize];
        for n in 0..job.compute.user_sgprs() {
            root[n as usize] = w.word(&[1, n as u64]);
        }
        root[abi::MEMORY_BASE as usize] = 0;
        root[abi::MEMORY_WINDOWS as usize] = WINDOWS;
        root[abi::RESOURCE_HEAP as usize] = 0;
        root[abi::RESOURCE_SHIFT as usize] = SLOT_SHIFT;
        let jobs: Vec<textures::Job> = settled
            .textures
            .iter()
            .map(|(&slot, &(u, format))| {
                let dim = u.dim.unwrap();
                let [x, y, z] = texture::size(dim);
                let comps = format.components();
                let data = (0..x * y * z).flat_map(|i| (0..comps).map(move |c| (i, c))).map(|(i, c)| texture::stored(&w, slot, format, i, c)).collect();
                textures::Job { slot, dim, format, data, writes: u.writes || u.atomics }
            })
            .collect();
        let (after, written) = match gpu.run(&job.dxil, &initial, &root, &jobs, TIMEOUT_MS)? {
            Ran::Memory(m, t) => (m, t),
            Ran::Rejected(why) => return Ok(Verdict::Rejected(why)),
            Ran::Hung(why) => return Ok(Verdict::Hung(why)),
        };
        let mut differ = Vec::new();
        for (i, &got) in after.iter().enumerate() {
            let expected = memory.get(&key(i)).copied().unwrap_or(Cell { value: initial[i], undefined: false });
            if expected.undefined || expected.value == got {
                continue;
            }
            if close(expected.value, got) {
                close_words += 1;
                continue;
            }
            if differ.len() < 6 {
                let (window, offset) = (i / (WINDOW_BYTES as usize / 4), 4 * (i % (WINDOW_BYTES as usize / 4)));
                differ.push(format!("world {seed} window {window} +{offset:#x}: expected {:#010x}, GPU {got:#010x} (was {:#010x})", expected.value, initial[i]));
            }
        }
        for (j, got) in jobs.iter().zip(&written) {
            let Some(got) = got else { continue };
            let comps = j.format.components() as usize;
            for (i, &g) in got.iter().enumerate() {
                let (index, comp) = ((i / comps) as u32, (i % comps) as u32);
                let k = (3u8, (j.slot as u64) << 32 | (index as u64) << 2 | comp as u64);
                let expected = memory.get(&k).copied().unwrap_or(Cell { value: j.data[i], undefined: false });
                if expected.undefined || expected.value == g {
                    continue;
                }
                if j.format == Format::Rgba32Float && close(expected.value, g) {
                    close_words += 1;
                    continue;
                }
                if differ.len() < 6 {
                    differ.push(format!("world {seed} texture slot {} ({:?}) texel {index} component {comp}: expected {:#x}, GPU {g:#x} (was {:#x})", j.slot, j.format, expected.value, j.data[i]));
                }
            }
        }
        if !differ.is_empty() {
            return Ok(Verdict::Differ(differ));
        }
    }
    Ok(if close_words > 0 { Verdict::Close(close_words) } else { Verdict::Same })
}

/// Every wave64 compute program, images and all, on the CPU: does it run as compiled for PC (halves that trade
/// where the compiled program trades) to the console's result, without deadlock or hang?
fn halves_census(units: &[Unit], seeds: u64) {
    let verdicts: Vec<(String, &'static str)> = units
        .par_iter()
        .filter(|u| !u.wave32)
        .filter_map(|u| {
            let Setup::Compute(cs) = u.setup else { return None };
            let program = Program::decode(&u.code, false).ok()?;
            let analysis = Analysis::of(&program);
            let f = lift(&program, &analysis, u.vector_inputs, u.pixel);
            let threads = cs.threads.iter().product::<u32>();
            let (compiled, trading, _) = as_compiled(&program, &analysis, u, threads);
            let mut verdict = "same";
            for seed in 0..seeds {
                let w = world(seed, &u.code, cs, HashMap::new(), None);
                let Ok((console, _)) = settled(&f, &analysis, &w, threads, None) else {
                    verdict = if verdict == "same" { "unsettled" } else { verdict };
                    continue;
                };
                match settled(&compiled, &analysis, &w, threads, Some(&trading)) {
                    Err("deadlock") => {
                        verdict = "deadlocks on PC";
                        break;
                    }
                    Err("out of steps") => {
                        verdict = "hangs on PC";
                        break;
                    }
                    Err(_) => verdict = if verdict == "same" { "unsettled" } else { verdict },
                    Ok((pc, _)) if disagree(&console, &pc, &w) => verdict = "differs on PC",
                    _ => {}
                }
            }
            Some((u.name.clone(), verdict))
        })
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, v) in &verdicts {
        *counts.entry(v).or_default() += 1;
    }
    for (name, v) in verdicts.iter().filter(|(_, v)| *v != "same" && *v != "unsettled") {
        println!("{v}: {name}");
    }
    println!("wave64 compute programs: {counts:?}");
}

fn main() {
    emit::BUFFER_VIEWS.store(false, std::sync::atomic::Ordering::Relaxed);
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let filter = env::args().nth(2).unwrap_or_default();
    let seeds = env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(2);
    let limit = env::args().nth(4).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
    let names: Option<HashSet<String>> = filter.strip_prefix('@').map(|p| std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect());
    let units: Vec<Unit> = corpus::load(&root).into_iter().filter(|u| names.as_ref().map_or(u.name.contains(&filter), |n| n.contains(&u.name)) && matches!(u.setup, Setup::Compute(_))).collect();
    let threads = env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get() / 2).max(1));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
    if env::var("MESH").is_ok() {
        return mesh::run(&root, &filter, seeds, limit, threads);
    }
    if env::var("HALVES").is_ok() {
        return pool.install(|| halves_census(&units, seeds));
    }
    let cpu_only = env::var("CPU_ONLY").is_ok();
    let mut gpu = (!cpu_only).then(|| Gpu::new(WINDOWS, WINDOW_BYTES, SLOTS).expect("a D3D12 device with shader model 6.6"));
    let started = Instant::now();
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let (mut same, mut close_programs, mut close_words, mut checked) = (0, 0, 0, 0);
    let mut failures: Vec<String> = Vec::new();
    let mut wave64: Vec<String> = Vec::new();
    let mut textured = 0usize;
    'chunks: for chunk in units.chunks(64) {
        let jobs: Vec<Result<Job, String>> = pool.install(|| chunk.par_iter().map(|u| std::panic::catch_unwind(|| prepare(u, seeds)).unwrap_or_else(|_| Err("panicked".into()))).collect());
        for job in jobs {
            let job = match job {
                Ok(j) => j,
                Err(why) => {
                    *skipped.entry(why).or_default() += 1;
                    continue;
                }
            };
            if checked >= limit {
                break 'chunks;
            }
            checked += 1;
            textured += job.worlds.iter().any(|w| !w.textures.is_empty()) as usize;
            if job.needs_wave64 {
                wave64.push(job.name.clone());
            }
            let Some(gpu) = gpu.as_mut() else { continue };
            match check(gpu, &job) {
                Ok(Verdict::Same) => same += 1,
                Ok(Verdict::Close(n)) => {
                    close_programs += 1;
                    close_words += n;
                }
                Ok(Verdict::Differ(d)) => failures.push(format!("{}\n    {}", job.name, d.join("\n    "))),
                Ok(Verdict::Rejected(why)) => failures.push(format!("{}\n    driver rejected: {why}", job.name)),
                Ok(Verdict::Hung(why)) => {
                    failures.push(format!("{}\n    hung: {why}", job.name));
                    if !gpu.alive() {
                        println!("device lost; stopping");
                        break 'chunks;
                    }
                }
                Err(e) => failures.push(format!("{}\n    D3D12 error: {e}", job.name)),
            }
        }
    }
    for f in failures.iter().take(env::var("SHOW").ok().and_then(|s| s.parse().ok()).unwrap_or(40)) {
        println!("{f}");
    }
    println!(
        "{checked} programs run on the GPU in {:.1?}: {same} match exactly, {close_programs} within float tolerance ({close_words} words), {} differ",
        started.elapsed(),
        failures.len()
    );
    println!("programs with textures: {textured}");
    println!("not run: {skipped:?}");
    println!("wave64 programs whose PC result differs from the console (checked against the PC model) ({}): {wave64:?}", wave64.len());
}
