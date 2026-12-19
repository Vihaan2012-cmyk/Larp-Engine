//! A pipeline as the driver will see it: our programs, and the game's state with everything D3D12 ignores
//! set to one value, so recorded pipelines that differ only there are built once. The runtime finds a
//! pipeline by this description's key too.

use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use shader_compiler::archive::dxbc;
use shader_compiler::corpus;

use crate::list::{Element, Record, State, fnv};

pub struct Desc {
    pub vs: Option<Arc<Vec<u8>>>,
    pub ps: Option<Arc<Vec<u8>>>,
    pub ms: Option<Arc<Vec<u8>>>,
    /// The geometry program that draws rectangle lists whole (`rect`).
    pub gs: Option<Arc<Vec<u8>>>,
    pub state: State,
    /// Input elements for the vertex program's `ATTRIB` registers: (register, the game's element).
    pub inputs: Vec<(u32, Element)>,
    /// The game's depth bias (bias, clamp, slope), set at draw time when the pipeline leaves it dynamic.
    pub bias: Option<(f32, f32, f32)>,
    /// The game drew it as a rectangle list: `gs` must be added (`load::describe` does).
    pub rect: bool,
}

/// The `ATTRIB` registers a vertex program's input signature declares.
fn attributes(dxil: &[u8]) -> Vec<u32> {
    let parts = dxbc::parts(dxil).unwrap_or_default();
    let isg = dxbc::part(&parts, b"ISG1").unwrap_or_default();
    corpus::declared(isg).into_iter().filter(|d| d.name == "ATTRIB").map(|d| d.index).collect()
}

/// The console's rectangle list (`D3D12XBOX_PRIMITIVE_TOPOLOGY_TYPE_RECT`): three corners per rectangle.
pub const RECT: i32 = 19;

/// The PC format for a target format only the console draws to, keeping at least its precision.
pub fn pc_format(f: DXGI_FORMAT) -> DXGI_FORMAT {
    match f {
        DXGI_FORMAT_R9G9B9E5_SHAREDEXP => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_B4G4R4A4_UNORM => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B5G6R5_UNORM | DXGI_FORMAT_B5G5R5A1_UNORM => DXGI_FORMAT_R8G8B8A8_UNORM,
        _ => match f.0 {
            116 | 117 => DXGI_FORMAT_R16G16B16A16_FLOAT,
            118 => DXGI_FORMAT_D24_UNORM_S8_UINT,
            _ => f,
        },
    }
}

pub fn normalize(s: &mut State, mesh: bool) {
    let targets = s.targets.min(8) as usize;
    s.targets = targets as u32;
    s.rtv.iter_mut().skip(targets).for_each(|f| *f = DXGI_FORMAT_UNKNOWN);
    s.rtv.iter_mut().for_each(|f| *f = pc_format(*f));
    s.dsv = pc_format(s.dsv);
    // Integer targets ignore blending on the console; D3D12 refuses it, so it is turned off for them.
    let integer = |f: DXGI_FORMAT| {
        matches!(
            f,
            DXGI_FORMAT_R32G32B32A32_UINT | DXGI_FORMAT_R32G32B32A32_SINT | DXGI_FORMAT_R32G32B32_UINT | DXGI_FORMAT_R32G32B32_SINT
                | DXGI_FORMAT_R16G16B16A16_UINT | DXGI_FORMAT_R16G16B16A16_SINT | DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R32G32_SINT
                | DXGI_FORMAT_R10G10B10A2_UINT | DXGI_FORMAT_R8G8B8A8_UINT | DXGI_FORMAT_R8G8B8A8_SINT | DXGI_FORMAT_R16G16_UINT
                | DXGI_FORMAT_R16G16_SINT | DXGI_FORMAT_R32_UINT | DXGI_FORMAT_R32_SINT | DXGI_FORMAT_R8G8_UINT | DXGI_FORMAT_R8G8_SINT
                | DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R16_SINT | DXGI_FORMAT_R8_UINT | DXGI_FORMAT_R8_SINT
        )
    };
    let shared = !s.blend.IndependentBlendEnable.as_bool();
    if (0..targets).any(|k| integer(s.rtv[k]) && s.blend.RenderTarget[if shared { 0 } else { k }].BlendEnable.as_bool()) {
        if shared {
            let first = s.blend.RenderTarget[0];
            s.blend.RenderTarget.iter_mut().for_each(|rt| *rt = first);
            s.blend.IndependentBlendEnable = true.into();
        }
        for k in (0..targets).filter(|&k| integer(s.rtv[k])) {
            s.blend.RenderTarget[k].BlendEnable = false.into();
        }
    }
    let independent = s.blend.IndependentBlendEnable.as_bool();
    for (k, rt) in s.blend.RenderTarget.iter_mut().enumerate() {
        if k >= targets.max(1) || (!independent && k > 0) {
            *rt = D3D12_RENDER_TARGET_BLEND_DESC::default();
        }
        if !rt.BlendEnable.as_bool() {
            (rt.SrcBlend, rt.DestBlend, rt.BlendOp) = (D3D12_BLEND_ONE, D3D12_BLEND_ZERO, D3D12_BLEND_OP_ADD);
            (rt.SrcBlendAlpha, rt.DestBlendAlpha, rt.BlendOpAlpha) = (D3D12_BLEND_ONE, D3D12_BLEND_ZERO, D3D12_BLEND_OP_ADD);
        }
        if !rt.LogicOpEnable.as_bool() {
            rt.LogicOp = D3D12_LOGIC_OP_NOOP;
        }
        if k >= targets.max(1) {
            (rt.SrcBlend, rt.DestBlend, rt.BlendOp) = (D3D12_BLEND_ONE, D3D12_BLEND_ZERO, D3D12_BLEND_OP_ADD);
            (rt.SrcBlendAlpha, rt.DestBlendAlpha, rt.BlendOpAlpha) = (D3D12_BLEND_ONE, D3D12_BLEND_ZERO, D3D12_BLEND_OP_ADD);
            rt.LogicOp = D3D12_LOGIC_OP_NOOP;
            rt.RenderTargetWriteMask = 0xF;
        }
    }
    let d = &mut s.depth;
    if !d.DepthEnable.as_bool() {
        d.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
        d.DepthFunc = D3D12_COMPARISON_FUNC_LESS;
        (s.raster.DepthBias, s.raster.DepthBiasClamp, s.raster.SlopeScaledDepthBias) = (0, 0.0, 0.0);
    }
    if !d.StencilEnable.as_bool() {
        (d.StencilReadMask, d.StencilWriteMask) = (0xFF, 0xFF);
        let face = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        (d.FrontFace, d.BackFace) = (face, face);
    }
    if !d.DepthEnable.as_bool() && !d.StencilEnable.as_bool() && !d.DepthBoundsTestEnable.as_bool() {
        s.dsv = DXGI_FORMAT_UNKNOWN;
    }
    if mesh {
        s.inputs.clear();
        s.strip_cut = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED;
        s.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED;
    } else if s.topology.0 == RECT {
        // The draw that uses it turns each rectangle into two triangles.
        s.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    }
}

