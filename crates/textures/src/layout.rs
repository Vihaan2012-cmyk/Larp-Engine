//! The linear texture layout of this platform.
//!
//! The console's textures are laid out by `xg_xs.dll` (which the game asks
//! for layouts and swizzle modes) and read through image descriptors, both
//! of which this project provides; so the linear layout is ours to define.
//! It is chosen so the GPU can copy any level straight into a D3D12
//! texture: rows padded to 256 bytes (D3D12's row pitch alignment), every
//! level starting 512-byte aligned (its placement alignment), mip levels
//! largest first, and array slices (each a whole mip chain) one after
//! another.

/// One mip level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    /// Byte offset of the level within its slice's mip chain.
    pub offset: u64,
    /// Bytes per row of elements.
    pub pitch: u64,
    /// Size in texels.
    pub width: u32,
    pub height: u32,
    /// Size in elements (blocks for compressed formats).
    pub width_e: u32,
    pub height_e: u32,
    /// Depth (3D) or 1.
    pub depth: u32,
    /// Bytes of the level.
    pub size: u64,
}

/// A linear texture: its levels, the bytes of one slice's mip chain, the
/// slice count, and the total.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linear {
    pub levels: Vec<Level>,
    pub slice_size: u64,
    pub slices: u32,
    pub size: u64,
}

pub const ROW_ALIGN: u64 = 256;
pub const LEVEL_ALIGN: u64 = 512;

/// The layout of a `width` x `height` texture with `levels` levels: `depth`
/// slices deep for a 3D texture (`three_d`), else `depth` array slices;
/// `bytes` per element of `block` x `block` texels.
pub fn linear(width: u32, height: u32, depth: u32, three_d: bool, levels: u32, bytes: u32, block: u32) -> Linear {
    let mut out = Vec::new();
    let mut offset = 0u64;
    for m in 0..levels.max(1) {
        let (w, h) = ((width >> m).max(1), (height >> m).max(1));
        let d = if three_d { (depth >> m).max(1) } else { 1 };
        let (we, he) = (w.div_ceil(block), h.div_ceil(block));
        let pitch = (u64::from(we) * u64::from(bytes)).next_multiple_of(ROW_ALIGN);
        let size = pitch * u64::from(he) * u64::from(d);
        out.push(Level { offset, pitch, width: w, height: h, width_e: we, height_e: he, depth: d, size });
        offset = (offset + size).next_multiple_of(LEVEL_ALIGN);
    }
    let slices = if three_d { 1 } else { depth.max(1) };
    Linear { levels: out, slice_size: offset, slices, size: offset * u64::from(slices) }
}

impl Linear {
    /// Byte offset of element (x, y, z) of `level` in `slice`.
    pub fn element_offset(&self, level: usize, x: u32, y: u32, z: u32, slice: u32, bytes: u32) -> u64 {
        let l = &self.levels[level];
        self.slice_size * u64::from(slice) + l.offset + u64::from(z) * l.pitch * u64::from(l.height_e) + u64::from(y) * l.pitch + u64::from(x) * u64::from(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_aligned_for_d3d12_copies() {
        let l = linear(100, 10, 3, false, 3, 4, 1);
        assert_eq!(l.levels[0], Level { offset: 0, pitch: 512, width: 100, height: 10, width_e: 100, height_e: 10, depth: 1, size: 5120 });
        assert_eq!(l.levels[1].offset, 5120);
        assert_eq!(l.levels[1].pitch, 256);
        assert!(l.levels.iter().all(|x| x.offset % LEVEL_ALIGN == 0 && x.pitch % ROW_ALIGN == 0));
        assert_eq!(l.slice_size % LEVEL_ALIGN, 0);
        assert_eq!(l.size, l.slice_size * 3);
        // BC1: 4x4 blocks of 8 bytes.
        let b = linear(256, 256, 1, false, 1, 8, 4);
        assert_eq!((b.levels[0].width_e, b.levels[0].pitch, b.levels[0].size), (64, 512, 512 * 64));
    }
}
