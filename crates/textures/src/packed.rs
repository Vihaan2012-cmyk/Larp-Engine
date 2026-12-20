//! The texture pack `larp-textures` makes before play from the game's archives: each texture's PC texels by
//! `key`, so the runtime copies them in rather than reading them out of the console layout during play.
//!
//! A record holds every subresource in order, each one's rows tight (`extent` elements a row, its rows,
//! then its slices), compressed with zstd (`pack`, `unpack`).

use crate::xg::Layout;

/// The pack records' tag.
pub const TAG: [u8; 4] = *b"TEX2";

/// A record as the pack keeps it: zstd at `level`.
pub fn pack(record: &[u8], level: i32) -> Option<Vec<u8>> {
    zstd::bulk::compress(record, level).ok()
}

/// A record back from the pack: `size` bytes, or None when it is not that.
pub fn unpack(stored: &[u8], size: usize) -> Option<Vec<u8>> {
    zstd::bulk::decompress(stored, size).ok().filter(|r| r.len() == size)
}

/// What a texture is: its console bytes and its description. The same for the pack and for the texture the
/// game makes over those bytes.
pub fn key(bytes: &[u8], width: u64, height: u32, depth_or_array: u16, levels: u16, format: u32) -> u64 {
    let mut lanes = [0x9E37_79B9_7F4A_7C15u64, 0xC2B2_AE3D_27D4_EB4F, 0x1656_67B1_9E37_79F9, 0x27D4_EB2F_1656_67C5];
    let mut chunks = bytes.chunks_exact(32);
    for c in &mut chunks {
        for (k, lane) in lanes.iter_mut().enumerate() {
            let w = u64::from_le_bytes(c[8 * k..8 * k + 8].try_into().unwrap_or_default());
            *lane = (*lane ^ w).wrapping_mul(0x9FB2_1C65_1E98_DF25).rotate_left(29);
        }
    }
    let mut h = lanes.iter().fold(bytes.len() as u64, |h, &l| mix(h ^ l));
    for &b in chunks.remainder() {
        h = mix(h ^ u64::from(b));
    }
    for v in [width, u64::from(height), u64::from(depth_or_array), u64::from(levels), u64::from(format)] {
        h = mix(h ^ v);
    }
    h
}

fn mix(mut h: u64) -> u64 {
    h = (h ^ (h >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h = (h ^ (h >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^ (h >> 33)
}

/// Bytes of each subresource in a record: rows of `extent` elements, tight.
pub fn sizes(layout: &Layout) -> Vec<usize> {
    let bytes = layout.element().0 as usize;
    (0..layout.subresources()).map(|s| layout.extent(s).map_or(0, |(w, h, d)| w as usize * bytes * h as usize * d as usize)).collect()
}

/// A record: the texture's subresources read out of `console` (its whole console layout). None when a
/// subresource cannot be read.
pub fn record(layout: &Layout, console: &[u8]) -> Option<Vec<u8>> {
    if (console.len() as u64) < layout.size() {
        return None;
    }
    let bytes = layout.element().0;
    let sizes = sizes(layout);
    let mut out = vec![0u8; sizes.iter().sum()];
    let mut at = 0usize;
    for (sub, &n) in sizes.iter().enumerate() {
        let (w, h, _) = layout.extent(sub as u32)?;
        let row = w * bytes;
        // SAFETY: `console` holds the whole layout; the record has room for this subresource.
        if !unsafe { layout.read(console.as_ptr(), sub as u32, out[at..].as_mut_ptr(), row, row * h) } {
            return None;
        }
        at += n;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_hold_what_reads_give() {
        use crate::xg::ResourceDesc;
        for (format, layout) in [(71u32, 0x105u32), (28, 0x105), (98, 0x105), (28, 0x100)] {
            let desc = ResourceDesc { dimension: 3, alignment: 0, width: 300, height: 200, depth_or_array_size: 2, mip_levels: 5, format, sample_count: 1, sample_quality: 0, layout, misc_flags: 0 };
            let l = Layout::new(&desc).expect("a layout");
            let console: Vec<u8> = (0..l.size()).map(|i| (i.wrapping_mul(2654435761) >> 7) as u8).collect();
            let r = record(&l, &console).expect("a record");
            let mut at = 0;
            for (sub, n) in sizes(&l).into_iter().enumerate() {
                let (w, h, d) = l.extent(sub as u32).unwrap();
                let row = (w * l.element().0) as usize;
                let pitch = row.next_multiple_of(256) + 256;
                let mut read = vec![0u8; pitch * (h * d) as usize];
                assert!(unsafe { l.read(console.as_ptr(), sub as u32, read.as_mut_ptr(), pitch as u32, (pitch * h as usize) as u32) });
                for k in 0..(h * d) as usize {
                    assert_eq!(&read[k * pitch..k * pitch + row], &r[at + k * row..at + (k + 1) * row], "format {format} layout {layout:#x} sub {sub} row {k}");
                }
                at += n;
            }
            assert_eq!(at, r.len());
        }
    }

    #[test]
    fn reads_put_each_element_where_the_layout_says() {
        use crate::xg::ResourceDesc;
        for (format, layout, width, height, array) in [(71u32, 0x105u32, 300u64, 200u32, 2u16), (28, 0x105, 77, 33, 1), (98, 0x109, 520, 260, 1), (28, 0x109, 129, 64, 3), (61, 0x105, 64, 64, 1)] {
            let desc = ResourceDesc { dimension: 3, alignment: 0, width, height, depth_or_array_size: array, mip_levels: 6, format, sample_count: 1, sample_quality: 0, layout, misc_flags: 0 };
            let l = Layout::new(&desc).expect("a layout");
            let console: Vec<u8> = (0..l.size()).map(|i| (i.wrapping_mul(2654435761) >> 9) as u8).collect();
            let e = l.element().0 as usize;
            for sub in 0..l.subresources() {
                let (w, h, _) = l.extent(sub).unwrap();
                let pitch = w as usize * e;
                let mut read = vec![0u8; pitch * h as usize];
                assert!(unsafe { l.read(console.as_ptr(), sub, read.as_mut_ptr(), pitch as u32, (pitch * h as usize) as u32) });
                for y in 0..h {
                    for x in 0..w {
                        let at = l.texel_offset(sub, x, y, 0) as usize;
                        assert_eq!(&read[y as usize * pitch + x as usize * e..][..e], &console[at..at + e], "format {format} layout {layout:#x} sub {sub} at {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn keys_follow_bytes_and_description() {
        let a: Vec<u8> = (0..1000u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut b = a.clone();
        b[777] ^= 1;
        let k = key(&a, 256, 128, 1, 9, 71);
        assert_eq!(k, key(&a, 256, 128, 1, 9, 71));
        assert_ne!(k, key(&b, 256, 128, 1, 9, 71));
        assert_ne!(k, key(&a, 256, 128, 1, 8, 71));
        assert_ne!(k, key(&a[..999], 256, 128, 1, 9, 71));
    }
}
