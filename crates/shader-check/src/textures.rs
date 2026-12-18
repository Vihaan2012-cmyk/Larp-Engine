//! Textures at heap slots for one dispatch: made, filled, viewed, and read back when written.

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Result;

use shader_compiler::interp::texture::{self, Format};

/// One slot's texture: its dimension (`Image::dim`), view format, contents (one word per component, texels
/// in order) and whether the program writes it (an unordered-access view, read back after).
pub struct Job {
    pub slot: u32,
    pub dim: u8,
    pub format: Format,
    pub data: Vec<u32>,
    pub writes: bool,
}

pub struct Made {
    resource: ID3D12Resource,
    upload: ID3D12Resource,
    readback: Option<ID3D12Resource>,
    layouts: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    job_dim: u8,
    format: Format,
}

fn dxgi(format: Format) -> DXGI_FORMAT {
    match format {
        Format::Rgba32Float => DXGI_FORMAT_R32G32B32A32_FLOAT,
        Format::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
        Format::R32Uint => DXGI_FORMAT_R32_UINT,
    }
}

fn texel_bytes(format: Format) -> usize {
    match format {
        Format::Rgba32Float => 16,
        _ => 4,
    }
}

fn resource_desc(dim: u8, format: Format, writes: bool) -> D3D12_RESOURCE_DESC {
    let [w, h, d] = texture::size(dim);
    D3D12_RESOURCE_DESC {
        Dimension: match dim {
            0 => D3D12_RESOURCE_DIMENSION_TEXTURE1D,
            2 => D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            _ => D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        },
        Width: w as u64,
        Height: h,
        DepthOrArraySize: d as u16,
        MipLevels: 1,
        Format: dxgi(format),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: if writes { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    }
}

fn subresources(dim: u8) -> u32 {
    if dim == 5 { texture::DEPTH } else { 1 }
}

fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, bytes: u64, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r)? };
    Ok(r.unwrap())
}

fn location_sub(resource: &ID3D12Resource, sub: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub },
    }
}

fn location_buffer(resource: &ID3D12Resource, layout: D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: layout },
    }
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// The texel bytes of `data` (words per component) in the format's layout.
fn bytes_of(format: Format, data: &[u32], texel: usize) -> Vec<u8> {
    match format {
        Format::Rgba32Float => data[4 * texel..4 * texel + 4].iter().flat_map(|w| w.to_le_bytes()).collect(),
        Format::Rgba8Unorm => data[4 * texel..4 * texel + 4].iter().map(|&w| w as u8).collect(),
        Format::R32Uint => data[texel].to_le_bytes().to_vec(),
    }
}

