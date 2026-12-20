//! `xg_xs.dll`: the Xbox graphics layout library. The game imports two
//! functions from it: `XGSuggestSwizzleMode` (which swizzle mode a texture
//! should use) and `XGCreateTextureComputer` (an object that lays a texture
//! out in memory and copies texels into and out of it).
//!
//! The layout is ours to choose: textures are suggested linear (`layout`, rows 256-byte aligned as D3D12
//! copies want them), which copies straight into PC textures. A texture the game asks for in a particular
//! swizzle mode gets that mode's layout (`tiling`, thin images with one sample), and anything that cannot be
//! tiled is laid out linear.
//!
//! Structures follow the GDK's `xg_xs.h`; the computer is a C++ object
//! (a pointer to a table of virtual functions), its methods called with
//! `this` first.

use std::ffi::c_void;

use base::{guard, log};

use crate::layout::{self, Linear};
use crate::tiling::{self, TileConfig, TiledLayout};

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;

const DIM_TEXTURE1D: u32 = 2;
const DIM_TEXTURE3D: u32 = 4;
/// `XG_TEXTURE_LAYOUT_SWIZZLE_MODE_*`: 0x100 plus the swizzle mode.
const LAYOUT_SWIZZLE: u32 = 0x100;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ResourceDesc {
    pub dimension: u32,
    pub alignment: u64,
    pub width: u64,
    pub height: u32,
    pub depth_or_array_size: u16,
    pub mip_levels: u16,
    pub format: u32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub layout: u32,
    pub misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MipLevelLayout {
    pub size_bytes: u64,
    pub offset_bytes: u64,
    pub slice_2d_size_bytes: u64,
    pub pitch_pixels: u32,
    pub pitch_bytes: u32,
    pub alignment_bytes: u32,
    pub padded_width_elements: u32,
    pub padded_height_elements: u32,
    pub padded_depth_or_array_size: u32,
    pub width_elements: u32,
    pub height_elements: u32,
    pub width_pixels: u32,
    pub height_pixels: u32,
    pub depth_or_array_size: u32,
    pub sample_count: u32,
    pub swizzle_mode: u32,
    pub bank_rotation_address_bit_mask: u64,
    pub bank_rotation_bytes_per_slice: u64,
    pub slice_depth_elements: u32,
    pub is_mip_tail: u32,
    /// MipTailOffsetElementsX:11, Y:11, Z:10.
    pub mip_tail_offsets: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PlaneLayout {
    pub usage: u32,
    pub size_bytes: u64,
    pub slice_size_bytes: u64,
    pub base_offset_bytes: u64,
    pub base_alignment_bytes: u64,
    pub bytes_per_element: u32,
    pub standard_mip_count: u32,
    pub mip_tail_mip_count: u32,
    pub mip_layout: [MipLevelLayout; 15],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ResourceLayout {
    pub size_bytes: u64,
    pub base_alignment_bytes: u64,
    pub mip_levels: u32,
    pub planes: u32,
    pub plane: [PlaneLayout; 4],
    pub dimension: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SwizzlePatternInfo {
    pub equation_index: u32,
    pub block_width: u32,
    pub block_height: u32,
    pub block_slices: u32,
}

/// Bytes per element and texels per element side of a DXGI format (block
/// compressed formats: 4x4 blocks). None for formats XG layouts here do
/// not cover (planar video formats and the like).
pub fn dxgi_element(format: u32) -> Option<(u32, u32)> {
    Some(match format {
        1..=4 => (16, 1),
        5..=8 => (12, 1),
        9..=22 => (8, 1),
        23..=47 | 67..=69 | 87..=93 => (4, 1),
        48..=59 | 85 | 86 | 115 => (2, 1),
        60..=65 => (1, 1),
        70..=72 | 79..=81 => (8, 4),
        73..=78 | 82..=84 | 94..=99 => (16, 4),
        _ => return None,
    })
}

/// How a computer lays its texture out.
enum Shape {
    Linear(Linear),
    Tiled { layout: TiledLayout, pattern: [u64; 20], mode: u32, slices: u32 },
}

#[repr(C)]
struct Computer {
    vtable: *const VTable,
    refs: std::sync::atomic::AtomicU32,
    desc: ResourceDesc,
    bytes: u32,
    block: u32,
    levels: u32,
    shape: Shape,
    layout: ResourceLayout,
}

fn tile_config() -> TileConfig {
    TileConfig::default()
}

impl Computer {
    fn new(d: &ResourceDesc) -> Option<Computer> {
        let (bytes, block) = dxgi_element(d.format)?;
        if d.dimension < DIM_TEXTURE1D || d.dimension > DIM_TEXTURE3D || d.width == 0 {
            return None;
        }
        let (w, h) = (d.width as u32, if d.dimension == DIM_TEXTURE1D { 1 } else { d.height.max(1) });
        let depth = u32::from(d.depth_or_array_size.max(1));
        let full = 32 - w.max(h).leading_zeros();
        let levels = if d.mip_levels == 0 { full } else { u32::from(d.mip_levels).min(full) }.min(15);
        let three_d = d.dimension == DIM_TEXTURE3D;
        let asked = (d.layout & !0x1F == LAYOUT_SWIZZLE).then_some(d.layout & 0x1F);
        let tiled = asked.filter(|&m| m != 0 && !three_d && d.sample_count <= 1).and_then(|mode| {
            let elem = bytes.trailing_zeros();
            let pattern = tiling::pattern(mode, elem, tile_config())?;
            let layout = tiling::thin_layout(w.div_ceil(block), h.div_ceil(block), levels, mode, elem)?;
            Some(Shape::Tiled { layout, pattern, mode, slices: depth })
        });
        let shape = tiled.unwrap_or_else(|| Shape::Linear(layout::linear(w, h, depth, three_d, levels, bytes, block)));
        let mut c = Computer { vtable: &VTABLE, refs: 1.into(), desc: *d, bytes, block, levels, shape, layout: ResourceLayout::default() };
        c.layout = c.compute_layout();
        Some(c)
    }

    fn compute_layout(&self) -> ResourceLayout {
        let d = &self.desc;
        let mut p = PlaneLayout { bytes_per_element: self.bytes, base_alignment_bytes: 65536, ..Default::default() };
        let (w0, h0) = (d.width as u32, if d.dimension == DIM_TEXTURE1D { 1 } else { d.height.max(1) });
        let (size, slice_size) = match &self.shape {
            Shape::Linear(l) => {
                for (m, lv) in l.levels.iter().enumerate() {
                    p.mip_layout[m] = MipLevelLayout {
                        size_bytes: lv.size,
                        offset_bytes: lv.offset,
                        slice_2d_size_bytes: lv.pitch * u64::from(lv.height_e),
                        pitch_pixels: (lv.pitch / u64::from(self.bytes)) as u32 * self.block,
                        pitch_bytes: lv.pitch as u32,
                        alignment_bytes: layout::LEVEL_ALIGN as u32,
                        padded_width_elements: (lv.pitch / u64::from(self.bytes)) as u32,
                        padded_height_elements: lv.height_e,
                        padded_depth_or_array_size: if d.dimension == DIM_TEXTURE3D { lv.depth } else { l.slices },
                        width_elements: lv.width_e,
                        height_elements: lv.height_e,
                        width_pixels: lv.width,
                        height_pixels: lv.height,
                        depth_or_array_size: if d.dimension == DIM_TEXTURE3D { lv.depth } else { l.slices },
                        sample_count: 1,
                        swizzle_mode: 0,
                        slice_depth_elements: 1,
                        ..Default::default()
                    };
                }
                p.standard_mip_count = self.levels;
                (l.size, l.slice_size)
            }
            Shape::Tiled { layout, mode, slices, .. } => {
                let mut tail = 0;
                for (m, lv) in layout.levels.iter().enumerate() {
                    let (wp, hp) = ((w0 >> m).max(1), (h0 >> m).max(1));
                    let pitch_e = lv.pitch;
                    let rows = lv.height.next_multiple_of(layout.block_h);
                    let tail_bits = lv.tail.map_or(0, |(x, y)| (x & 0x7FF) | (y & 0x7FF) << 11);
                    tail += u32::from(lv.tail.is_some());
                    p.mip_layout[m] = MipLevelLayout {
                        size_bytes: if lv.tail.is_some() { 1 << layout.block_log2 } else { u64::from(pitch_e) * u64::from(rows) << layout.elem_log2 },
                        offset_bytes: lv.offset,
                        slice_2d_size_bytes: u64::from(pitch_e) * u64::from(rows) << layout.elem_log2,
                        pitch_pixels: pitch_e * self.block,
                        pitch_bytes: pitch_e << layout.elem_log2,
                        alignment_bytes: 1 << layout.block_log2,
                        padded_width_elements: pitch_e,
                        padded_height_elements: rows,
                        padded_depth_or_array_size: *slices,
                        width_elements: lv.width,
                        height_elements: lv.height,
                        width_pixels: wp,
                        height_pixels: hp,
                        depth_or_array_size: *slices,
                        sample_count: 1,
                        swizzle_mode: *mode,
                        slice_depth_elements: 1,
                        is_mip_tail: u32::from(lv.tail.is_some()),
                        mip_tail_offsets: tail_bits,
                        ..Default::default()
                    };
                }
                p.standard_mip_count = self.levels - tail;
                p.mip_tail_mip_count = tail;
                (layout.slice_size * u64::from(*slices), layout.slice_size)
            }
        };
        p.size_bytes = size;
        p.slice_size_bytes = slice_size;
        let mut planes = [PlaneLayout::default(); 4];
        planes[0] = p;
        ResourceLayout { size_bytes: size, base_alignment_bytes: 65536, mip_levels: self.levels, planes: 1, plane: planes, dimension: d.dimension }
    }

    /// Byte offset of element (x, y, z or slice) of `mip`.
    fn element_offset(&self, mip: u32, x: u32, y: u32, zs: u32) -> u64 {
        match &self.shape {
            Shape::Linear(l) => {
                if self.desc.dimension == DIM_TEXTURE3D {
                    l.element_offset(mip as usize, x, y, zs, 0, self.bytes)
                } else {
                    l.element_offset(mip as usize, x, y, 0, zs, self.bytes)
                }
            }
            Shape::Tiled { layout, pattern, .. } => tiling::texel_offset(layout, pattern, mip as usize, x, y, zs, 0),
        }
    }

    /// (mip, slice) of a subresource, and the mip's size in elements.
    fn subresource(&self, sub: u32) -> Option<(u32, u32, u32, u32, u32)> {
        let (mip, slice) = (sub % self.levels, sub / self.levels);
        let (w, h, d) = (self.desc.width as u32, self.desc.height.max(1), u32::from(self.desc.depth_or_array_size.max(1)));
        let three_d = self.desc.dimension == DIM_TEXTURE3D;
        if (!three_d && slice >= d) || (three_d && slice > 0) {
            return None;
        }
        let we = (w >> mip).max(1).div_ceil(self.block);
        let he = if self.desc.dimension == DIM_TEXTURE1D { 1 } else { (h >> mip).max(1).div_ceil(self.block) };
        let de = if three_d { (d >> mip).max(1) } else { 1 };
        Some((mip, slice, we, he, de))
    }
}

/// Copies a subresource between linear rows and the texture's layout.
///
/// # Safety
/// The pointers must hold the texture (from `base`) and the rows.
unsafe fn copy_sub(c: &Computer, base: *mut u8, sub: u32, linear: *mut u8, row_pitch: u32, slice_pitch: u32, into: bool) -> i32 {
    let Some((mip, slice, we, he, de)) = c.subresource(sub) else { return E_INVALIDARG };
    let e = c.bytes as usize;
    if let Shape::Tiled { layout, pattern, .. } = &c.shape {
        // SAFETY: as the caller promises.
        unsafe { copy_tiled(c, layout, pattern, base, mip, slice, (we, he, de), linear, row_pitch, slice_pitch, into) };
        return S_OK;
    }
    for z in 0..de {
        let zs = if c.desc.dimension == DIM_TEXTURE3D { z } else { slice };
        for y in 0..he {
            let row = linear.wrapping_add(z as usize * slice_pitch as usize + y as usize * row_pitch as usize);
            // A linear layout's rows are contiguous: one copy a row.
            if let Shape::Linear(_) = c.shape {
                let at = base.wrapping_add(c.element_offset(mip, 0, y, zs) as usize);
                // SAFETY: the caller's buffers hold the row.
                unsafe {
                    if into {
                        std::ptr::copy_nonoverlapping(row, at, we as usize * e);
                    } else {
                        std::ptr::copy_nonoverlapping(at, row, we as usize * e);
                    }
                }
                continue;
            }
            for x in 0..we {
                let at = base.wrapping_add(c.element_offset(mip, x, y, zs) as usize);
                let src = row.wrapping_add(x as usize * e);
                // SAFETY: as above, element by element.
                unsafe {
                    if into {
                        std::ptr::copy_nonoverlapping(src, at, e);
                    } else {
                        std::ptr::copy_nonoverlapping(at, src, e);
                    }
                }
            }
        }
    }
    S_OK
}

/// `copy_sub` for a tiled layout. An element's place in its block is the XOR of what its x, its y and its
/// slice give alone (each bit of the pattern is a parity of coordinate bits), so the x parts are worked
/// out once a subresource and the rest once a row.
///
/// # Safety
/// As `copy_sub`.
#[allow(clippy::too_many_arguments)]
unsafe fn copy_tiled(c: &Computer, layout: &TiledLayout, pattern: &[u64; 20], base: *mut u8, mip: u32, slice: u32, (we, he, de): (u32, u32, u32), linear: *mut u8, row_pitch: u32, slice_pitch: u32, into: bool) {
    let e = c.bytes as usize;
    let l = &layout.levels[mip as usize];
    let (ox, oy) = l.tail.unwrap_or((0, 0));
    let blocks_a_row = u64::from(l.pitch / layout.block_w);
    let blog = layout.block_log2;
    let columns: Vec<u64> = (0..we).map(|x| (u64::from(x / layout.block_w) << blog) + tiling::block_offset(pattern, blog, x + ox, 0, 0)).collect();
    let in_block = (1u64 << blog) - 1;
    for z in 0..de {
        let zs = if c.desc.dimension == DIM_TEXTURE3D { z } else { slice };
        let level = layout.slice_size * u64::from(zs) + l.offset;
        for y in 0..he {
            let row = linear.wrapping_add(z as usize * slice_pitch as usize + y as usize * row_pitch as usize);
            let start = level + ((u64::from(y / layout.block_h) * blocks_a_row) << blog);
            let ys = tiling::block_offset(pattern, blog, 0, y + oy, zs);
            for (x, &col) in columns.iter().enumerate() {
                let at = base.wrapping_add((start + (col & !in_block) + ((col & in_block) ^ ys)) as usize);
                let other = row.wrapping_add(x * e);
                // SAFETY: the caller's buffers hold the element.
                unsafe {
                    if into {
                        std::ptr::copy_nonoverlapping(other, at, e);
                    } else {
                        std::ptr::copy_nonoverlapping(at, other, e);
                    }
                }
            }
        }
    }
}

unsafe extern "C" fn add_ref(this: *mut Computer) -> u32 {
    // SAFETY: one of our computers.
    unsafe { (*this).refs.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1 }
}

unsafe extern "C" fn release(this: *mut Computer) -> u32 {
    // SAFETY: one of our computers; the last reference frees it.
    unsafe {
        let n = (*this).refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) - 1;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "C" fn get_resource_layout(this: *mut Computer, out: *mut ResourceLayout) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: our computer, the caller's output.
    unsafe { out.write((*this).layout) };
    S_OK
}

unsafe extern "C" fn get_resource_size_bytes(this: *mut Computer) -> u64 {
    // SAFETY: our computer.
    unsafe { (*this).layout.size_bytes }
}

unsafe extern "C" fn get_resource_base_alignment_bytes(this: *mut Computer) -> u64 {
    // SAFETY: our computer.
    unsafe { (*this).layout.base_alignment_bytes }
}

unsafe extern "C" fn get_mip_level_offset_bytes(this: *mut Computer, plane: u32, mip: u32) -> u64 {
    // SAFETY: our computer.
    let c = unsafe { &*this };
    if plane != 0 || mip >= c.levels {
        return 0;
    }
    c.layout.plane[0].mip_layout[mip as usize].offset_bytes
}

unsafe extern "C" fn get_texel_element_offset_bytes(this: *mut Computer, plane: u32, mip: u32, x: u64, y: u32, zs: u32, _sample: u32, bit: *mut u32) -> u64 {
    // SAFETY: our computer, the caller's optional output.
    let c = unsafe { &*this };
    if !bit.is_null() {
        unsafe { bit.write(0) };
    }
    if plane != 0 || mip >= c.levels {
        return 0;
    }
    c.element_offset(mip, x as u32, y, zs)
}

unsafe extern "C" fn get_texel_coordinate(_this: *mut Computer, _offset: u64, _p: *mut u32, _m: *mut u32, _x: *mut u64, _y: *mut u32, _z: *mut u32, _s: *mut u32) -> i32 {
    log::once("xg texel coordinate", "textures: XGTextureAddressComputer::GetTexelCoordinate refused");
    E_NOTIMPL
}

unsafe extern "C" fn copy_into_subresource(this: *mut Computer, base: *mut u8, plane: u32, sub: u32, linear: *const u8, row_pitch: u32, slice_pitch: u32) -> i32 {
    if plane != 0 || base.is_null() || linear.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: our computer; the caller's buffers.
    guard("XGTextureAddressComputer::CopyIntoSubresource", E_INVALIDARG, || unsafe { copy_sub(&*this, base, sub, linear as *mut u8, row_pitch, slice_pitch, true) })
}

unsafe extern "C" fn copy_from_subresource(this: *mut Computer, linear: *mut u8, plane: u32, sub: u32, _sample: u32, base: *const u8, row_pitch: u32, slice_pitch: u32) -> i32 {
    if plane != 0 || base.is_null() || linear.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: as above.
    guard("XGTextureAddressComputer::CopyFromSubresource", E_INVALIDARG, || unsafe { copy_sub(&*this, base as *mut u8, sub, linear, row_pitch, slice_pitch, false) })
}

/// `XG_PACKED_MIP_DESC`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PackedMipDesc {
    pub standard_mips: u8,
    pub packed_mips: u8,
    pub packed_tiles: u32,
    pub packed_start: u32,
}

/// `XG_SUBRESOURCE_TILING` (`XG_PACKED_TILE` as the start of a packed mip).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SubresourceTiling {
    pub width: u32,
    pub height: u16,
    pub depth: u16,
    pub start: u32,
}

const TILE: u64 = 65536;

impl Computer {
    /// The resource in 64 KiB tiles: the total, the packed mips, the tile
    /// shape in texels, and each subresource's tiling (mip-major within a
    /// slice). A tiled image in a 64 KiB mode has one tile a block and its
    /// mip tail packed; anything else is described as one packed run.
    fn tiling(&self) -> (u32, PackedMipDesc, [u32; 3], Vec<SubresourceTiling>) {
        let total = self.layout.size_bytes.div_ceil(TILE) as u32;
        match &self.shape {
            Shape::Tiled { layout, slices, .. } if layout.block_log2 == 16 => {
                let first_tail = layout.levels.iter().position(|l| l.tail.is_some()).unwrap_or(layout.levels.len()) as u32;
                let tail_at = layout.levels.get(first_tail as usize).map_or(0, |l| l.offset);
                let packed = PackedMipDesc { standard_mips: first_tail as u8, packed_mips: (self.levels - first_tail) as u8, packed_tiles: u32::from(first_tail < self.levels), packed_start: (tail_at / TILE) as u32 };
                let shape = [layout.block_w * self.block, layout.block_h * self.block, 1];
                let mut subs = Vec::new();
                for s in 0..*slices {
                    for (m, l) in layout.levels.iter().enumerate() {
                        let base = u64::from(s) * layout.slice_size;
                        subs.push(if (m as u32) < first_tail {
                            SubresourceTiling { width: l.pitch / layout.block_w, height: l.height.div_ceil(layout.block_h) as u16, depth: 1, start: ((base + l.offset) / TILE) as u32 }
                        } else {
                            SubresourceTiling { start: u32::MAX, ..Default::default() }
                        });
                    }
                }
                (total, packed, shape, subs)
            }
            _ => {
                let packed = PackedMipDesc { standard_mips: 0, packed_mips: self.levels as u8, packed_tiles: total, packed_start: 0 };
                let n = self.levels * u32::from(self.desc.depth_or_array_size.max(1));
                (total, packed, [0; 3], vec![SubresourceTiling { start: u32::MAX, ..Default::default() }; n as usize])
            }
        }
    }
}

unsafe extern "C" fn get_resource_tiling(this: *mut Computer, total: *mut u32, packed: *mut PackedMipDesc, shape: *mut [u32; 3], count: *mut u32, first: u32, subs: *mut SubresourceTiling) -> i32 {
    // SAFETY: our computer; the caller's optional outputs.
    unsafe {
        let (t, p, sh, all) = (*this).tiling();
        if !total.is_null() {
            total.write(t);
        }
        if !packed.is_null() {
            packed.write(p);
        }
        if !shape.is_null() {
            shape.write(sh);
        }
        if !count.is_null() {
            let n = (*count as usize).min(all.len().saturating_sub(first as usize));
            if !subs.is_null() {
                std::ptr::copy_nonoverlapping(all.as_ptr().add(first as usize), subs, n);
            }
            count.write(n as u32);
        }
    }
    S_OK
}

unsafe extern "C" fn get_texture_view_descriptor(_this: *mut Computer, _plane: u32, _out: *mut [u32; 8]) -> i32 {
    log::once("xg view descriptor", "textures: XGTextureAddressComputer::GetTextureViewDescriptor refused");
    E_NOTIMPL
}

unsafe extern "C" fn is_tiled_resource(_this: *mut Computer) -> bool {
    false
}

unsafe extern "C" fn get_swizzle_pattern_info(this: *mut Computer, plane: u32, out: *mut SwizzlePatternInfo) -> i32 {
    if plane != 0 || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: our computer, the caller's output.
    let c = unsafe { &*this };
    let info = match &c.shape {
        Shape::Linear(_) => SwizzlePatternInfo { equation_index: 0, block_width: 1, block_height: 1, block_slices: 1 },
        Shape::Tiled { layout, mode, .. } => SwizzlePatternInfo { equation_index: *mode, block_width: layout.block_w, block_height: layout.block_h, block_slices: 1 },
    };
    // SAFETY: the caller's output.
    unsafe { out.write(info) };
    S_OK
}

/// The computer's virtual functions, in `xg_xs.h` order.
#[repr(transparent)]
struct VTable([*const (); 14]);
// SAFETY: function pointers, read only.
unsafe impl Sync for VTable {}

static VTABLE: VTable = VTable([
    add_ref as *const (),
    release as *const (),
    get_resource_layout as *const (),
    get_resource_size_bytes as *const (),
    get_resource_base_alignment_bytes as *const (),
    get_mip_level_offset_bytes as *const (),
    get_texel_element_offset_bytes as *const (),
    get_texel_coordinate as *const (),
    copy_into_subresource as *const (),
    copy_from_subresource as *const (),
    get_resource_tiling as *const (),
    get_texture_view_descriptor as *const (),
    is_tiled_resource as *const (),
    get_swizzle_pattern_info as *const (),
]);

/// `XGCreateTextureComputer`.
#[unsafe(export_name = "XGCreateTextureComputer")]
pub unsafe extern "C" fn xg_create_texture_computer(desc: *const ResourceDesc, out: *mut *mut c_void) -> i32 {
    guard("XGCreateTextureComputer", E_INVALIDARG, || create(desc, out))
}

fn create(desc: *const ResourceDesc, out: *mut *mut c_void) -> i32 {
    if desc.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the caller's description.
    let d = unsafe { *desc };
    match Computer::new(&d) {
        Some(c) => {
            // SAFETY: the caller's output.
            unsafe { out.write(Box::into_raw(Box::new(c)) as *mut c_void) };
            S_OK
        }
        None => {
            log::line(&format!("textures: XGCreateTextureComputer: unsupported {d:?}"));
            if dxgi_element(d.format).is_none() { E_INVALIDARG } else { E_OUTOFMEMORY }
        }
    }
}

/// `XGSuggestSwizzleMode`: linear, the layout every texture here uses
/// unless the game names another.
#[unsafe(export_name = "XGSuggestSwizzleMode")]
pub unsafe extern "C" fn xg_suggest_swizzle_mode(desc: *const ResourceDesc, _flags: u32, out: *mut u32) -> i32 {
    if desc.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the caller's output.
    unsafe { out.write(LAYOUT_SWIZZLE) };
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(w: u64, h: u32, depth: u16, mips: u16, format: u32, layout: u32) -> ResourceDesc {
        ResourceDesc { dimension: 3, alignment: 0, width: w, height: h, depth_or_array_size: depth, mip_levels: mips, format, sample_count: 1, sample_quality: 0, layout, misc_flags: 0 }
    }

    /// Calls a computer's virtual method by slot, as the game does.
    fn method<F: Copy>(c: *mut c_void, slot: usize) -> F {
        // SAFETY: our computers start with their vtable pointer.
        unsafe {
            let vt = *(c as *const *const usize);
            std::mem::transmute_copy(&*vt.add(slot))
        }
    }

    #[test]
    fn structures_match_the_gdk_header_sizes() {
        // XG_MIPLEVEL_LAYOUT: 3 u64, 13 u32 (to 8-byte alignment), 2 u64, 3 u32.
        assert_eq!(std::mem::size_of::<MipLevelLayout>(), 24 + 56 + 16 + 16);
        assert_eq!(std::mem::size_of::<ResourceDesc>(), 56);
        assert_eq!(std::mem::offset_of!(PlaneLayout, mip_layout), 56);
    }

    #[test]
    fn a_suggested_layout_round_trips_texels() {
        let mut layout = 0;
        // SAFETY: valid pointers.
        unsafe { xg_suggest_swizzle_mode(&desc(64, 64, 1, 0, 28, 0), 0, &mut layout) };
        for l in [layout, LAYOUT_SWIZZLE | 25] {
            let d = desc(100, 60, 2, 3, 28, l);
            let mut c: *mut c_void = std::ptr::null_mut();
            // SAFETY: valid pointers.
            assert_eq!(unsafe { xg_create_texture_computer(&d, &mut c) }, S_OK);
            let size: unsafe extern "C" fn(*mut c_void) -> u64 = method(c, 3);
            let into: unsafe extern "C" fn(*mut c_void, *mut u8, u32, u32, *const u8, u32, u32) -> i32 = method(c, 8);
            let from: unsafe extern "C" fn(*mut c_void, *mut u8, u32, u32, u32, *const u8, u32, u32) -> i32 = method(c, 9);
            let rel: unsafe extern "C" fn(*mut c_void) -> u32 = method(c, 1);
            // SAFETY: the computer's own methods on buffers of the sizes it gives.
            unsafe {
                let mut mem = vec![0u8; size(c) as usize];
                // Subresource 4: mip 1 of slice 1 (3 mips a slice), 50x30.
                let src: Vec<u8> = (0..50 * 30 * 4).map(|i| (i * 7 % 251) as u8).collect();
                assert_eq!(into(c, mem.as_mut_ptr(), 0, 4, src.as_ptr(), 200, 6000), S_OK);
                let mut back = vec![0u8; src.len()];
                assert_eq!(from(c, back.as_mut_ptr(), 0, 4, 0, mem.as_ptr(), 200, 6000), S_OK);
                assert_eq!(back, src, "layout {l:#x}");
                assert_eq!(rel(c), 0);
            }
        }
    }
}

/// A texture's console layout, for the runtime's own use (sizes for the game's placements; texels out of
/// console memory into PC textures).
pub struct Layout(Computer);

impl Layout {
    pub fn new(desc: &ResourceDesc) -> Option<Self> {
        Computer::new(desc).map(Self)
    }

    pub fn size(&self) -> u64 {
        self.0.layout.size_bytes
    }

    pub fn alignment(&self) -> u64 {
        self.0.layout.base_alignment_bytes
    }

    pub fn levels(&self) -> u32 {
        self.0.levels
    }

    /// Subresource `sub`'s size in elements (blocks of a block-compressed format): width, height, depth.
    pub fn extent(&self, sub: u32) -> Option<(u32, u32, u32)> {
        self.0.subresource(sub).map(|(_, _, we, he, de)| (we, he, de))
    }

    /// Subresources: levels times slices (a 3D texture has one slice).
    pub fn subresources(&self) -> u32 {
        let slices = if self.0.desc.dimension == DIM_TEXTURE3D { 1 } else { u32::from(self.0.desc.depth_or_array_size.max(1)) };
        self.0.levels * slices
    }

    /// Copies subresource `sub` out of the texture at `base` into rows `row_pitch` bytes apart (slices
    /// `slice_pitch` apart); false for a subresource it does not have.
    ///
    /// # Safety
    /// `base` must hold the whole texture (`size` bytes); `out` the subresource's rows.
    pub unsafe fn read(&self, base: *const u8, sub: u32, out: *mut u8, row_pitch: u32, slice_pitch: u32) -> bool {
        // SAFETY: as the caller promises.
        unsafe { copy_sub(&self.0, base as *mut u8, sub, out, row_pitch, slice_pitch, false) == S_OK }
    }
}

/// Where a subresource's elements are in the console layout, for a GPU copy out of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Rows `pitch` bytes apart from `offset` (D3D12's footprint: rows 256-byte and levels 512-byte aligned).
    Linear { offset: u64, pitch: u32, width: u32, height: u32, depth: u32 },
    /// A thin tiled level: blocks of `1 << block_log2` bytes from `offset`, each element's place in its block the
    /// XOR of the coordinate bits `pattern` selects (x in bits 0..16, y 16..32, slice 32..48 of each entry).
    Tiled { offset: u64, slice: u32, width: u32, height: u32, element_bytes: u32, pitch_blocks: u32, block_log2: u32, block_width: u32, block_height: u32, tail: (u32, u32), pattern: [u64; 20] },
}

impl Layout {
    /// The bytes per element and texels per element side.
    pub fn element(&self) -> (u32, u32) {
        (self.0.bytes, self.0.block)
    }

    /// Where subresource `sub` is, when a GPU copy can take it from there.
    pub fn source(&self, sub: u32) -> Option<Source> {
        let (mip, slice, we, he, de) = self.0.subresource(sub)?;
        match &self.0.shape {
            Shape::Linear(l) => {
                let level = l.levels.get(mip as usize)?;
                let offset = if self.0.desc.dimension == DIM_TEXTURE3D { level.offset } else { l.slice_size * u64::from(slice) + level.offset };
                Some(Source::Linear { offset, pitch: level.pitch as u32, width: level.width, height: level.height, depth: de })
            }
            Shape::Tiled { layout, pattern, .. } => {
                let level = layout.levels.get(mip as usize)?;
                Some(Source::Tiled {
                    offset: layout.slice_size * u64::from(slice) + level.offset,
                    slice,
                    width: we,
                    height: he,
                    element_bytes: self.0.bytes,
                    pitch_blocks: level.pitch / layout.block_w,
                    block_log2: layout.block_log2,
                    block_width: layout.block_w,
                    block_height: layout.block_h,
                    tail: level.tail.unwrap_or((0, 0)),
                    pattern: *pattern,
                })
            }
        }
    }
}

impl Layout {
    /// Byte offset of element (x, y) of subresource `sub` from the texture's base, for a tiled layout whose base
    /// address has `pipe_bank_xor` below its block size (`tiling::texel_offset`).
    pub fn texel_offset(&self, sub: u32, x: u32, y: u32, pipe_bank_xor: u64) -> u64 {
        let Some((mip, slice, ..)) = self.0.subresource(sub) else { return 0 };
        match &self.0.shape {
            Shape::Tiled { layout, pattern, .. } => tiling::texel_offset(layout, pattern, mip as usize, x, y, slice, pipe_bank_xor),
            Shape::Linear(_) => self.0.element_offset(mip, x, y, slice),
        }
    }
}
