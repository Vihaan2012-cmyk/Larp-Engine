//! A console image as the tiling math needs it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dim {
    D1,
    D2,
    D3,
    Cube,
    D1Array,
    D2Array,
    D2Msaa,
    D2MsaaArray,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageDesc {
    /// The image's address (its pipe/bank swizzle in the bits below the block size).
    pub address: u64,
    pub width: u32,
    pub height: u32,
    /// Depth for 3D images, layers (cube faces / 6 for cubes) otherwise.
    pub depth: u32,
    pub last_level: u32,
    /// Swizzle mode: 0 linear, then the 256 B / 4 KiB / 64 KiB modes.
    pub sw_mode: u32,
    pub dim: Dim,
}
