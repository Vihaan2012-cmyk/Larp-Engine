//! Where a texel of a console image lives: GFX10 swizzle modes (as AMD's
//! addrlib defines them, for RB+ chips such as the console's), for thin
//! (2D, 2D array, cube, 1D) images with one sample.
//!
//! An image in a 256 B, 4 KiB or 64 KiB swizzle mode is a grid of blocks,
//! each the same pattern: every bit of a texel's byte offset inside the
//! block is the XOR of some bits of its x, y (and slice) coordinates
//! ([`crate::swizzle_tables`]). The `_X` and `_T` modes also XOR bits that
//! depend on the chip's pipe and packer counts ([`TileConfig`]) and on the
//! image's own pipe/bank swizzle, which the console keeps in the low bits
//! of the image's address (below the block size).
//!
//! Mip levels go from the smallest up: small levels share one block (the
//! mip tail) at the start, larger ones follow; slices repeat the whole
//! chain (the layout `ComputeSurfaceInfoMacroTiled` computes).

use crate::image::{Dim, ImageDesc};
use crate::swizzle_tables as t;

/// The chip's pipe and packer counts (log2), from `GB_ADDR_CONFIG`; the XOR
/// modes depend on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileConfig {
    pub pipes_log2: u32,
    pub pkrs_log2: u32,
}

impl Default for TileConfig {
    /// A guess for the console's GPU (16 pipes, 16 packers, as on the PC
    /// parts of its size); not checked against the console yet.
    fn default() -> Self {
        TileConfig { pipes_log2: 4, pkrs_log2: 4 }
    }
}

/// log2 of a swizzle mode's block size in bytes (None: linear or a mode
/// GFX10 does not have).
pub fn block_log2(mode: u32) -> Option<u32> {
    match mode {
        1 | 2 => Some(8),
        5 | 6 | 21 | 22 | 23 => Some(12),
        9 | 10 | 17 | 18 | 24..=27 => Some(16),
        _ => None,
    }
}

fn is_xor(mode: u32) -> bool {
    matches!(mode, 17 | 18 | 21..=27)
}

/// The pattern table row a thin image in `mode` uses (None: a mode with no
/// thin pattern, such as 4 KiB R_X).
fn pattern_info(mode: u32, elem_log2: u32, cfg: TileConfig) -> Option<[u16; 5]> {
    let table: &[[u16; 5]] = match mode {
        1 => &t::PAT_256_S,
        2 => &t::PAT_256_D,
        5 => &t::PAT_4K_S,
        6 => &t::PAT_4K_D,
        21 => &t::PAT_4K_S_X,
        22 => &t::PAT_4K_D_X,
        9 => &t::PAT_64K_S,
        10 => &t::PAT_64K_D,
        17 => &t::PAT_64K_S_T,
        18 => &t::PAT_64K_D_T,
        25 => &t::PAT_64K_S_X,
        26 => &t::PAT_64K_D_X,
        24 => &t::PAT_64K_Z_X_1XAA,
        27 => &t::PAT_64K_R_X_1XAA,
        _ => return None,
    };
    row(table, mode, elem_log2, cfg)
}

/// A table's row for an element size: the XOR modes' rows start at the
/// one for the chip's pipe and packer counts.
fn row(table: &[[u16; 5]], mode: u32, elem_log2: u32, cfg: TileConfig) -> Option<[u16; 5]> {
    let base = if is_xor(mode) {
        let mut b = cfg.pipes_log2 * 5;
        if cfg.pkrs_log2 >= 2 {
            b += (2 * cfg.pkrs_log2 - 2) * 5;
        }
        b
    } else {
        0
    };
    table.get((base + elem_log2) as usize).copied()
}

/// The 20 address-bit equations of a mode's block (bits past the block
/// size are unused).
pub fn pattern(mode: u32, elem_log2: u32, cfg: TileConfig) -> Option<[u64; 20]> {
    expand(pattern_info(mode, elem_log2, cfg)?)
}

