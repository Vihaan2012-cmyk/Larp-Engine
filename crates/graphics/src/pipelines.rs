//! Pipeline state objects and root signatures. A pipeline's programs and the driver's build of it come from
//! the pack `larp-build` made before play (`pipelines`): the game's description becomes the same record the
//! build listed, its programs are found by what they are, and the driver loads its own blob of the pipeline.
//! A pipeline missing from the pack is compiled and built now (slow, logged) and added to the pack.
//!
//! Every pipeline shares one PC root signature (`Service::driver.root`); the game's root signatures only say
//! how the console's driver lays out user data (`bindings`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use base::{gpu::gpu, log};
use pipelines::driver::Driver;
use pipelines::list::{Element, Record, State};
use pipelines::pack::Pack;
use pipelines::programs::{Programs, Shader};
use shader_compiler::compile::Link;
use shader_compiler::corpus;

use crate::bindings::Signature;
use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D12PipelineState", table: "D3D12PipelineState", slots: tables::D3D12_PIPELINE_STATE };
pub const ROOT_KIND: Kind = Kind { interface: "ID3D12RootSignature", table: "D3D12RootSignature", slots: tables::D3D12_ROOT_SIGNATURE };

pub struct Service {
    pub driver: Driver,
    pub pack: &'static Pack,
    programs: Programs<'static>,
}

// SAFETY: D3D12 objects are free-threaded; the pack and programs lock inside.
unsafe impl Send for Service {}
// SAFETY: as above.
unsafe impl Sync for Service {}

/// Where the pack is: `LARP_PACK`, beside larp.dll's game, or the workspace's `out\` above the game folder.
fn pack_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LARP_PACK") {
        return Some(PathBuf::from(p));
    }
    let game = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [game.join("pipelines.pack"), game.join("..").join("out").join("pipelines.pack")].into_iter().find(|p| p.exists())
}

pub fn service() -> Option<&'static Service> {
    static S: OnceLock<Option<Service>> = OnceLock::new();
    S.get_or_init(|| {
        let g = gpu()?;
        let device: ID3D12Device2 = g.device.cast().ok()?;
        let driver = match Driver::on(device, &g.adapter) {
            Ok(d) => d,
            Err(e) => {
                log::line(&format!("pipelines: no driver: {e}"));
                return None;
            }
        };
        let path = pack_path();
        let read_only = std::env::var_os("LARP_PACK_READ").is_some();
        let pack = path.as_ref().and_then(|p| if read_only { Pack::open_read(p).ok() } else { Pack::open(p).or_else(|_| Pack::open_read(p)).ok() });
        let pack = match pack {
            Some(p) => p,
            None => {
                log::line(&format!("pipelines: no pack ({path:?}): every pipeline is compiled now, into a new pack in the temporary folder"));
                Pack::open(&std::env::temp_dir().join("larp-pipelines.pack")).ok()?
            }
        };
        log::line(&format!("pipelines: pack {path:?} with {} records", pack.len()));
        let pack: &'static Pack = Box::leak(Box::new(pack));
        Some(Service { driver, pack, programs: Programs::new(pack) })
    })
    .as_ref()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Compute,
    Graphics { mesh: bool },
}

/// The console's packet (`m_Packet`, read by the header's inline `SetPipelineState`), then ours.
#[repr(C)]
pub struct Pipeline {
    packet: [u32; 8],
    pub stage: Stage,
    pub pc: Option<ID3D12PipelineState>,
    pub topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    /// The user dwords each stage's program reads (vertex or mesh, pixel; compute in the first).
    pub user: [u32; 2],
    pub name: String,
}

fn bytes<'a>(b: &D3D12_SHADER_BYTECODE) -> &'a [u8] {
    if b.pShaderBytecode.is_null() || b.BytecodeLength == 0 || b.BytecodeLength > 64 << 20 {
        return &[];
    }
    // SAFETY: the game's program bytes.
    unsafe { std::slice::from_raw_parts(b.pShaderBytecode as *const u8, b.BytecodeLength) }
}

/// The program in a console container (the first; a container holds one per stage it was built for).
fn shader(container: &[u8]) -> Option<Shader> {
    corpus::units("game", container).into_iter().next().map(Shader::new)
}

fn container_key(b: &[u8]) -> u64 {
    pipelines::list::fnv(b)
}

/// A graphics pipeline's parts as the game described them.
pub struct Graphics<'a> {
    pub vs: &'a [u8],
    pub ps: &'a [u8],
    pub ms: &'a [u8],
    pub other: Vec<&'static str>,
    pub state: State,
}

