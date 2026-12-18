//! DDS files (with the DX10 header) of one texture level, for looking at what the game streams in.

/// A DDS file holding one 2D level of `format` (a DXGI format), `width` x `height` texels, from rows
/// `pitch` bytes apart.
pub fn file(format: u32, width: u32, height: u32, pitch: u32, rows: u32, data: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(148 + data.len());
    let mut put = |v: u32| f.extend_from_slice(&v.to_le_bytes());
    put(0x2053_4444); // "DDS "
    put(124);
    put(0x1 | 0x2 | 0x4 | 0x1000 | 0x8); // caps, height, width, pixel format, pitch
    put(height);
    put(width);
    put(pitch);
    put(0);
    put(1);
    for _ in 0..11 {
        put(0);
    }
    put(32);
    put(0x4); // FOURCC
    put(0x3031_5844); // "DX10"
    for _ in 0..5 {
        put(0);
    }
    put(0x1000);
    for _ in 0..4 {
        put(0);
    }
    put(format);
    put(3); // 2D
    put(0);
    put(1);
    put(0);
    let n = (pitch as usize * rows as usize).min(data.len());
    f.extend_from_slice(&data[..n]);
    f
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_is_148_bytes() {
        assert_eq!(super::file(28, 4, 4, 16, 4, &[0; 64]).len(), 148 + 64);
    }
}
