//! Mesh programs on the GPU against the interpreter: one group's exports (each lane's primitive, positions and
//! parameters), which the compiled program also writes to a capture view (`emit::MESH_CAPTURE`).

use std::collections::HashMap;

use rayon::prelude::*;
use shader_compiler::cfg::Analysis;
use shader_compiler::corpus::{self, Compute, Mesh, Setup, Unit};
use shader_compiler::decoder::Program;
use shader_compiler::dxil::container::Stage;
use shader_compiler::emit::{self, Target, abi};
use shader_compiler::interp::{self, Event, Status, World};
use shader_compiler::ir::{Function, ImageAction, Input, Op, Space};
use shader_compiler::lift::lift;
use shader_compiler::simplify::simplify;

use crate::gpu::{Gpu, Ran};
use crate::{BUDGET, SLOT_SHIFT, SLOTS, TIMEOUT_MS, WINDOW_BYTES, WINDOWS, key};

const LANES: usize = 128;
const SLOTS_PER_LANE: usize = 16;
const UNTOUCHED: u32 = 0xCAFE_F00D;

struct Job {
    name: String,
    dxil: Vec<u8>,
    mesh: Mesh,
    code: Vec<u32>,
    /// Per world: its seed and each lane's last export per capture slot.
    worlds: Vec<(u64, Vec<HashMap<u32, [Option<u32>; 4]>>)>,
    lanes_per_thread: bool,
}

fn unsupported(f: &Function) -> Option<&'static str> {
    for &v in f.inputs.iter().chain(f.blocks.iter().flat_map(|b| b.body.iter())) {
        let why = match f.op(v) {
            Op::Image(i) if i.action == ImageAction::Intersect => "ray tracing",
            Op::Image(_) => "images",
            Op::Interp(_) | Op::VertexFetch => "graphics operations",
            Op::Machine(_) => "unmodelled instructions",
            Op::GetRegister(_) | Op::Input(Input::Hardware(_)) => "hardware registers",
            Op::Memory(m) if m.space == Space::Scratch => "scratch",
            Op::Memory(m) if m.space == Space::Shared => "shared memory",
            _ => continue,
        };
        return Some(why);
    }
    None
}

fn world(seed: u64, code: &[u32], mesh: Mesh) -> World {
    let mut w = World::new(seed, code.to_vec(), false);
    let compute = Compute { threads: mesh.threads, rsrc2: 0 };
    w.gpu = Some(interp::Gpu { windows: WINDOWS, window_bytes: WINDOW_BYTES, compute, descriptors: HashMap::new(), slots: (0, SLOT_SHIFT, SLOTS), formats: None, mesh: Some(mesh) });
    w
}

fn prepare(unit: &Unit, seeds: u64) -> Result<Job, String> {
    let Setup::Mesh(mesh) = unit.setup else { return Err("not mesh".into()) };
    if mesh.threads.iter().product::<u32>() as usize != LANES {
        return Err("not 128 threads".into());
    }
    let program = Program::decode(&unit.code, unit.wave32).map_err(|e| format!("decode: {e:?}"))?;
    let analysis = Analysis::of(&program);
    let lifted = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    if let Some(why) = unsupported(&lifted) {
        return Err(why.into());
    }
    let mut f = lifted.clone();
    simplify(&mut f, &analysis);
    let target = Target {
        stage: Stage::Mesh,
        wave32: unit.wave32,
        compute: None,
        pixel: None,
        mesh: Some(mesh),
        geometry: None,
        export_stage: false,
        declared_inputs: corpus::declared(&unit.inputs),
        declared_outputs: corpus::declared(&unit.outputs),
        attribute_reads: None,
        pixel_inputs: None,
        user_sgprs: mesh.user_sgprs,
        code: unit.code.clone(),
    };
    let dxil = emit::compile(&mut f, &analysis, &target).map_err(|e| "compile: ".to_string() + e.to_string().split(':').next().unwrap_or(""))?;
    let lanes_per_thread = emit::LANES.with(|l| l.get()) == 4;
    let mut worlds = Vec::new();
    for seed in 0..seeds {
        let w = world(seed, &unit.code, mesh);
        let group = interp::Group { threads: LANES as u32, halves: false, reverse: false, trading: None };
        let o = interp::run_group(&lifted, &analysis, &w, group, BUDGET);
        if o.status != Status::Done || o.doubtful.is_some() {
            continue;
        }
        let mut lanes = vec![HashMap::new(); LANES];
        for (l, events) in o.every.iter().enumerate().take(LANES) {
            for e in events {
                if let Event::Export { target, values } = e
                    && let Some(slot) = emit::mesh_capture_slot(*target)
                {
                    lanes[l].insert(slot, *values);
                }
            }
        }
        worlds.push((seed, lanes));
    }
    if worlds.is_empty() {
        return Err("no world the interpreter can settle".into());
    }
    Ok(Job { name: unit.name.clone(), dxil, mesh, code: unit.code.clone(), worlds, lanes_per_thread })
}

