//! Console pipeline state streams (`CreatePipelineState`, how mesh pipelines come). The console numbers some
//! subobjects its own way: amplification 23, mesh 24, its own options 25..29, the newer depth stencil and
//! rasterizer forms 100..102. Each subobject is its type, then its value at the value's alignment, the next
//! one pointer-aligned.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use base::log;

use crate::object::E_INVALIDARG;
use crate::pipelines::{self, Graphics};

/// Where a subobject's value sits and how long the subobject is, by type.
fn layout(ty: u32) -> Option<(usize, usize)> {
    let at = |inner: usize, size: usize| Some((inner, (inner + size).next_multiple_of(8)));
    match ty {
        0 => at(8, 8),
        1..=6 | 23 | 24 => at(8, 16),
        7 => at(8, 32),
        8 => at(4, size_of::<D3D12_BLEND_DESC>()),
        9 | 13 | 14 | 16 | 18 | 20 => at(4, 4),
        10 => at(4, size_of::<D3D12_RASTERIZER_DESC>()),
        11 => at(4, size_of::<D3D12_DEPTH_STENCIL_DESC>()),
        12 | 19 => at(8, 16),
        15 => at(4, size_of::<D3D12_RT_FORMAT_ARRAY>()),
        17 => at(4, 8),
        21 => at(4, size_of::<D3D12_DEPTH_STENCIL_DESC1>()),
        22 => at(8, 24),
        25 => at(4, 32),
        26 => at(4, 24),
        27 => at(4, 60),
        28 => at(4, 12),
        29 => at(4, 24),
        100 => at(4, 60),
        101 => at(4, 44),
        102 => at(4, 40),
        _ => None,
    }
}

