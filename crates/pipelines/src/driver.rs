//! Pipelines made by the D3D12 driver from a `Desc`: the root signature every compiled program shares, a
//! pipeline state stream per pipeline, and the blob the driver keeps (so a later start skips its compile).

use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory4};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::core::{Interface, PCSTR, Result};

use shader_compiler::emit::abi;

use crate::desc::Desc;

pub struct Driver {
    pub device: ID3D12Device2,
    /// Compute pipelines' root signature.
    pub root: ID3D12RootSignature,
    /// Graphics pipelines' root signature: each stage its own root constants (see `graphics_root_signature`).
    pub graphics_root: ID3D12RootSignature,
    /// The adapter and its driver version: a blob only loads into the driver that made it.
    pub stamp: u64,
    /// The adapter's name.
    pub adapter: String,
    /// Depth bias can be set at draw time (pipelines then leave it out).
    pub dynamic_bias: bool,
}

/// Root signatures change what the driver builds: part of every pipeline's blob key.
pub const ROOT_VERSION: u32 = 4;

fn serialize(device: &ID3D12Device, params: &[D3D12_ROOT_PARAMETER1], flags: D3D12_ROOT_SIGNATURE_FLAGS) -> Result<ID3D12RootSignature> {
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED | flags,
                ..Default::default()
            },
        },
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    if let Err(e) = unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) } {
        let text = error.map(|b| unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned() }).unwrap_or_default();
        return Err(windows::core::Error::new(e.code(), text));
    }
    let blob = blob.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) };
    unsafe { device.CreateRootSignature(0, bytes) }
}

fn constants(visibility: D3D12_SHADER_VISIBILITY) -> D3D12_ROOT_PARAMETER1 {
    D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: abi::ROOT_DWORDS } },
        ShaderVisibility: visibility,
    }
}

/// Compute programs' root signature: the root constants (`abi`) at b0, both heaps indexed by the program.
pub fn root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature> {
    serialize(device, &[constants(D3D12_SHADER_VISIBILITY_ALL)], D3D12_ROOT_SIGNATURE_FLAGS(0))
}

fn root_buffer(visibility: D3D12_SHADER_VISIBILITY) -> D3D12_ROOT_PARAMETER1 {
    D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
        Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1 { ShaderRegister: 0, RegisterSpace: 0, Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC } },
        ShaderVisibility: visibility,
    }
}

/// Graphics programs' root signature: the same words (`abi`) at b0, but for each stage on its own (parameter
/// 0 the vertex stage's, 1 the mesh stage's, 2 the pixel stage's), since the console's driver gives each stage
/// its own user data. Three blocks of root constants would pass a root signature's 64 dwords, so each stage's
/// words are a root constant buffer the runtime writes per draw.
pub fn graphics_root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature> {
    let params = [root_buffer(D3D12_SHADER_VISIBILITY_VERTEX), root_buffer(D3D12_SHADER_VISIBILITY_MESH), root_buffer(D3D12_SHADER_VISIBILITY_PIXEL)];
    serialize(device, &params, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT)
}

/// A pipeline state stream: subobjects as D3D12 lays them out (the type, then the value at its own
/// alignment, each subobject pointer-aligned).
#[derive(Default)]
struct Stream(Vec<u64>);

impl Stream {
    fn push<T: Copy>(&mut self, ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, value: T) {
        let inner = align_of::<T>().max(4);
        let total = (inner + size_of::<T>()).div_ceil(8) * 8;
        let start = self.0.len() * 8;
        self.0.resize(self.0.len() + total / 8, 0);
        // SAFETY: inside the buffer just grown, at offsets aligned for a u32 and for `T`.
        unsafe {
            let base = (self.0.as_mut_ptr() as *mut u8).add(start);
            (base as *mut i32).write(ty.0);
            (base.add(inner) as *mut T).write(value);
        }
    }

    fn desc(&mut self) -> D3D12_PIPELINE_STATE_STREAM_DESC {
        D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: self.0.len() * 8, pPipelineStateSubobjectStream: self.0.as_mut_ptr() as *mut _ }
    }
}

fn bytecode(b: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: b.as_ptr() as *const _, BytecodeLength: b.len() }
}