/// The state a pipeline starts from before its description (D3D12's defaults, as the build recorded them).
pub fn blank() -> State {
    let mut blend = D3D12_BLEND_DESC::default();
    for t in blend.RenderTarget.iter_mut() {
        *t = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
    }
    let op = D3D12_DEPTH_STENCILOP_DESC { StencilFailOp: D3D12_STENCIL_OP_KEEP, StencilDepthFailOp: D3D12_STENCIL_OP_KEEP, StencilPassOp: D3D12_STENCIL_OP_KEEP, StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS };
    State {
        blend,
        sample_mask: u32::MAX,
        raster: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_BACK, DepthClipEnable: true.into(), ..Default::default() },
        depth: D3D12_DEPTH_STENCIL_DESC1 {
            DepthEnable: true.into(),
            DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
            DepthFunc: D3D12_COMPARISON_FUNC_LESS,
            StencilEnable: false.into(),
            StencilReadMask: 0xFF,
            StencilWriteMask: 0xFF,
            FrontFace: op,
            BackFace: op,
            DepthBoundsTestEnable: false.into(),
        },
        strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
        topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        rtv: [DXGI_FORMAT_UNKNOWN; 8],
        targets: 0,
        dsv: DXGI_FORMAT_UNKNOWN,
        samples: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        inputs: Vec::new(),
    }
}

pub fn depth1(d: &D3D12_DEPTH_STENCIL_DESC) -> D3D12_DEPTH_STENCIL_DESC1 {
    D3D12_DEPTH_STENCIL_DESC1 {
        DepthEnable: d.DepthEnable,
        DepthWriteMask: d.DepthWriteMask,
        DepthFunc: d.DepthFunc,
        StencilEnable: d.StencilEnable,
        StencilReadMask: d.StencilReadMask,
        StencilWriteMask: d.StencilWriteMask,
        FrontFace: d.FrontFace,
        BackFace: d.BackFace,
        DepthBoundsTestEnable: false.into(),
    }
}

/// The game's input layout, names copied.
pub fn inputs(l: &D3D12_INPUT_LAYOUT_DESC) -> Vec<Element> {
    if l.pInputElementDescs.is_null() || l.NumElements > 64 {
        return Vec::new();
    }
    // SAFETY: the game's elements, their names strings.
    unsafe {
        std::slice::from_raw_parts(l.pInputElementDescs, l.NumElements as usize)
            .iter()
            .map(|e| Element {
                name: if e.SemanticName.is_null() { String::new() } else { std::ffi::CStr::from_ptr(e.SemanticName.0 as *const std::ffi::c_char).to_string_lossy().into_owned() },
                index: e.SemanticIndex,
                format: e.Format,
                slot: e.InputSlot,
                offset: e.AlignedByteOffset,
                per_instance: e.InputSlotClass == D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                step: e.InstanceDataStepRate,
            })
            .collect()
    }
}