/// `CreatePipelineState`.
pub fn create(desc: *const D3D12_PIPELINE_STATE_STREAM_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let Some(d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    let (base, size) = (d.pPipelineStateSubobjectStream as *const u8, d.SizeInBytes);
    if base.is_null() || size > 1 << 20 {
        return E_INVALIDARG;
    }
    let mut g = Graphics { vs: &[], ps: &[], ms: &[], other: Vec::new(), state: pipelines::blank() };
    let mut cs: Option<D3D12_SHADER_BYTECODE> = None;
    let mut o = 0usize;
    let mut types = Vec::new();
    // SAFETY: the game's stream of `size` bytes, each subobject read inside it, and what they point at.
    unsafe {
        let code = |v: *const u8| -> &[u8] {
            let b = (v as *const D3D12_SHADER_BYTECODE).read_unaligned();
            if b.pShaderBytecode.is_null() || b.BytecodeLength > 64 << 20 { &[] } else { std::slice::from_raw_parts(b.pShaderBytecode as *const u8, b.BytecodeLength) }
        };
        while o + 4 <= size {
            let ty = (base.add(o) as *const u32).read_unaligned();
            types.push(ty);
            let Some((inner, len)) = layout(ty) else {
                log::once(&format!("subobject {ty}"), &format!("pipelines: stream subobject type {ty} unknown (the stream is read up to it)"));
                break;
            };
            if o + len > size {
                break;
            }
            let v = base.add(o + inner);
            let s = &mut g.state;
            match ty {
                1 => g.vs = code(v),
                2 => g.ps = code(v),
                3 | 4 | 5 | 23 => {
                    if !code(v).is_empty() {
                        g.other.push(match ty {
                            3 => "domain",
                            4 => "hull",
                            5 => "geometry",
                            _ => "amplification",
                        });
                    }
                }
                6 => cs = Some((v as *const D3D12_SHADER_BYTECODE).read_unaligned()),
                24 => g.ms = code(v),
                8 => s.blend = (v as *const D3D12_BLEND_DESC).read_unaligned(),
                9 => s.sample_mask = (v as *const u32).read_unaligned(),
                10 => s.raster = (v as *const D3D12_RASTERIZER_DESC).read_unaligned(),
                11 => s.depth = pipelines::depth1(&(v as *const D3D12_DEPTH_STENCIL_DESC).read_unaligned()),
                12 => s.inputs = pipelines::inputs(&(v as *const D3D12_INPUT_LAYOUT_DESC).read_unaligned()),
                13 => s.strip_cut = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE((v as *const i32).read_unaligned()),
                14 => s.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE((v as *const i32).read_unaligned()),
                15 => {
                    let f = (v as *const D3D12_RT_FORMAT_ARRAY).read_unaligned();
                    s.rtv = f.RTFormats;
                    s.targets = f.NumRenderTargets.min(8);
                }
                16 => s.dsv = DXGI_FORMAT((v as *const i32).read_unaligned()),
                17 => s.samples = (v as *const DXGI_SAMPLE_DESC).read_unaligned(),
                21 => s.depth = (v as *const D3D12_DEPTH_STENCIL_DESC1).read_unaligned(),
                100 => {
                    let w: [u32; 15] = (v as *const [u32; 15]).read_unaligned();
                    let face = |k: usize| D3D12_DEPTH_STENCILOP_DESC {
                        StencilFailOp: D3D12_STENCIL_OP(w[k] as i32),
                        StencilDepthFailOp: D3D12_STENCIL_OP(w[k + 1] as i32),
                        StencilPassOp: D3D12_STENCIL_OP(w[k + 2] as i32),
                        StencilFunc: D3D12_COMPARISON_FUNC(w[k + 3] as i32),
                    };
                    s.depth = D3D12_DEPTH_STENCIL_DESC1 {
                        DepthEnable: (w[0] != 0).into(),
                        DepthWriteMask: D3D12_DEPTH_WRITE_MASK(w[1] as i32),
                        DepthFunc: D3D12_COMPARISON_FUNC(w[2] as i32),
                        StencilEnable: (w[3] != 0).into(),
                        StencilReadMask: w[8] as u8,
                        StencilWriteMask: (w[8] >> 8) as u8,
                        FrontFace: face(4),
                        BackFace: face(9),
                        DepthBoundsTestEnable: (w[14] != 0).into(),
                    };
                }
                101 | 102 => {
                    let w: [u32; 10] = (v as *const [u32; 10]).read_unaligned();
                    let r = &mut s.raster;
                    r.FillMode = D3D12_FILL_MODE(w[0] as i32);
                    r.CullMode = D3D12_CULL_MODE(w[1] as i32);
                    r.FrontCounterClockwise = (w[2] != 0).into();
                    r.DepthBias = f32::from_bits(w[3]) as i32;
                    r.DepthBiasClamp = f32::from_bits(w[4]);
                    r.SlopeScaledDepthBias = f32::from_bits(w[5]);
                    r.DepthClipEnable = (w[6] != 0).into();
                }
                _ => {}
            }
            o += len;
        }
    }
    if let Some(cs) = cs {
        return pipelines::compute_from_container(&cs, out);
    }
    if g.vs.is_empty() && g.ms.is_empty() {
        log::once(&format!("no programs {types:?}"), &format!("pipelines: a stream of {size} bytes with no vertex or mesh program: subobjects {types:?}"));
    }
    pipelines::graphics(g, out)
}

/// `CreateGraphicsPipelineState`: the desc's layout is the PC's.
pub fn graphics_desc(desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let Some(d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    let code = |b: &D3D12_SHADER_BYTECODE| -> &[u8] {
        // SAFETY: the game's program bytes.
        if b.pShaderBytecode.is_null() || b.BytecodeLength > 64 << 20 { &[] } else { unsafe { std::slice::from_raw_parts(b.pShaderBytecode as *const u8, b.BytecodeLength) } }
    };
    let mut g = Graphics { vs: code(&d.VS), ps: code(&d.PS), ms: &[], other: Vec::new(), state: pipelines::blank() };
    if g.vs.is_empty() {
        log::once("desc without vs", &format!("pipelines: a graphics description with no vertex program (VS {:?} {} bytes, PS {} bytes, {} targets)", d.VS.pShaderBytecode, d.VS.BytecodeLength, d.PS.BytecodeLength, d.NumRenderTargets));
    }
    for (name, b) in [("hull", &d.HS), ("domain", &d.DS), ("geometry", &d.GS)] {
        if !code(b).is_empty() {
            g.other.push(name);
        }
    }
    let s = &mut g.state;
    s.blend = d.BlendState;
    s.sample_mask = d.SampleMask;
    s.raster = d.RasterizerState;
    s.depth = pipelines::depth1(&d.DepthStencilState);
    s.inputs = pipelines::inputs(&d.InputLayout);
    s.strip_cut = d.IBStripCutValue;
    s.topology = d.PrimitiveTopologyType;
    s.rtv = d.RTVFormats;
    s.targets = d.NumRenderTargets.min(8);
    s.dsv = d.DSVFormat;
    s.samples = d.SampleDesc;
    pipelines::graphics(g, out)
}
