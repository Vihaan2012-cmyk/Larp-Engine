//! Samplers from the console's sampler words (RDNA2 `S#`): programs that build a sampler from constants find it
//! at sampler heap index `LITERAL_SAMPLERS + abi::literal_slot(words)`; the build keeps each slot's words in the
//! pack (`pipelines::pack::SAMPLERS`). Slots the pack does not name hold a trilinear wrapping sampler.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, log};
use shader_compiler::emit::abi;

fn address(clamp: u32) -> D3D12_TEXTURE_ADDRESS_MODE {
    match clamp {
        0 => D3D12_TEXTURE_ADDRESS_MODE_WRAP,
        1 => D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
        2 => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        3 | 5 | 7 => D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
        _ => D3D12_TEXTURE_ADDRESS_MODE_BORDER,
    }
}

/// A PC sampler from the console's four sampler words.
pub fn from_words(w: [u32; 4]) -> D3D12_SAMPLER_DESC {
    let bits = |word: u32, at: u32, n: u32| (word >> at) & ((1 << n) - 1);
    let compare = bits(w[0], 12, 3);
    let aniso = bits(w[0], 9, 3);
    let reduction = bits(w[0], 29, 2);
    let (mag, min, mip) = (bits(w[2], 20, 2), bits(w[2], 22, 2), bits(w[2], 26, 2));
    let linear = |f: u32| f == 1 || f == 3;
    let anisotropic = aniso > 0 && (mag >= 2 || min >= 2);
    let reduction = match (compare != 0, reduction) {
        (true, _) => D3D12_FILTER_REDUCTION_TYPE_COMPARISON,
        (false, 1) => D3D12_FILTER_REDUCTION_TYPE_MINIMUM,
        (false, 2) => D3D12_FILTER_REDUCTION_TYPE_MAXIMUM,
        _ => D3D12_FILTER_REDUCTION_TYPE_STANDARD,
    };
    let filter = if anisotropic {
        D3D12_FILTER(D3D12_FILTER_ANISOTROPIC.0 | (reduction.0 << 7))
    } else {
        let t = |l: bool| if l { 1 } else { 0 };
        D3D12_FILTER((t(linear(min)) << 4) | (t(linear(mag)) << 2) | t(mip == 2) | (reduction.0 << 7))
    };
    let lod = |v: u32| v as f32 / 256.0;
    let bias = ((bits(w[2], 0, 14) as i32) << 18 >> 18) as f32 / 256.0;
    let border = match bits(w[3], 30, 2) {
        1 => [0.0, 0.0, 0.0, 1.0],
        2 => [1.0, 1.0, 1.0, 1.0],
        _ => [0.0; 4],
    };
    D3D12_SAMPLER_DESC {
        Filter: filter,
        AddressU: address(bits(w[0], 0, 3)),
        AddressV: address(bits(w[0], 3, 3)),
        AddressW: address(bits(w[0], 6, 3)),
        MipLODBias: bias,
        MaxAnisotropy: 1 << aniso.min(4),
        ComparisonFunc: D3D12_COMPARISON_FUNC(compare as i32 + 1),
        BorderColor: border,
        MinLOD: lod(bits(w[1], 0, 12)),
        MaxLOD: if mip == 0 { lod(bits(w[1], 0, 12)) } else { lod(bits(w[1], 12, 12)) },
    }
}

/// The sampler heap index of literal slot 0 (0 when there is no room).
pub fn literal_base() -> u32 {
    static BASE: OnceLock<u32> = OnceLock::new();
    *BASE.get_or_init(|| {
        let Some(g) = gpu() else { return 0 };
        let listed = crate::pipelines::service().and_then(|s| s.pack.get(pipelines::pack::SAMPLERS, 0)).map(|b| pipelines::pack::samplers(&b)).unwrap_or_default();
        let made = crate::heap::with(|h| {
            let base = h.samplers.ranges.take(abi::LITERAL_SLOTS)?;
            let fallback = D3D12_SAMPLER_DESC {
                Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                MaxLOD: f32::MAX,
                MaxAnisotropy: 1,
                ..Default::default()
            };
            for k in 0..abi::LITERAL_SLOTS {
                let desc = listed.get(&k).map_or(fallback, |&w| from_words(w));
                // SAFETY: a sampler at a CPU handle of ours.
                unsafe { g.device.CreateSampler(&desc, h.samplers.cpu(base + k)) };
            }
            Some(base)
        });
        log::line(&format!("graphics: {} literal samplers from the pack (the other slots trilinear wrapping)", listed.len()));
        made.flatten().unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_words_become_pc_samplers() {
        // Clamp x/y, linear min/mag/mip, max LOD 15.
        let w = [2 | 2 << 3 | 2 << 6, 15 << (12 + 8), 1 << 20 | 1 << 22 | 2 << 26, 0];
        let d = from_words(w);
        assert_eq!(d.Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        assert_eq!(d.AddressU, D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
        assert_eq!(d.MaxLOD, 15.0);
        // Comparison LESS, point.
        let c = from_words([1 << 12, 0, 0, 0]);
        assert_eq!(c.ComparisonFunc, D3D12_COMPARISON_FUNC_LESS);
        assert_eq!(c.Filter, D3D12_FILTER_COMPARISON_MIN_MAG_MIP_POINT);
    }
}