fn publish(p: Pipeline, out: *mut *mut c_void) -> i32 {
    let ours = methods!(D3D12PipelineState {
        GetCachedBlob => get_cached_blob,
        SetOptionX => set_option,
    });
    let o = object::new(&KIND, &ours, p);
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

extern "system" fn get_cached_blob(_this: *mut Object<Pipeline>, out: *mut *mut c_void) -> i32 {
    if let Some(o) = unsafe { out.as_mut() } {
        *o = std::ptr::null_mut();
    }
    E_FAIL
}

extern "system" fn set_option(_this: *mut Object<Pipeline>, _kind: u32, _value: u64, _size: u32, _data: *const c_void) -> i32 {
    0
}

/// A graphics pipeline from its parts: always made (a pipeline that cannot be built draws nothing, logged).
pub fn graphics(g: Graphics, out: *mut *mut c_void) -> i32 {
    let started = Instant::now();
    let mesh = !g.ms.is_empty();
    let mut shaders: HashMap<u64, Shader> = HashMap::new();
    let mut key = |b: &[u8]| -> u64 {
        if b.is_empty() {
            return 0;
        }
        let k = container_key(b);
        if !shaders.contains_key(&k)
            && let Some(s) = shader(b)
        {
            shaders.insert(k, s);
        }
        k
    };
    let record = Record { vs: key(g.vs), ps: key(g.ps), ms: key(g.ms), state: g.state.clone() };
    let user = [
        shaders.get(&if mesh { record.ms } else { record.vs }).map_or(0, |s| s.unit.setup.user_sgprs()),
        shaders.get(&record.ps).map_or(0, |s| s.unit.setup.user_sgprs()),
    ];
    let mut name = format!("vs {:x} ms {:x} ps {:x}", record.vs, record.ms, record.ps);
    if crate::inspect::on() && std::env::var("LARP_STATE_NAMES").is_ok_and(|v| v == "1") {
        let d = &g.state.depth;
        name += &format!(
            " [stencil {} pass {} func {} mask {:x} blend {}]",
            d.StencilEnable.as_bool(),
            d.FrontFace.StencilPassOp.0,
            d.FrontFace.StencilFunc.0,
            g.state.blend.RenderTarget[0].RenderTargetWriteMask,
            g.state.blend.RenderTarget[0].BlendEnable.as_bool()
        );
    }
    if crate::inspect::on() {
        let st = &g.state;
        let rt = st.blend.RenderTarget[0];
        log::line(&format!(
            "inspect: {name}: {} targets {:?}, blend {} src {} dst {} op {} alpha {}/{}/{} mask {:#x}, independent {}, alpha-to-coverage {}, sample mask {:#x}, cull {} fill {}, depth {} stencil {}",
            st.targets,
            &st.rtv[..st.targets.min(8) as usize].iter().map(|f| f.0).collect::<Vec<_>>(),
            rt.BlendEnable.as_bool(), rt.SrcBlend.0, rt.DestBlend.0, rt.BlendOp.0, rt.SrcBlendAlpha.0, rt.DestBlendAlpha.0, rt.BlendOpAlpha.0,
            rt.RenderTargetWriteMask, st.blend.IndependentBlendEnable.as_bool(), st.blend.AlphaToCoverageEnable.as_bool(), st.sample_mask,
            st.raster.CullMode.0, st.raster.FillMode.0, st.depth.DepthEnable.as_bool(), st.depth.StencilEnable.as_bool()
        ));
        if std::env::var("LARP_SHOW").is_ok_and(|v| name.contains(v.as_str())) {
            for k in [record.vs, record.ps] {
                if let Some(sh) = shaders.get(&k) {
                    let u = &sh.unit;
                    if let Ok(program) = shader_compiler::decoder::Program::decode(&u.code, u.wave32) {
                        let analysis = shader_compiler::cfg::Analysis::of(&program);
                        let f = shader_compiler::lift::lift(&program, &analysis, u.vector_inputs, u.pixel);
                        let path = base::log::beside(&format!("larp-program-{k:x}.txt"));
                        let head = format!(
                            "setup {:?}\ninputs (ISG1) {:?}\noutputs (OSG1) {:?}\n\n",
                            u.setup,
                            shader_compiler::corpus::declared(&u.inputs),
                            shader_compiler::corpus::declared(&u.outputs)
                        );
                        let _ = std::fs::write(&path, format!("{head}{f}"));
                        log::line(&format!("inspect: program {k:x} written to {}", path.display()));
                    }
                }
            }
        }
        if st.depth.StencilEnable.as_bool() || st.depth.DepthEnable.as_bool() {
            let d = &st.depth;
            let face = |f: &D3D12_DEPTH_STENCILOP_DESC| format!("fail {} depthfail {} pass {} func {}", f.StencilFailOp.0, f.StencilDepthFailOp.0, f.StencilPassOp.0, f.StencilFunc.0);
            log::once(&format!("inspect depth {name} {:?}", (d.StencilEnable.as_bool(), d.FrontFace.StencilPassOp.0, d.FrontFace.StencilFunc.0, d.BackFace.StencilPassOp.0)), &format!(
                "inspect: {name} depth {} func {} write {} stencil {} rmask {:#x} wmask {:#x} front [{}] back [{}] dsv format {}",
                d.DepthEnable.as_bool(), d.DepthFunc.0, d.DepthWriteMask.0, d.StencilEnable.as_bool(), d.StencilReadMask, d.StencilWriteMask, face(&d.FrontFace), face(&d.BackFace), st.dsv.0
            ));
        }
        let inputs: Vec<String> = st.inputs.iter().map(|e| format!("{}{} fmt {} slot {} at {}", e.name, e.index, e.format.0, e.slot, e.offset)).collect();
        log::once(&format!("inspect inputs {name}"), &format!("inspect: {name} inputs: {}", inputs.join(", ")));
    }
    let pc = (|| -> Result<ID3D12PipelineState, String> {
        if !g.other.is_empty() {
            return Err(format!("stages {:?} are not translated", g.other));
        }
        let s = service().ok_or("no pipeline service")?;
        let desc = pipelines::load::describe(&s.programs, &|k| shaders.get(&k), &record, s.driver.dynamic_bias)?;
        let (p, packed) = pipelines::load::pipeline(s.pack, &s.driver, &desc)?;
        if !packed {
            log::line(&format!("pipelines: {name} was not in the pack: built now in {:.1} s", started.elapsed().as_secs_f64()));
        }
        Ok(p)
    })();
    let pc = match pc {
        Ok(p) => Some(p),
        Err(why) => {
            log::line(&format!("pipelines: {name}: {why} (its draws are left out)"));
            None
        }
    };
    publish(Pipeline { packet: [0; 8], stage: Stage::Graphics { mesh }, pc, topology: g.state.topology, user, name }, out)
}

/// A compute pipeline from a console program (its container, or its code and packet when deserialized).
fn compute(unit: Option<corpus::Unit>, name: String, out: *mut *mut c_void) -> i32 {
    let pc = (|| -> Result<(ID3D12PipelineState, u32), String> {
        let unit = unit.ok_or("no program in it")?;
        let user = unit.setup.user_sgprs();
        let s = service().ok_or("no pipeline service")?;
        let shader = Shader::new(unit);
        let dxil = s.programs.get(&shader, Link::default())?;
        let key = pipelines::list::fnv(format!("{:x}|cs|{:x}", pipelines::list::fnv(&dxil), s.driver.stamp).as_bytes());
        if let Some(blob) = s.pack.get(pipelines::pack::BLOB, key)
            && let Ok(p) = s.driver.compute(&dxil, Some(&blob))
        {
            return Ok((p, user));
        }
        let p = s.driver.compute(&dxil, None).map_err(|e| e.message())?;
        log::line(&format!("pipelines: compute {name} was not in the pack: built now"));
        if let Ok(blob) = Driver::blob(&p) {
            let _ = s.pack.put(pipelines::pack::BLOB, key, &blob).and_then(|_| s.pack.flush());
        }
        Ok((p, user))
    })();
    let (pc, user) = match pc {
        Ok((p, u)) => (Some(p), u),
        Err(why) => {
            log::line(&format!("pipelines: compute {name}: {why} (its dispatches are left out)"));
            (None, 0)
        }
    };
    publish(Pipeline { packet: [0; 8], stage: Stage::Compute, pc, topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED, user: [user, 0], name }, out)
}

/// `CreateComputePipelineState`.
pub fn compute_from_container(cs: &D3D12_SHADER_BYTECODE, out: *mut *mut c_void) -> i32 {
    let b = bytes(cs);
    if b.is_empty() {
        return E_INVALIDARG;
    }
    compute(corpus::units("game", b).into_iter().next(), format!("{:x}", container_key(b)), out)
}

/// `D3D12XBOX_DESERIALIZE_COMPUTE_PIPELINE_STATE`: root signature, packet, metadata, then the program's code.
#[repr(C)]
pub struct Deserialize {
    root: *mut c_void,
    packet: *const u8,
    packet_size: usize,
    metadata: *const u8,
    metadata_size: usize,
    code: *const u8,
    code_size: usize,
}

/// `DeserializeComputePipelineStateX`: a program the game saved from its own build, as code and packet.
pub fn deserialize_compute(desc: *const Deserialize, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let Some(d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    if d.code.is_null() || d.packet.is_null() || d.code_size > 16 << 20 || d.packet_size > 4096 {
        return E_INVALIDARG;
    }
    // SAFETY: the game's code and packet.
    let (code, packet) = unsafe { (std::slice::from_raw_parts(d.code, d.code_size), std::slice::from_raw_parts(d.packet, d.packet_size)) };
    let name = format!("cs-{:016x}", container_key(code));
    compute(corpus::deserialized(&name, code, packet), name, out)
}

/// A root signature object: how user data is laid out.
pub struct Root {
    pub sig: Arc<Signature>,
}

extern "system" fn get_compute_descriptor(_this: *mut Object<Root>, _out: *mut c_void, _size: *mut u32) -> i32 {
    log::once("compute descriptor", "graphics: GetComputeDescriptorX refused");
    E_FAIL
}

/// `CreateRootSignature`.
pub fn create_root(blob: *const u8, size: usize, out: *mut *mut c_void) -> i32 {
    if blob.is_null() || size == 0 || size > 1 << 20 {
        return E_INVALIDARG;
    }
    // SAFETY: the game's serialized root signature.
    let bytes = unsafe { std::slice::from_raw_parts(blob, size) };
    let Some(sig) = Signature::read(bytes) else {
        log::line(&format!("graphics: a root signature of {size} bytes does not read"));
        return E_INVALIDARG;
    };
    let ours = methods!(D3D12RootSignature { GetComputeDescriptorX => get_compute_descriptor });
    if sig.flags & 0x0300_0000 != 0 {
        log::once(&format!("root flags {:#x}", sig.flags), &format!("graphics: a root signature with console flags {:#x} (root data through memory)", sig.flags));
    }
    let o = object::new(&ROOT_KIND, &ours, Root { sig: Arc::new(sig) });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

pub fn root_of(p: *mut c_void) -> Option<Arc<Signature>> {
    object::cast::<Root>(p, &ROOT_KIND).map(|r| r.sig.clone())
}

pub fn of<'a>(p: *mut c_void) -> Option<&'a Pipeline> {
    object::cast::<Pipeline>(p, &KIND).map(|p| &*p)
}

#[cfg(test)]
mod tests {
    #[test]
    fn packet_is_where_the_console_reads_it() {
        assert_eq!(std::mem::offset_of!(super::Pipeline, packet), 0, "m_Packet right after the object header");
    }
}