/// The block equations of a 3D image (a thick layout: blocks span
/// slices too) in `mode`; None for a mode with no 3D pattern.
pub fn pattern_3d(mode: u32, elem_log2: u32, cfg: TileConfig) -> Option<[u64; 20]> {
    let table: &[[u16; 5]] = match mode {
        5 => &t::PAT_4K_S3,
        21 => &t::PAT_4K_S3_X,
        9 => &t::PAT_64K_S3,
        25 => &t::PAT_64K_S3_X,
        17 => &t::PAT_64K_S3_T,
        26 => &t::PAT_64K_D3_X,
        _ => return None,
    };
    expand(row(table, mode, elem_log2, cfg)?)
}

fn expand(p: [u16; 5]) -> Option<[u64; 20]> {
    let mut out = [0u64; 20];
    out[..8].copy_from_slice(t::NIBBLE01.get(p[1] as usize)?);
    out[8..12].copy_from_slice(t::NIBBLE2.get(p[2] as usize)?);
    out[12..16].copy_from_slice(t::NIBBLE3.get(p[3] as usize)?);
    out[16..20].copy_from_slice(t::NIBBLE4.get(p[4] as usize)?);
    Some(out)
}

/// A texel's byte offset inside its block.
pub fn block_offset(pattern: &[u64; 20], bits: u32, x: u32, y: u32, z: u32) -> u64 {
    let coords = u64::from(x & 0xFFFF) | (u64::from(y & 0xFFFF) << 16) | (u64::from(z & 0xFFFF) << 32);
    let mut off = 0u64;
    for (i, &p) in pattern.iter().enumerate().take(bits as usize) {
        off |= u64::from((p & coords).count_ones() & 1) << i;
    }
    off
}

/// Block width and height in texels for a thin image (64 KiB at 4 bytes a
/// texel: 128 x 128).
pub fn block_dims(block_log2: u32, elem_log2: u32) -> (u32, u32) {
    let n = block_log2 - elem_log2;
    let w = n.div_ceil(2);
    (1 << w, 1 << (n - w))
}

/// Where one level of a tiled image is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TiledLevel {
    pub width: u32,
    pub height: u32,
    /// Byte offset of the level within a slice's mip chain.
    pub offset: u64,
    /// Pitch in texels (a whole number of blocks).
    pub pitch: u32,
    /// For a level in the mip tail, its texel origin inside the tail block.
    pub tail: Option<(u32, u32)>,
}

/// The layout of a thin tiled image: its levels, and the bytes of one
/// slice's mip chain (slices follow each other).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TiledLayout {
    pub elem_log2: u32,
    pub block_log2: u32,
    pub block_w: u32,
    pub block_h: u32,
    pub levels: Vec<TiledLevel>,
    pub slice_size: u64,
}

