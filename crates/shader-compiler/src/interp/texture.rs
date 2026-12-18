//! Textures in GPU mode: the PC views the runtime puts at heap slots, made up per slot so the harness can
//! build the same ones. A descriptor's slot is where it was loaded from (`emit::descriptor_addresses`), as
//! the compiled program finds it.

use super::world::{mix, World};

pub const WIDTH: u32 = 32;
pub const HEIGHT: u32 = 32;
pub const DEPTH: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// R32G32B32A32_FLOAT: words as stored.
    Rgba32Float,
    /// R8G8B8A8_UNORM.
    Rgba8Unorm,
    /// R32_UINT, for atomics.
    R32Uint,
}

impl Format {
    pub fn components(self) -> u32 {
        if self == Format::R32Uint { 1 } else { 4 }
    }
}

/// How a program used a slot, which decides the view the harness makes for it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Use {
    /// The image dimension (`Image::dim`) of the first use; `None` once uses disagree.
    pub dim: Option<u8>,
    pub reads: bool,
    pub writes: bool,
    pub atomics: bool,
    pub samples: bool,
}

/// Dimensions handled: 1D, 2D, 3D and 2D arrays.
pub fn supported(dim: u8) -> bool {
    matches!(dim, 0 | 1 | 2 | 5)
}

pub fn size(dim: u8) -> [u32; 3] {
    match dim {
        0 => [WIDTH, 1, 1],
        1 => [WIDTH, HEIGHT, 1],
        _ => [WIDTH, HEIGHT, DEPTH],
    }
}

pub fn format(slot: u32, used: Use) -> Format {
    if used.atomics {
        Format::R32Uint
    } else if used.writes || slot % 2 == 0 {
        Format::Rgba32Float
    } else {
        Format::Rgba8Unorm
    }
}

/// Texel `index` (x, then y, then z or slice) of the slot's view as stored: one word per component (bytes for
/// RGBA8, packed in one word).
pub fn stored(world: &World, slot: u32, format: Format, index: u32, component: u32) -> u32 {
    let h = mix(world.seed ^ 0x7E47 ^ (slot as u64) << 40 ^ (index as u64) << 8 ^ component as u64);
    match format {
        Format::Rgba32Float => ((((h >> 8) % 2048) as f32) / 16.0 - 64.0).to_bits(),
        Format::Rgba8Unorm => (h >> 16) as u32 & 0xFF,
        Format::R32Uint => (h >> 20) as u32 % 4096,
    }
}

/// What a shader reads for one stored component.
pub fn read(format: Format, word: u32) -> u32 {
    match format {
        Format::Rgba8Unorm => (word as f32 / 255.0).to_bits(),
        _ => word,
    }
}

/// What a store of `value` (float bits, or the integer for R32_UINT) leaves.
pub fn write(format: Format, value: u32) -> u32 {
    match format {
        Format::Rgba8Unorm => {
            let f = f32::from_bits(value);
            (if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) } * 255.0).round_ties_even() as u32
        }
        Format::Rgba32Float => value,
        Format::R32Uint => f32::from_bits(value) as u32,
    }
}

pub fn texel(dim: u8, c: [u32; 3]) -> Option<u32> {
    let [w, h, d] = size(dim);
    (c[0] < w && c[1] < h && c[2] < d).then(|| (c[2] * h + c[1]) * w + c[0])
}

pub fn merge(uses: &mut std::collections::BTreeMap<u32, Use>, slot: u32, u: Use) {
    let e = uses.entry(slot).or_insert(Use { dim: u.dim, ..Use::default() });
    if e.dim != u.dim {
        e.dim = None;
    }
    e.reads |= u.reads;
    e.writes |= u.writes;
    e.atomics |= u.atomics;
    e.samples |= u.samples;
}