impl Desc {
    /// With `dynamic_bias` (the driver can set depth bias at draw time), pipelines that differ only in depth
    /// bias are one pipeline.
    pub fn new(record: &Record, vs: Option<Arc<Vec<u8>>>, ps: Option<Arc<Vec<u8>>>, ms: Option<Arc<Vec<u8>>>, dynamic_bias: bool) -> Result<Self, String> {
        Self::linked(record, vs, ps, ms, dynamic_bias, &[])
    }

    /// `new`, each vertex register given the game's element of the semantic the console program declares for
    /// it (`semantics`: register, name, index from its ISG1): the program's registers follow its own declared
    /// order, which need not be the input layout's. A register without one takes the layout's element of its
    /// number.
    pub fn linked(record: &Record, vs: Option<Arc<Vec<u8>>>, ps: Option<Arc<Vec<u8>>>, ms: Option<Arc<Vec<u8>>>, dynamic_bias: bool, semantics: &[(u32, String, u32)]) -> Result<Self, String> {
        let mut state = record.state.clone();
        let rect = state.topology.0 == RECT && ms.is_none();
        normalize(&mut state, ms.is_some());
        let r = &mut state.raster;
        let bias = dynamic_bias.then(|| {
            let b = (r.DepthBias as f32, r.DepthBiasClamp, r.SlopeScaledDepthBias);
            (r.DepthBias, r.DepthBiasClamp, r.SlopeScaledDepthBias) = (0, 0.0, 0.0);
            b
        });
        let mut inputs = Vec::new();
        if let Some(vs) = &vs {
            for r in attributes(vs) {
                let named = semantics
                    .iter()
                    .find(|(reg, _, _)| *reg == r)
                    .and_then(|(_, name, index)| state.inputs.iter().find(|e| e.name.eq_ignore_ascii_case(name) && e.index == *index));
                let e = named.or_else(|| state.inputs.get(r as usize)).ok_or_else(|| format!("vertex register {r} has no element"))?;
                inputs.push((r, e.clone()));
            }
        }
        state.inputs.clear();
        Ok(Self { vs, ps, ms, gs: None, state, inputs, bias, rect })
    }

    /// The description's identity (programs by their bytes' hash).
    pub fn key(&self) -> u64 {
        let h = |p: &Option<Arc<Vec<u8>>>| p.as_ref().map_or(0, |b| fnv(b));
        let s = &self.state;
        let mut text = format!(
            "{:x}|{:x}|{:x}|{:x}|{:?}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}",
            h(&self.vs),
            h(&self.ps),
            h(&self.ms),
            h(&self.gs),
            s.blend,
            s.sample_mask,
            s.raster,
            s.depth,
            s.strip_cut,
            s.topology,
            &s.rtv[..s.targets as usize],
            s.targets,
            s.dsv,
            s.samples
        );
        if self.bias.is_some() {
            text += "|dynamic bias";
        }
        for (r, e) in &self.inputs {
            text += &format!("|{r}:{:?}:{}:{}:{}:{}", e.format, e.slot, e.offset, e.per_instance, e.step);
        }
        fnv(text.as_bytes())
    }

    pub fn formats(&self) -> ([DXGI_FORMAT; 8], u32, DXGI_FORMAT) {
        (self.state.rtv, self.state.targets, self.state.dsv)
    }
}