/// The layout addrlib computes for a thin image in a 256 B / 4 KiB / 64 KiB
/// mode (`ComputeSurfaceInfoMacroTiled`, one sample).
pub fn thin_layout(width: u32, height: u32, levels: u32, mode: u32, elem_log2: u32) -> Option<TiledLayout> {
    let blog = block_log2(mode)?;
    let (bw, bh) = block_dims(blog, elem_log2);
    let block = 1u64 << blog;
    let size = |m: u32| ((width >> m).max(1), (height >> m).max(1));
    if levels <= 1 {
        let (pitch, h) = (width.next_multiple_of(bw), height.next_multiple_of(bh));
        let slice_size = u64::from(pitch) * u64::from(h) << elem_log2;
        return Some(TiledLayout { elem_log2, block_log2: blog, block_w: bw, block_h: bh, levels: vec![TiledLevel { width, height, offset: 0, pitch, tail: None }], slice_size });
    }
    if blog <= 8 {
        // 256 B blocks (`ComputeSurfaceInfoMicroTiled`): no mip tail; the
        // levels follow each other, smallest first.
        let mut out = vec![TiledLevel { width: 0, height: 0, offset: 0, pitch: 0, tail: None }; levels as usize];
        let mut offset = 0u64;
        for m in (0..levels).rev() {
            let (w, h) = size(m);
            let (pitch, ah) = (w.next_multiple_of(bw), h.next_multiple_of(bh));
            out[m as usize] = TiledLevel { width: w, height: h, offset, pitch, tail: None };
            offset += u64::from(pitch) * u64::from(ah) << elem_log2;
        }
        return Some(TiledLayout { elem_log2, block_log2: blog, block_w: bw, block_h: bh, levels: out, slice_size: offset });
    }
    // The mip tail: levels at most half a block wide and a block high, and
    // no more than the tail holds.
    let (tail_w, tail_h) = (bw >> 1, bh);
    let max_in_tail = if blog <= 11 { 1 + (1 << (blog - 9)) } else { blog - 4 };
    let mut first_tail = levels;
    let mut chain = 0u64;
    let mut sizes = Vec::new();
    for m in 0..levels {
        let (w, h) = size(m);
        if w <= tail_w && h <= tail_h && levels - m <= max_in_tail {
            first_tail = m;
            chain += block;
            break;
        }
        let (pitch, ah) = (w.next_multiple_of(bw), h.next_multiple_of(bh));
        let s = u64::from(pitch) * u64::from(ah) << elem_log2;
        sizes.push((pitch, s));
        chain += s;
    }
    let mut out = vec![TiledLevel { width: 0, height: 0, offset: 0, pitch: 0, tail: None }; levels as usize];
    // Levels before the tail, largest last: the tail block comes first.
    let mut offset = if first_tail != levels { block } else { 0 };
    for m in (0..first_tail).rev() {
        let (w, h) = size(m);
        let (pitch, s) = sizes[m as usize];
        out[m as usize] = TiledLevel { width: w, height: h, offset, pitch, tail: None };
        offset += s;
    }
    let (b2w, b2h) = [(16u32, 16u32), (16, 8), (8, 8), (8, 4), (4, 4)][elem_log2 as usize];
    for m in first_tail..levels {
        let (w, h) = size(m);
        let k = max_in_tail - 1 - (m - first_tail);
        let mip_off: u32 = if k > 6 { 16 << k } else { k << 8 };
        let bit = |s: u32, b: u32| (mip_off >> s) & b;
        let mut mx = bit(9, 1) | bit(10, 2) | bit(11, 4) | bit(12, 8) | bit(13, 16) | bit(14, 32);
        let mut my = bit(8, 1) | bit(9, 2) | bit(10, 4) | bit(11, 8) | bit(12, 16) | bit(13, 32);
        if blog & 1 != 0 {
            std::mem::swap(&mut mx, &mut my);
            if elem_log2 & 1 != 0 {
                my = (my << 1) | (mx & 1);
                mx >>= 1;
            }
        }
        out[m as usize] = TiledLevel { width: w, height: h, offset: 0, pitch: tail_w.max(1), tail: Some((mx * b2w, my * b2h)) };
    }
    Some(TiledLayout { elem_log2, block_log2: blog, block_w: bw, block_h: bh, levels: out, slice_size: chain })
}

/// Byte offset of texel (x, y) of `level` in `slice` from the image's
/// (block-aligned) base, for a thin tiled image; `pipe_bank_xor` is the
/// image address's bits below the block size.
pub fn texel_offset(layout: &TiledLayout, pattern: &[u64; 20], level: usize, x: u32, y: u32, slice: u32, pipe_bank_xor: u64) -> u64 {
    let l = &layout.levels[level];
    let (tx, ty) = l.tail.map_or((x, y), |(ox, oy)| (x + ox, y + oy));
    let pb = u64::from(l.pitch / layout.block_w);
    let blk = u64::from(y / layout.block_h) * pb + u64::from(x / layout.block_w);
    let in_block = block_offset(pattern, layout.block_log2, tx, ty, slice);
    layout.slice_size * u64::from(slice) + l.offset + (blk << layout.block_log2) + (in_block ^ pipe_bank_xor)
}