/// Makes the job's texture and its view at `view`, and records its upload into `list` (ready for shaders after).
pub fn make(device: &ID3D12Device, list: &ID3D12GraphicsCommandList, job: &Job, view: D3D12_CPU_DESCRIPTOR_HANDLE) -> Result<Made> {
    let desc = resource_desc(job.dim, job.format, job.writes);
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut r: Option<ID3D12Resource> = None;
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut r)? };
    let resource = r.unwrap();
    let subs = subresources(job.dim);
    let mut layouts = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); subs as usize];
    let mut rows = vec![0u32; subs as usize];
    let mut total = 0u64;
    unsafe { device.GetCopyableFootprints(&desc, 0, subs, 0, Some(layouts.as_mut_ptr()), Some(rows.as_mut_ptr()), None, Some(&mut total)) };
    let upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, total, D3D12_RESOURCE_STATE_GENERIC_READ)?;
    let [w, h, d] = texture::size(job.dim);
    unsafe {
        let mut at = std::ptr::null_mut();
        upload.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut at))?;
        let base = at as *mut u8;
        for z in 0..d {
            let (sub, slice) = if subs > 1 { (z as usize, 0) } else { (0, z) };
            let l = layouts[sub];
            for y in 0..h {
                let row = base.add(l.Offset as usize + (slice * h + y) as usize * l.Footprint.RowPitch as usize);
                for x in 0..w {
                    let index = ((z * h + y) * w + x) as usize;
                    let b = bytes_of(job.format, &job.data, index);
                    std::ptr::copy_nonoverlapping(b.as_ptr(), row.add(x as usize * texel_bytes(job.format)), b.len());
                }
            }
        }
        upload.Unmap(0, None);
        for (sub, l) in layouts.iter().enumerate() {
            list.CopyTextureRegion(&location_sub(&resource, sub as u32), 0, 0, 0, &location_buffer(&upload, *l), None);
        }
        let ready = if job.writes { D3D12_RESOURCE_STATE_UNORDERED_ACCESS } else { D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE };
        list.ResourceBarrier(&[transition(&resource, D3D12_RESOURCE_STATE_COPY_DEST, ready)]);
    }
    let format = dxgi(job.format);
    unsafe {
        if job.writes {
            let mut v = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ..Default::default() };
            match job.dim {
                0 => v.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D,
                1 => v.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D,
                2 => {
                    v.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
                    v.Anonymous.Texture3D = D3D12_TEX3D_UAV { MipSlice: 0, FirstWSlice: 0, WSize: d };
                }
                _ => {
                    v.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
                    v.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV { MipSlice: 0, FirstArraySlice: 0, ArraySize: d, PlaneSlice: 0 };
                }
            }
            device.CreateUnorderedAccessView(&resource, None, Some(&v), view);
        } else {
            let mut v = D3D12_SHADER_RESOURCE_VIEW_DESC { Format: format, Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, ..Default::default() };
            match job.dim {
                0 => {
                    v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
                    v.Anonymous.Texture1D = D3D12_TEX1D_SRV { MipLevels: 1, ..Default::default() };
                }
                1 => {
                    v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
                    v.Anonymous.Texture2D = D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() };
                }
                2 => {
                    v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
                    v.Anonymous.Texture3D = D3D12_TEX3D_SRV { MipLevels: 1, ..Default::default() };
                }
                _ => {
                    v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
                    v.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: d, ..Default::default() };
                }
            }
            device.CreateShaderResourceView(&resource, Some(&v), view);
        }
    }
    let readback = if job.writes { Some(buffer(device, D3D12_HEAP_TYPE_READBACK, total, D3D12_RESOURCE_STATE_COPY_DEST)?) } else { None };
    Ok(Made { resource, upload, readback, layouts, rows, job_dim: job.dim, format: job.format })
}

/// Records the copy of a written texture to its readback buffer (after the dispatch).
pub fn copy_back(list: &ID3D12GraphicsCommandList, made: &Made) {
    let Some(readback) = &made.readback else { return };
    unsafe {
        list.ResourceBarrier(&[transition(&made.resource, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        for (sub, l) in made.layouts.iter().enumerate() {
            list.CopyTextureRegion(&location_buffer(readback, *l), 0, 0, 0, &location_sub(&made.resource, sub as u32), None);
        }
    }
}

/// A written texture's words per component, texels in order (after the work finished).
pub fn read(made: &Made) -> Result<Option<Vec<u32>>> {
    let Some(readback) = &made.readback else { return Ok(None) };
    let _ = (&made.upload, &made.rows);
    let [w, h, d] = texture::size(made.job_dim);
    let comps = made.format.components() as usize;
    let mut out = vec![0u32; (w * h * d) as usize * comps];
    unsafe {
        let mut at = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut at))?;
        let base = at as *const u8;
        let subs = made.layouts.len();
        for z in 0..d {
            let (sub, slice) = if subs > 1 { (z as usize, 0) } else { (0, z) };
            let l = made.layouts[sub];
            for y in 0..h {
                let row = base.add(l.Offset as usize + (slice * h + y) as usize * l.Footprint.RowPitch as usize);
                for x in 0..w {
                    let index = ((z * h + y) * w + x) as usize;
                    let p = row.add(x as usize * texel_bytes(made.format));
                    for c in 0..comps {
                        out[index * comps + c] = match made.format {
                            Format::Rgba8Unorm => *p.add(c) as u32,
                            _ => (p.add(4 * c) as *const u32).read_unaligned(),
                        };
                    }
                }
            }
        }
        readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
    }
    Ok(Some(out))
}

/// A null view, for slots with nothing in them.
pub fn null(device: &ID3D12Device, view: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let v = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
    };
    unsafe { device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&v), view) };
}