fn check(gpu: &mut Gpu, job: &Job) -> windows::core::Result<Result<usize, String>> {
    let window_words = (WINDOW_BYTES / 4) as usize;
    let mut close_words = 0;
    for (seed, expected) in &job.worlds {
        let w = world(*seed, &job.code, job.mesh);
        let mut initial: Vec<u32> = (0..WINDOWS as usize * window_words).map(|i| interp::initial(&w, key(i))).collect();
        initial.extend(std::iter::repeat_n(UNTOUCHED, window_words));
        let mut root = [0u32; abi::ROOT_DWORDS as usize];
        for n in 8..8 + job.mesh.user_sgprs {
            root[n as usize] = w.word(&[1, n as u64]);
        }
        root[abi::MEMORY_BASE as usize] = 0;
        root[abi::MEMORY_WINDOWS as usize] = WINDOWS;
        root[abi::RESOURCE_HEAP as usize] = 0;
        root[abi::RESOURCE_SHIFT as usize] = SLOT_SHIFT;
        let after = match gpu.run_mesh(&job.dxil, &initial, &root, TIMEOUT_MS)? {
            Ran::Memory(m, _) => m,
            Ran::Rejected(why) => return Ok(Err(format!("driver rejected: {why}"))),
            Ran::Hung(why) => return Ok(Err(format!("hung: {why}"))),
        };
        let capture = &after[WINDOWS as usize * window_words..];
        let mut differ = Vec::new();
        for (lane, slots) in expected.iter().enumerate() {
            for slot in 0..SLOTS_PER_LANE as u32 {
                for c in 0..4usize {
                    let got = capture[(lane * SLOTS_PER_LANE + slot as usize) * 4 + c];
                    let want = slots.get(&slot).map(|v| v[c]);
                    let ok = match want {
                        Some(Some(x)) if x == got => true,
                        Some(Some(x)) if crate::close(x, got) => {
                            close_words += 1;
                            true
                        }
                        Some(Some(_)) => false,
                        Some(None) => true,
                        None => got == UNTOUCHED,
                    };
                    if !ok && differ.len() < 6 {
                        differ.push(format!("world {seed} lane {lane} slot {slot}.{c}: expected {want:x?}, GPU {got:#x}"));
                    }
                }
            }
        }
        if !differ.is_empty() {
            return Ok(Err(differ.join("\n    ")));
        }
    }
    Ok(Ok(close_words))
}

pub fn run(root: &std::path::Path, filter: &str, seeds: u64, limit: usize, threads: usize) {
    emit::MESH_CAPTURE.store(true, std::sync::atomic::Ordering::Relaxed);
    let units: Vec<Unit> = corpus::load(root).into_iter().filter(|u| u.name.contains(filter) && matches!(u.setup, Setup::Mesh(_))).collect();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
    let mut gpu = Gpu::new(WINDOWS + 1, WINDOW_BYTES, SLOTS).expect("a D3D12 device with shader model 6.6");
    let started = std::time::Instant::now();
    let mut skipped: std::collections::BTreeMap<String, usize> = Default::default();
    let (mut same, mut close, mut checked, mut looped) = (0, 0, 0, 0);
    let mut failures = Vec::new();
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
            looped += job.lanes_per_thread as usize;
            match check(&mut gpu, &job) {
                Ok(Ok(0)) => same += 1,
                Ok(Ok(_)) => close += 1,
                Ok(Err(why)) => {
                    failures.push(format!("{}{}\n    {why}", job.name, if job.lanes_per_thread { " (32 threads)" } else { "" }));
                    if !gpu.alive() {
                        println!("device lost; stopping");
                        break 'chunks;
                    }
                }
                Err(e) => failures.push(format!("{}\n    D3D12 error: {e}", job.name)),
            }
        }
    }
    for f in failures.iter().take(std::env::var("SHOW").ok().and_then(|s| s.parse().ok()).unwrap_or(40)) {
        println!("{f}");
    }
    println!("{checked} mesh programs run on the GPU ({looped} as 32 threads) in {:.1?}: {same} match exactly, {close} within float tolerance, {} differ", started.elapsed(), failures.len());
    println!("not run: {skipped:?}");
}