/// One level of a thick (3D) image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThickLevel {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// Byte offset of the level inside each group of `block_d` slices.
    pub offset: u64,
    /// Pitch in elements (a whole number of blocks).
    pub pitch: u32,
    /// For a level in the mip tail, its element origin inside the tail block.
    pub tail: Option<(u32, u32)>,
}

/// The layout of a 3D image in a 4 KiB / 64 KiB mode: blocks are
/// `block_w x block_h x block_d` elements, and every group of `block_d`
/// slices holds a whole mip chain (`group_size` bytes), the mip tail's block
/// first (addrlib's `ComputeSurfaceInfoMacroTiled` for thick modes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThickLayout {
    pub elem_log2: u32,
    pub block_log2: u32,
    pub block_w: u32,
    pub block_h: u32,
    pub block_d: u32,
    pub levels: Vec<ThickLevel>,
    pub group_size: u64,
    pub groups: u32,
}

impl ThickLayout {
    /// The image's bytes.
    pub fn size(&self) -> u64 {
        self.group_size * u64::from(self.groups)
    }
}

/// Block dimensions in elements of a thick mode (addrlib
/// `ComputeThickBlockDimension`).
pub fn thick_block_dims(block_log2: u32, elem_log2: u32) -> (u32, u32, u32) {
    const BLOCK_1K: [(u32, u32, u32); 5] = [(16, 8, 8), (8, 8, 8), (8, 8, 4), (8, 4, 4), (4, 4, 4)];
    let (w, h, d) = BLOCK_1K[elem_log2 as usize];
    let k = block_log2 - 10;
    let (avg, rest) = (k / 3, k % 3);
    (w << avg, h << (avg + rest / 2), d << (avg + u32::from(rest != 0)))
}

/// The layout of a 3D image (in elements) in a 4 KiB or 64 KiB mode.
pub fn thick_layout(width: u32, height: u32, depth: u32, levels: u32, mode: u32, elem_log2: u32) -> Option<ThickLayout> {
    let blog = block_log2(mode)?;
    if blog < 12 || elem_log2 > 4 {
        return None;
    }
    let (bw, bh, bd) = thick_block_dims(blog, elem_log2);
    let block = 1u64 << blog;
    let size = |m: u32| ((width >> m).max(1), (height >> m).max(1), (depth >> m).max(1));
    let groups = depth.div_ceil(bd);
    let levels = levels.max(1);
    let mut out = vec![ThickLevel { width: 0, height: 0, depth: 0, offset: 0, pitch: 0, tail: None }; levels as usize];
    if levels == 1 {
        let (pitch, h) = (width.next_multiple_of(bw), height.next_multiple_of(bh));
        let slice = u64::from(pitch) * u64::from(h) << elem_log2;
        out[0] = ThickLevel { width, height, depth, offset: 0, pitch, tail: None };
        return Some(ThickLayout { elem_log2, block_log2: blog, block_w: bw, block_h: bh, block_d: bd, levels: out, group_size: slice * u64::from(bd), groups });
    }
    // The tail: levels within the block with one dimension halved (which
    // one by the block size), and no more of them than it holds.
    let (mut tw, mut th) = (bw, bh);
    match blog % 3 {
        0 => th >>= 1,
        1 => tw >>= 1,
        _ => {}
    }
    let eff = blog - (blog - 8) / 3;
    let max_in_tail = if eff <= 11 { 1 + (1 << (eff - 9)) } else { eff - 4 };
    let mut first_tail = levels;
    let mut chain = 0u64;
    let mut group_sizes = Vec::new();
    for m in 0..levels {
        let (w, h, _) = size(m);
        if w <= tw && h <= th && levels - m <= max_in_tail {
            first_tail = m;
            chain += block / u64::from(bd);
            break;
        }
        let (pitch, ah) = (w.next_multiple_of(bw), h.next_multiple_of(bh));
        let slice = u64::from(pitch) * u64::from(ah) << elem_log2;
        group_sizes.push((pitch, slice * u64::from(bd)));
        chain += slice;
    }
    let mut offset = if first_tail != levels { block } else { 0 };
    for m in (0..first_tail).rev() {
        let (w, h, d) = size(m);
        let (pitch, g) = group_sizes[m as usize];
        out[m as usize] = ThickLevel { width: w, height: h, depth: d, offset, pitch, tail: None };
        offset += g;
    }
    // Tail levels' origins, in 256-byte 3D micro blocks.
    let (b3w, b3h) = [(8u32, 4u32), (4, 4), (4, 4), (4, 2), (2, 2)][elem_log2 as usize];
    for m in first_tail..levels {
        let (w, h, d) = size(m);
        let k = max_in_tail - 1 - (m - first_tail);
        let mip_off: u32 = if k > 6 { 16 << k } else { k << 8 };
        let bit = |s: u32, b: u32| (mip_off >> s) & b;
        let mut mx = bit(9, 1) | bit(10, 2) | bit(11, 4) | bit(12, 8) | bit(13, 16) | bit(14, 32);
        let mut my = bit(8, 1) | bit(9, 2) | bit(10, 4) | bit(11, 8) | bit(12, 16) | bit(13, 32);
        if blog & 1 != 0 {
            std::mem::swap(&mut mx, &mut my);
            if elem_log2 & 1 != 0 {
                my = (my << 1) | (mx & 1);
                mx >>= 1;
            }
        }
        out[m as usize] = ThickLevel { width: w, height: h, depth: d, offset: 0, pitch: tw.max(1), tail: Some((mx * b3w, my * b3h)) };
    }
    Some(ThickLayout { elem_log2, block_log2: blog, block_w: bw, block_h: bh, block_d: bd, levels: out, group_size: chain * u64::from(bd), groups })
}

