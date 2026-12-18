//! Lowers a simplified program to DXIL: one PC thread per console lane, against the runtime interface in `abi`.

pub mod abi;
mod bind;
mod bvh;
mod carry;
mod compare;
mod esgs;
mod exchange;
mod context;
mod float;
pub mod flow;
mod format;
mod image;
mod int;
mod memory;
mod mesh;
mod metadata;
mod pixel;
mod vertex;
mod views;
mod wave;

use crate::cfg::Analysis;
use crate::corpus::{Compute, Declared, Geometry, Mesh, Pixel};
use crate::dxil::container::Stage;
use crate::dxil::module::Module;
use crate::ir::Function;

pub use context::Emitter;

/// Where each image and sampler descriptor's first word was loaded from (adds the address nodes to `f`).
pub fn descriptor_addresses(f: &mut Function) -> std::collections::HashMap<crate::ir::Value, crate::ir::Value> {
    bind::addresses(f)
}
pub use carry::carriable;
pub use views::ENABLED as BUFFER_VIEWS;
pub use mesh::{CAPTURE as MESH_CAPTURE, CAPTURE_WINDOW as MESH_CAPTURE_WINDOW, capture_slot as mesh_capture_slot};
pub use exchange::{RECORD as EXCHANGE_RECORD, trading};

/// The channels a pixel program reads of each attribute slot (for linking with its vertex or mesh stage).
pub fn attribute_reads(f: &Function, pixel: &Pixel) -> std::collections::BTreeMap<u8, u8> {
    let mut reads = std::collections::BTreeMap::new();
    for &v in f.blocks.iter().flat_map(|b| b.body.iter()) {
        if let crate::ir::Op::Interp(i) = f.op(v) {
            *reads.entry(pixel.slot(i.attribute)).or_insert(0u8) |= 1 << i.channel;
        }
    }
    reads
}

#[derive(Debug, Clone)]
pub enum Error {
    Unsupported(String),
    Internal(String),
    Invalid(String),
}

impl Error {
    pub fn unsupported(what: impl Into<String>) -> Self {
        Error::Unsupported(what.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Unsupported(w) => write!(f, "unsupported: {w}"),
            Error::Internal(w) => write!(f, "internal: {w}"),
            Error::Invalid(w) => write!(f, "invalid DXIL: {w}"),
        }
    }
}

impl Target {
    /// Programs that run as one-lane waves (the halves of a geometry pipeline).
    pub fn single_lane(&self) -> bool {
        self.export_stage || self.geometry.is_some()
    }
}

pub struct Target {
    pub stage: Stage,
    /// The console program's wave size; wave64 programs run each 32-lane half as its own wave.
    pub wave32: bool,
    pub compute: Option<Compute>,
    pub pixel: Option<Pixel>,
    pub mesh: Option<Mesh>,
    pub geometry: Option<Geometry>,
    /// The vertex half of a geometry pipeline: its shared-memory record is its output.
    pub export_stage: bool,
    /// The container's declared inputs and outputs (geometry pipelines map their records by them).
    pub declared_inputs: Vec<Declared>,
    pub declared_outputs: Vec<Declared>,
    /// The channels the paired pixel stage reads of each attribute slot, when known (link time).
    pub attribute_reads: Option<std::collections::BTreeMap<u8, u8>>,
    /// A pixel program's previous stage, when known (link time): where it writes each attribute slot, as its
    /// output signature row and component mask. The pixel inputs take the same places, and what it does not
    /// write reads as 0.
    pub pixel_inputs: Option<std::collections::BTreeMap<u8, (u32, u8)>>,
    /// User SGPRs of a graphics stage (compute ones come from `compute`).
    pub user_sgprs: u32,
    /// The program's own words, for data it reads relative to its code (`s_getpc`).
    pub code: Vec<u32>,
}

#[derive(Default, Clone, Copy)]
pub struct Features {
    pub wave_ops: bool,
    pub int64: bool,
    pub doubles: bool,
    pub resource_heap: bool,
    pub barycentrics: bool,
    pub typed_atomic64: bool,
    pub tiled: bool,
    pub stencil_ref: bool,
    pub sampler_heap: bool,
}

impl Features {
    /// The entry's shader flags (metadata) and the container's feature bits (SFI0).
    pub fn flags(&self) -> (u64, u64) {
        let mut flags = 0u64;
        let mut sfi = 0u64;
        let mut set = |on: bool, flag: u32, feature: u64| {
            if on {
                flags |= 1 << flag;
                sfi |= feature;
            }
        };
        set(self.doubles, 2, 0x1);
        set(self.stencil_ref, 11, 0x200);
        set(self.tiled, 12, 0x100);
        set(self.barycentrics, 22, 0x2_0000);
        set(self.typed_atomic64, 27, 0x40_0000);
        set(self.typed_atomic64 && self.resource_heap, 32, 0x1000_0000);
        set(self.wave_ops, 19, 0x4000);
        set(self.int64, 20, 0x8000);
        set(self.resource_heap, 30, 0x200_0000);
        set(self.sampler_heap, 31, 0x400_0000);
        (flags, sfi)
    }
}