impl Driver {
    /// With `debug`, the D3D12 debug layer explains refusals (see `messages`).
    pub fn new(debug: bool) -> Result<Self> {
        if debug {
            let mut d: Option<ID3D12Debug> = None;
            unsafe {
                if D3D12GetDebugInterface(&mut d).is_ok()
                    && let Some(d) = d
                {
                    d.EnableDebugLayer();
                }
            }
        }
        // The adapter with the most video memory: always the same one, and the one the game should run on.
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1()? };
        let adapter = (0..)
            .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
            .filter_map(|a| unsafe { a.GetDesc1() }.ok().map(|d| (a, d)))
            .filter(|(_, d)| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .max_by_key(|(_, d)| d.DedicatedVideoMemory);
        let Some((adapter, _)) = adapter else { return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL)) };
        let mut device: Option<ID3D12Device2> = None;
        unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)? };
        let device = device.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        Self::on(device, &adapter)
    }

    /// The driver of a device made elsewhere (the runtime's), on `adapter`.
    pub fn on(device: ID3D12Device2, adapter: &windows::Win32::Graphics::Dxgi::IDXGIAdapter1) -> Result<Self> {
        let d = unsafe { adapter.GetDesc1()? };
        let root = root_signature(&device.cast()?)?;
        let graphics_root = graphics_root_signature(&device.cast()?)?;
        let version = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.unwrap_or(0);
        let stamp = crate::list::fnv(format!("{:x}:{:x}:{:x}:{version:x}:root{ROOT_VERSION}", d.VendorId, d.DeviceId, d.SubSysId).as_bytes());
        let name = String::from_utf16_lossy(&d.Description);
        let adapter = name.trim_end_matches('\0').to_string();
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let dynamic_bias = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, &mut options as *mut _ as *mut _, size_of_val(&options) as u32) }.is_ok()
            && options.DynamicDepthBiasSupported.as_bool();
        Ok(Self { device, root, graphics_root, stamp, adapter, dynamic_bias })
    }

    /// Builds the pipeline; with `cached`, from the driver's blob of it.
    /// A mesh pipeline says what its program draws: without it, D3D12 refuses the pipeline's own blob later. Mesh
    /// programs draw triangles, else lines (the driver then refuses triangles).
    pub fn build(&self, desc: &Desc, cached: Option<&[u8]>) -> Result<ID3D12PipelineState> {
        let built = self.build_as(desc, cached, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE);
        match built {
            Err(_) if desc.ms.is_some() => self.build_as(desc, cached, D3D12_PRIMITIVE_TOPOLOGY_TYPE_LINE).or(built),
            _ => built,
        }
    }

    fn build_as(&self, desc: &Desc, cached: Option<&[u8]>, mesh_topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE) -> Result<ID3D12PipelineState> {
        let mut s = Stream::default();
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, self.graphics_root.as_raw());
        let st = &desc.state;
        let elements: Vec<D3D12_INPUT_ELEMENT_DESC> = desc
            .inputs
            .iter()
            .map(|(r, e)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(c"ATTRIB".as_ptr() as *const u8),
                SemanticIndex: *r,
                Format: e.format,
                InputSlot: e.slot,
                AlignedByteOffset: e.offset,
                InputSlotClass: if e.per_instance { D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA } else { D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA },
                InstanceDataStepRate: if e.per_instance { e.step } else { 0 },
            })
            .collect();
        if let Some(vs) = &desc.vs {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, bytecode(vs));
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: elements.as_ptr(), NumElements: elements.len() as u32 });
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, st.strip_cut);
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, st.topology);
        }
        if let Some(gs) = &desc.gs {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, bytecode(gs));
        }
        if let Some(ms) = &desc.ms {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, bytecode(ms));
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, mesh_topology);
        }
        if let Some(ps) = &desc.ps {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, bytecode(ps));
        }
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, st.blend);
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, st.sample_mask);
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, st.raster);
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, st.depth);
        let (rtv, targets, dsv): ([DXGI_FORMAT; 8], u32, DXGI_FORMAT) = desc.formats();
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, D3D12_RT_FORMAT_ARRAY { RTFormats: rtv, NumRenderTargets: targets });
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, dsv);
        s.push::<DXGI_SAMPLE_DESC>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, st.samples);
        if desc.bias.is_some() {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS, D3D12_PIPELINE_STATE_FLAG_DYNAMIC_DEPTH_BIAS);
        }
        if let Some(blob) = cached {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, D3D12_CACHED_PIPELINE_STATE { pCachedBlob: blob.as_ptr() as *const _, CachedBlobSizeInBytes: blob.len() });
        }
        let d = s.desc();
        unsafe { self.device.CreatePipelineState(&d) }
    }

    pub fn compute(&self, dxil: &[u8], cached: Option<&[u8]>) -> Result<ID3D12PipelineState> {
        let mut s = Stream::default();
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, self.root.as_raw());
        s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS, bytecode(dxil));
        if let Some(blob) = cached {
            s.push(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, D3D12_CACHED_PIPELINE_STATE { pCachedBlob: blob.as_ptr() as *const _, CachedBlobSizeInBytes: blob.len() });
        }
        let d = s.desc();
        unsafe { self.device.CreatePipelineState(&d) }
    }

    /// The debug layer's messages since the last call.
    pub fn messages(&self) -> Vec<String> {
        let Ok(q) = self.device.cast::<ID3D12InfoQueue>() else { return Vec::new() };
        let mut out = Vec::new();
        unsafe {
            for i in 0..q.GetNumStoredMessages() {
                let mut len = 0usize;
                let _ = q.GetMessage(i, None, &mut len);
                let mut buf = vec![0u64; len.div_ceil(8)];
                let m = buf.as_mut_ptr() as *mut D3D12_MESSAGE;
                if q.GetMessage(i, Some(m), &mut len).is_ok() && (*m).Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 {
                    out.push(std::ffi::CStr::from_ptr((*m).pDescription as *const _).to_string_lossy().into_owned());
                }
            }
            q.ClearStoredMessages();
        }
        out
    }

    pub fn blob(pso: &ID3D12PipelineState) -> Result<Vec<u8>> {
        let b = unsafe { pso.GetCachedBlob()? };
        Ok(unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }.to_vec())
    }
}