/// Copies a 3D tiled image's texels out into linear rows, one buffer per
/// level holding its slices one after another (`img` in elements).
fn detile_3d(img: &ImageDesc, elem_log2: u32, cfg: TileConfig, read: impl Fn(u64, &mut [u8])) -> Option<Vec<Vec<u8>>> {
    let pat = pattern_3d(img.sw_mode, elem_log2, cfg)?;
    let layout = thick_layout(img.width, img.height, img.depth, img.last_level + 1, img.sw_mode, elem_log2)?;
    let block = 1u64 << layout.block_log2;
    let pbx = img.address & (block - 1);
    let e = 1usize << elem_log2;
    let part = |x: u32, y: u32, z: u32| block_offset(&pat, layout.block_log2, x, y, z);
    let mut out = Vec::new();
    for l in &layout.levels {
        let (ox, oy) = l.tail.unwrap_or((0, 0));
        let cols: Vec<(u64, u64)> = (0..l.width).map(|x| (part(x + ox, 0, 0), u64::from(x / layout.block_w))).collect();
        let pb = u64::from(l.pitch / layout.block_w);
        let (w, h) = (l.width as usize, l.height as usize);
        let mut data = vec![0u8; w * h * l.depth as usize * e];
        for z in 0..l.depth {
            let zs = part(0, 0, z);
            let base = layout.group_size * u64::from(z / layout.block_d) + l.offset;
            for y in 0..l.height {
                let row = part(0, y + oy, 0) ^ zs;
                let brow = u64::from(y / layout.block_h) * pb;
                for (x, &(cx, bx)) in cols.iter().enumerate() {
                    let off = base + ((brow + bx) << layout.block_log2) + ((cx ^ row) ^ pbx);
                    let at = ((z as usize * h + y as usize) * w + x) * e;
                    read(off, &mut data[at..at + e]);
                }
            }
        }
        out.push(data);
    }
    Some(out)
}

