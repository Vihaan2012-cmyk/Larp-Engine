//! The console's D3D12, done with PC D3D12: our objects carry the console's function tables (`tables`), and each
//! method calls the PC device. Methods not written yet log their name once and answer 0.

/// The methods of a console function table we write: `methods!(Table { Method => function, ... })`. Each is
/// checked against the GDK's signature of it when this crate builds (`build/signatures.rs`).
macro_rules! methods {
    ($table:ident { $($method:ident => $f:path),* $(,)? }) => {
        [$((stringify!($method), $f as *const () as usize)),*]
    };
}

mod allocator;
mod arena;
mod bindings;
mod descriptors;
mod completion;
mod device;
mod timing;
mod trail;

/// FNV-1a of `bytes`.
pub(crate) fn pipelines_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}
mod dxgi;
mod fence;
mod formats;
mod icons;
mod inspect;
mod heap;
mod indirect;
mod interfaces;
mod list;
mod object;
mod pipelines;
pub mod present;
mod queries;
mod queue;
mod raytracing;
pub mod resources;
mod samplers;
mod serialize;
mod stream;
pub mod uploads;
mod upscaler;
pub mod tables;
mod virtual_memory;