/// Whether threads may see each other's memory (shared memory, or a buffer, global or image write).
pub(crate) fn shares(f: &Function) -> bool {
    use crate::ir::{Action, ImageAction, Op, Space};
    f.blocks.iter().flat_map(|b| b.body.iter()).any(|&v| match f.op(v) {
        Op::Memory(m) => m.space == Space::Shared || (matches!(m.space, Space::Buffer | Space::Global) && m.action != Action::Load),
        Op::Image(i) => matches!(i.action, ImageAction::Store | ImageAction::Atomic { .. }),
        _ => false,
    })
}

/// Mesh groups run as one warp of 32 threads looping over the console's halves when the halves never meet (no
/// shared memory or writes) or only meet in reads the lower half's round can pass up (see `carry`), and otherwise as two warps looping over the console's waves, trading values: the driver builds either many times
/// faster than the whole group.
fn lanes(target: &Target, e: &Emitter) -> u32 {
    let Some(mesh) = target.mesh else { return 1 };
    let threads: u32 = mesh.threads.iter().product();
    if target.wave32 || e.shares || threads % 64 != 0 || threads <= 64 && !e.trading.is_empty() || threads <= 32 {
        return 1;
    }
    let carried = e.trading.iter().all(|&v| carry::carriable(e.f, v));
    threads / if carried { 32 } else { 64 }
}

thread_local! {
    /// Console lanes each PC thread ran in this thread's last compiled program (see `lanes`).
    pub static LANES: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

/// Sign containers with their digest alone, without validating them (the validator still judges mesh programs
/// whose outputs may pass D3D's limit). Every program validates (`emit-census`); builds take the time back.
pub static SEAL_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const MESH_OUTPUT_LIMIT: u32 = 32 * 1024;

/// At least what a mesh program's outputs take at its maxima, which D3D limits to 32 KiB.
pub fn mesh_output_bytes(io: &pixel::Io, mesh: &Mesh) -> u32 {
    use crate::dxil::signature::vectors;
    (vectors(&io.outputs) * mesh.max_vertices.max(1) + vectors(&io.primitives) * mesh.max_primitives.max(1)) * 16
}

/// Nanoseconds spent lowering to DXIL, writing the module and container, and validating and signing.
pub static TIMES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Builds the signed DXIL container of one program.
pub fn compile(f: &mut Function, analysis: &Analysis, target: &Target) -> Result<Vec<u8>, Error> {
    let mut module = Module::new();
    let addresses = bind::addresses(f);
    let f = &*f;
    let uniform = crate::ir::uniform(f, analysis);
    let (main, features, io) = {
        let mut e = Emitter::new(f, &mut module, target, uniform);
        e.still = crate::ir::still(f);
        e.addresses = addresses;
        if !target.wave32 {
            e.trading = exchange::trading(f, analysis, &e.uniform);
        }
        e.shares = shares(f);
        e.lanes = lanes(target, &e);
        if e.lanes > 1 && e.lanes * 32 == target.mesh.map_or(0, |m| m.threads.iter().product()) {
            e.carried = std::mem::take(&mut e.trading).into_iter().collect();
            e.carried.sort_by_key(|v| v.0);
            e.carry_loops = e.carried.iter().any(|&v| analysis.loops.innermost[f.node(v).block as usize] != crate::cfg::NONE);
            if !carry::fits(&e) {
                e.trading = e.carried.drain(..).collect();
                e.carry_loops = false;
                e.lanes /= 2;
            }
        }
        if let Some(p) = &target.pixel {
            e.io = Some(pixel::plan(f, p, target.pixel_inputs.as_ref())?);
        } else if target.export_stage {
            e.io = Some(esgs::plan_export(f, &target.declared_outputs)?);
        } else if target.geometry.is_some() {
            e.io = Some(esgs::plan_geometry(&target.declared_inputs, &target.declared_outputs)?);
        } else if target.stage == Stage::Vertex {
            e.io = Some(vertex::plan(f)?);
        } else if target.mesh.is_some() {
            e.io = Some(mesh::plan(f, target.attribute_reads.as_ref())?);
        }
        let started = std::time::Instant::now();
        flow::body(&mut e, analysis)?;
        TIMES[0].fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        let features = e.features;
        let io = e.io.take();
        let lds = e.lds.map_or(0, |(_, dwords)| dwords * 4);
        let lanes = e.lanes;
        LANES.with(|l| l.set(lanes));
        (e.b.finish("main"), features, io.map(|io| (io, lds, lanes)))
    };
    let started = std::time::Instant::now();
    let (lds, lanes) = io.as_ref().map_or((0, 1), |&(_, l, n)| (l, n));
    let mut blob = metadata::container(&mut module, main, target, features, io.as_ref().map(|(io, _, _)| io), lds, lanes)?;
    TIMES[1].fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let estimate = io.as_ref().zip(target.mesh).map(|((io, _, _), m)| mesh_output_bytes(io, &m));
    let signed = if SEAL_ONLY.load(std::sync::atomic::Ordering::Relaxed) && estimate.is_none_or(|bytes| bytes <= MESH_OUTPUT_LIMIT) {
        crate::dxil::digest::seal(&mut blob);
        Ok(())
    } else {
        crate::dxil::validate::sign(&mut blob)
    };
    TIMES[2].fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    if let Err(why) = signed {
        if let Ok(path) = std::env::var("DXIL_FAIL_DUMP") {
            let _ = std::fs::write(path, &blob);
        }
        return Err(Error::Invalid(why));
    }
    Ok(blob)
}
