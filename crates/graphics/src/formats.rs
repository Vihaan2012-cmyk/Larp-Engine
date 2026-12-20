//! Console formats as PC formats. The console's own (116 and 117: 7e3 floats with 2-bit alpha, 118: 16-bit
//! depth with stencil, 119 and 120 its depth and stencil views) and those the PC cannot draw to become formats
//! that keep their precision; the pipeline build makes the same choice for render targets
//! (`pipelines::desc::pc_format`), so a texture the game draws to always matches its pipelines. A depth
//! texture with stencil that shaders also write is made 32-bit float depth (the PC has no such 24-bit one).

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const D16_UNORM_S8_UINT: i32 = 118;
const R16_UNORM_X8_TYPELESS: i32 = 119;
const X16_TYPELESS_G8_UINT: i32 = 120;

pub fn texture(format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> DXGI_FORMAT {
    let drawn = flags.0 & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0) != 0;
    let written = flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0;
    if written && (format == DXGI_FORMAT_D24_UNORM_S8_UINT || format == DXGI_FORMAT_R24G8_TYPELESS || format.0 == D16_UNORM_S8_UINT) {
        return DXGI_FORMAT_D32_FLOAT_S8X24_UINT;
    }
    match format.0 {
        116..=118 => pipelines::desc::pc_format(format),
        _ if drawn => pipelines::desc::pc_format(format),
        _ => format,
    }
}

/// Whether `made` holds 32-bit float depth with stencil (else 24-bit).
fn wide_stencil(made: DXGI_FORMAT) -> bool {
    matches!(made, DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS)
}

/// Whether a view in `format` reads stencil (the second plane on the PC).
pub fn stencil(format: DXGI_FORMAT) -> bool {
    matches!(format, DXGI_FORMAT_X24_TYPELESS_G8_UINT | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT)
}

/// Whether `made` is a depth format (typeless or not), which the PC never lets shaders write.
pub fn depth(made: DXGI_FORMAT) -> bool {
    typeless_depth(made).is_some() || depth_target(made) != made
}

/// A view's format for a texture made in `made` (the console's view format `asked`).
pub fn view(asked: DXGI_FORMAT, made: DXGI_FORMAT) -> DXGI_FORMAT {
    let stencil_made = matches!(made, DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS) || wide_stencil(made);
    if stencil_made {
        match asked {
            DXGI_FORMAT(R16_UNORM_X8_TYPELESS) | DXGI_FORMAT_R24_UNORM_X8_TYPELESS | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS | DXGI_FORMAT_R32_FLOAT => {
                return if wide_stencil(made) { DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS } else { DXGI_FORMAT_R24_UNORM_X8_TYPELESS };
            }
            DXGI_FORMAT(X16_TYPELESS_G8_UINT) | DXGI_FORMAT_X24_TYPELESS_G8_UINT | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT => {
                return if wide_stencil(made) { DXGI_FORMAT_X32_TYPELESS_G8X24_UINT } else { DXGI_FORMAT_X24_TYPELESS_G8_UINT };
            }
            DXGI_FORMAT(D16_UNORM_S8_UINT) | DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
                return if wide_stencil(made) { DXGI_FORMAT_D32_FLOAT_S8X24_UINT } else { DXGI_FORMAT_D24_UNORM_S8_UINT };
            }
            _ => {}
        }
    }
    let mapped = pipelines::desc::pc_format(asked);
    if made != asked && mapped == made {
        return made;
    }
    match asked.0 {
        116..=118 => mapped,
        _ => asked,
    }
}

/// Depth formats' typeless forms (a depth texture that is also sampled must be made typeless).
pub fn typeless_depth(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_D32_FLOAT => DXGI_FORMAT_R32_TYPELESS,
        DXGI_FORMAT_D16_UNORM => DXGI_FORMAT_R16_TYPELESS,
        DXGI_FORMAT_D24_UNORM_S8_UINT => DXGI_FORMAT_R24G8_TYPELESS,
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT => DXGI_FORMAT_R32G8X24_TYPELESS,
        _ => return None,
    })
}

/// A depth texture's format as a shader reads it.
pub fn depth_read(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_TYPELESS => DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        f => f,
    }
}

/// A depth texture's format as a depth target.
pub fn depth_target(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_D32_FLOAT,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_D16_UNORM,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => DXGI_FORMAT_D24_UNORM_S8_UINT,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
        f => f,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawn_textures_take_the_pipelines_formats() {
        let rt = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        assert_eq!(texture(DXGI_FORMAT(116), D3D12_RESOURCE_FLAG_NONE), DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, D3D12_RESOURCE_FLAG_NONE), DXGI_FORMAT_R9G9B9E5_SHAREDEXP);
        assert_eq!(texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, rt), DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(view(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, DXGI_FORMAT_R16G16B16A16_FLOAT), DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(view(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_TYPELESS), DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
    }

    #[test]
    fn console_depth_with_stencil_has_pc_views() {
        let made = texture(DXGI_FORMAT(118), D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        assert_eq!(made, DXGI_FORMAT_D24_UNORM_S8_UINT);
        let typeless = typeless_depth(made).unwrap();
        assert_eq!(view(DXGI_FORMAT(119), typeless), DXGI_FORMAT_R24_UNORM_X8_TYPELESS);
        assert_eq!(view(DXGI_FORMAT(120), typeless), DXGI_FORMAT_X24_TYPELESS_G8_UINT);
        let written = D3D12_RESOURCE_FLAGS(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0);
        let wide = typeless_depth(texture(DXGI_FORMAT_D24_UNORM_S8_UINT, written)).unwrap();
        assert_eq!(wide, DXGI_FORMAT_R32G8X24_TYPELESS);
        assert_eq!(view(DXGI_FORMAT_X24_TYPELESS_G8_UINT, wide), DXGI_FORMAT_X32_TYPELESS_G8X24_UINT);
        assert_eq!(view(DXGI_FORMAT_R24_UNORM_X8_TYPELESS, wide), DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS);
        assert!(stencil(view(DXGI_FORMAT(120), wide)));
    }
}

/// Whether a format is block-compressed (BC1 to BC7).
pub fn compressed(format: DXGI_FORMAT) -> bool {
    matches!(format.0, 70..=84 | 94..=99)
}