/// Copies a thin tiled image's texels out into linear rows (`pitch` bytes
/// apart, level by level, slice by slice): `read` gives the image's bytes
/// at an offset from its block-aligned base; a 3D image's levels hold
/// their slices one after another. None for a layout this does not handle
/// (MSAA, linear, unknown modes).
pub fn detile(img: &ImageDesc, elem_log2: u32, cfg: TileConfig, read: impl Fn(u64, &mut [u8])) -> Option<Vec<Vec<u8>>> {
    if img.dim == Dim::D3 {
        return detile_3d(img, elem_log2, cfg, read);
    }
    if matches!(img.dim, Dim::D2Msaa | Dim::D2MsaaArray) {
        return None;
    }
    let pat = pattern(img.sw_mode, elem_log2, cfg)?;
    let layout = thin_layout(img.width, img.height, img.last_level + 1, img.sw_mode, elem_log2)?;
    let block = 1u64 << layout.block_log2;
    let pbx = img.address & (block - 1);
    let slices = if img.dim == Dim::Cube { img.depth * 6 } else { img.depth };
    let e = 1usize << elem_log2;
    let mut out = Vec::new();
    // Every offset bit is an XOR of coordinate bits, so a texel's offset
    // in its block is the XOR of what its x, its y and its slice give:
    // worked out once per column, row and slice.
    let part = |x: u32, y: u32, z: u32| block_offset(&pat, layout.block_log2, x, y, z);
    for s in 0..slices {
        let zs = part(0, 0, s);
        for l in &layout.levels {
            let (ox, oy) = l.tail.unwrap_or((0, 0));
            let cols: Vec<(u64, u64)> = (0..l.width).map(|x| (part(x + ox, 0, 0), u64::from(x / layout.block_w))).collect();
            let pb = u64::from(l.pitch / layout.block_w);
            let base = layout.slice_size * u64::from(s) + l.offset;
            let mut data = vec![0u8; l.width as usize * l.height as usize * e];
            for y in 0..l.height {
                let row = part(0, y + oy, 0) ^ zs;
                let brow = u64::from(y / layout.block_h) * pb;
                for (x, &(cx, bx)) in cols.iter().enumerate() {
                    let off = base + ((brow + bx) << layout.block_log2) + ((cx ^ row) ^ pbx);
                    let at = (y as usize * l.width as usize + x) * e;
                    read(off, &mut data[at..at + e]);
                }
            }
            out.push(data);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_square_or_twice_as_wide() {
        assert_eq!(block_dims(16, 2), (128, 128));
        assert_eq!(block_dims(16, 0), (256, 256));
        assert_eq!(block_dims(16, 1), (256, 128));
        assert_eq!(block_dims(12, 2), (32, 32));
        assert_eq!(block_dims(8, 2), (8, 8));
    }

    #[test]
    fn every_texel_of_a_3d_block_gets_its_own_bytes() {
        for mode in [5, 9, 17, 21, 25, 26] {
            for elem in 0..5u32 {
                for cfg in [TileConfig { pipes_log2: 2, pkrs_log2: 2 }, TileConfig::default()] {
                    let Some(p) = pattern_3d(mode, elem, cfg) else { continue };
                    let blog = block_log2(mode).unwrap();
                    let (w, h, d) = thick_block_dims(blog, elem);
                    assert_eq!(u64::from(w * h * d) << elem, 1u64 << blog, "mode {mode} elem {elem}");
                    let mut seen = vec![false; 1 << (blog - elem)];
                    for z in 0..d {
                        for y in 0..h {
                            for x in 0..w {
                                let o = block_offset(&p, blog, x, y, z);
                                assert_eq!(o & ((1 << elem) - 1), 0, "mode {mode} elem {elem}");
                                let k = (o >> elem) as usize;
                                assert!(!seen[k], "mode {mode} elem {elem} cfg {cfg:?}: offset {o} twice");
                                seen[k] = true;
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn thick_layouts_cover_their_levels() {
        // 32x32x32 at 8 bytes, one level: 4 KiB blocks of 8x8x8.
        let l = thick_layout(32, 32, 32, 1, 5, 3).unwrap();
        assert_eq!((l.block_w, l.block_h, l.block_d), (8, 8, 8));
        assert_eq!(l.size(), 32 * 32 * 32 * 8);
        // A mip chain: every level's blocks inside its group.
        let l = thick_layout(64, 64, 64, 7, 9, 2).unwrap();
        for v in &l.levels {
            if v.tail.is_none() {
                let blocks = u64::from(v.pitch / l.block_w) * u64::from(v.height.next_multiple_of(l.block_h) / l.block_h);
                assert!(v.offset + (blocks << l.block_log2) <= l.group_size, "{v:?} in {}", l.group_size);
            }
        }
    }

    #[test]
    fn every_texel_of_a_block_gets_its_own_bytes() {
        // A pattern must be a bijection between a block's texels and its
        // element-aligned offsets, in every mode and config.
        for mode in [1, 2, 5, 6, 9, 10, 17, 18, 21, 22, 24, 25, 26, 27] {
            for elem in 0..5u32 {
                for cfg in [TileConfig { pipes_log2: 2, pkrs_log2: 2 }, TileConfig::default()] {
                    let Some(p) = pattern(mode, elem, cfg) else { continue };
                    let blog = block_log2(mode).unwrap();
                    let (w, h) = block_dims(blog, elem);
                    let mut seen = vec![false; 1 << (blog - elem)];
                    for y in 0..h {
                        for x in 0..w {
                            let o = block_offset(&p, blog, x, y, 0);
                            assert_eq!(o & ((1 << elem) - 1), 0, "mode {mode} elem {elem}");
                            let k = (o >> elem) as usize;
                            assert!(!seen[k], "mode {mode} elem {elem} cfg {cfg:?}: offset {o} twice");
                            seen[k] = true;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn detiling_undoes_tiling() {
        // Tile an image with texel_offset, detile it, get it back.
        let cfg = TileConfig::default();
        for (mode, w, h, levels) in [(25u32, 300u32, 200u32, 1u32), (9, 256, 256, 9), (21, 70, 33, 4)] {
            let img = ImageDesc { address: 0x10_0000 | 0x300, width: w, height: h, depth: 2, last_level: levels - 1, sw_mode: mode, dim: Dim::D2Array };
            let pat = pattern(mode, 2, cfg).unwrap();
            let layout = thin_layout(w, h, levels, mode, 2).unwrap();
            let pbx = img.address & ((1 << layout.block_log2) - 1);
            let mut mem = vec![0u8; (layout.slice_size * 2) as usize];
            for s in 0..2 {
                for (m, l) in layout.levels.iter().enumerate() {
                    for y in 0..l.height {
                        for x in 0..l.width {
                            let o = texel_offset(&layout, &pat, m, x, y, s, pbx) as usize;
                            mem[o..o + 4].copy_from_slice(&(x | y << 12 | (m as u32) << 24 | s << 30).to_le_bytes());
                        }
                    }
                }
            }
            let out = detile(&img, 2, cfg, |o, b| b.copy_from_slice(&mem[o as usize..o as usize + b.len()])).unwrap();
            let mut k = 0;
            for s in 0..2u32 {
                for (m, l) in layout.levels.iter().enumerate() {
                    for y in 0..l.height {
                        for x in 0..l.width {
                            let at = ((y * l.width + x) * 4) as usize;
                            assert_eq!(u32::from_le_bytes(out[k][at..at + 4].try_into().unwrap()), x | y << 12 | (m as u32) << 24 | s << 30, "mode {mode} level {m}");
                        }
                    }
                    k += 1;
                }
            }
        }
    }

    #[test]
    fn a_mip_chain_puts_the_tail_first() {
        // 256x256 RGBA8 in 64 KiB S: level 0 is 256 KiB, level 1 64 KiB,
        // the rest share the tail block at the start.
        let l = thin_layout(256, 256, 9, 9, 2).unwrap();
        assert_eq!(l.levels[1].offset, 65536);
        assert_eq!(l.levels[0].offset, 65536 + 65536);
        assert!(l.levels[2].tail.is_some());
        assert_eq!(l.slice_size, 65536 + 65536 + 262144);
    }
}
