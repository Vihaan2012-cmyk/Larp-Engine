//! Console textures: their memory layouts (AMD's GFX10 swizzle patterns and the console's linear layout), the
//! console's layout library (`xg_xs.dll`) answered with them, and texels brought out of console layouts into PC
//! textures.

pub mod dds;
pub mod image;
pub mod layout;
pub mod packed;
pub mod swizzle_tables;
pub mod tiling;
pub mod xg;
