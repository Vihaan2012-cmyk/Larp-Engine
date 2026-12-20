//! What differs between the platforms the game is built for. One is known: Xbox Series, the only build
//! seen. Nothing here is filled in for another platform; docs/FORMAT.md (Platforms) says what the Xbox
//! executable shows of the others.
//!
//! The Gfx10 mip chain below is from bcpack-rs by Ahmet Dedeler
//! (https://github.com/Ahmet-Dedeler/bcpack-rs, src/ttpf.rs, MIT OR Apache-2.0); the tile patterns of
//! 2- and 4-byte pixels were found from the data (src/texture.rs).

use anyhow::{Context, Result};

/// A platform: where its files differ from another platform's. A second one is one more value here and
/// its entry in `PLATFORMS`: reading its executable, archives and texture stores needs no other edit
/// (tests with a made-up platform: core/src/exe.rs, src/ttpf.rs).
pub struct Platform {
    pub name: &'static str,
    /// The game's executable, looked for beside or above an archive.
    pub exe: &'static str,
    /// The first letter of the resource extensions (`ztd`) in row 0 of the executable's extension
    /// table, and byte +0x19 of an archive's header.
    pub letter: u8,
    /// The executable's `.rdata` read through `read(offset, len)` (the executable's container is the
    /// platform's own: a PE here), as its virtual address and bytes.
    pub rdata: fn(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<(u64, Vec<u8>)>,
    /// The key records and cipher tables of the executable's `.rdata` (`rdata` at virtual address `va`).
    pub keys: fn(va: u64, rdata: &[u8]) -> Result<crate::exe::Found>,
    /// The layout of a texture's tile mode (header +0x40), None for a mode not known.
    pub tiling: fn(mode: u8) -> Option<&'static Tiling>,
    /// What a texture's format code (header +0x3F) stands for.
    pub format: fn(code: u8) -> Format,
    /// The first four bytes of one of the platform's texture stores (`.ttpf`).
    pub store_magic: &'static [u8; 4],
    /// The levels a store texture's descriptor words 0 and 1 say it holds.
    pub store_levels: fn(d0: u32, d1: u32) -> u32,
    /// The platform as its texture stores see it: what differs is the tile modes their descriptors
    /// number (`tiling`). Its own `stores` is itself.
    pub stores: &'static Platform,
}

/// A texture format.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    /// The DXGI number, as DDS files carry it.
    pub dxgi: u32,
    /// Bytes of one element (a 4x4 block, or a pixel), None for a format vicerpf does not decode.
    pub bytes: Option<usize>,
    /// Whether an element is a 4x4 block.
    pub block: bool,
}

/// How the elements of a tile mode are stored.
pub struct Tiling {
    /// The tile's address bits (lowest first, `x` or `y`) for elements of `bytes` (`block`: 4x4 blocks):
    /// the order of the stored elements, read both ways by src/texture.rs. None for a size not known.
    pub pattern: fn(bytes: usize, block: bool) -> Option<&'static str>,
    /// Where each level of a texture lies (`mip_chain`).
    pub mips: fn(pat: &str, elem: u64, bd: u32, w: u32, h: u32, mips: u32) -> Option<(Vec<Place>, u64)>,
}

/// The platforms vicerpf reads.
pub static PLATFORMS: [&Platform; 2] = [&XBOX_SERIES, &PS5];

/// PS5: its `eboot.bin` (a SELF holding the ELF, or the ELF), the resource letter `p` (header byte +0x19 of all 40
/// archives of 01.002.001), its tilings, and stores that start with their index (`ETPF`, src/ttpf.rs `plain`).
pub static PS5: Platform = Platform {
    name: "PS5",
    exe: "eboot.bin",
    letter: b'p',
    rdata: crate::exe::ps5_image,
    keys: crate::exe::scan_ps5,
    tiling: ps5_tiling,
    store_magic: b"ETPF",
    stores: &PS5_STORE,
    ..XBOX_SERIES
};

/// PS5 texture stores: the index of an Xbox store, descriptors and all, so tile mode 0 is 64 KiB tiles and 1 to 3
/// the 4 KiB ones, in the PS5's tilings.
static PS5_STORE: Platform = Platform { name: "PS5 texture store", tiling: ps5_store_tiling, stores: &PS5_STORE, ..PS5 };

fn ps5_store_tiling(mode: u8) -> Option<&'static Tiling> {
    match mode {
        0 => Some(&PS5_64K),
        1..=3 => Some(&GFX10_4K),
        _ => None,
    }
}

pub static XBOX_SERIES: Platform = Platform {
    name: "Xbox Series",
    exe: "game_scarlett_master.exe",
    letter: b'z',
    rdata: crate::exe::pe_rdata,
    keys: crate::exe::scan,
    tiling: xbox_tiling,
    format: xbox_format,
    store_magic: b"RDS5",
    store_levels: xbox_store_levels,
    stores: &XBOX_STORE,
};

/// Xbox Series texture stores: tile mode 0 is 64 KiB tiles, 1 to 3 the 4 KiB tiles of the dictionaries
/// (descriptor bits 24 to 27), as bcpack-rs reads them.
static XBOX_STORE: Platform = Platform { name: "Xbox Series texture store", tiling: xbox_store_tiling, stores: &XBOX_STORE, ..XBOX_SERIES };

fn xbox_store_tiling(mode: u8) -> Option<&'static Tiling> {
    match mode {
        0 => Some(&GFX10_64K),
        1..=3 => xbox_tiling(5),
        _ => None,
    }
}

/// The levels the store holds: bits 28 to 31 of d0 plus bits 0 to 2 of d1, as the game counts them
/// (0x1451FB838 to 0x1451FB84B); bcpack-rs takes d0's bits + 1, which differs for 254,029 of 352,586
/// (level 0 moves for 48,824 of them, 1 in 7).
fn xbox_store_levels(d0: u32, d1: u32) -> u32 {
    (d0 >> 28) + (d1 & 7)
}

/// The platform whose letter is `letter`, else an error naming it and the ones known.
pub fn by_letter(letter: u8) -> Result<&'static Platform> {
    by_letter_in(&PLATFORMS, letter)
}

/// `by_letter` among `platforms`.
pub fn by_letter_in(platforms: &[&'static Platform], letter: u8) -> Result<&'static Platform> {
    platforms.iter().copied().find(|p| p.letter == letter).with_context(|| {
        let known: Vec<String> = platforms.iter().map(|p| format!("'{}' {}", p.letter as char, p.name)).collect();
        format!("platform letter '{}' (0x{letter:02X}) is not one vicerpf knows ({})", letter.escape_ascii(), known.join(", "))
    })
}

impl Platform {
    /// The extension of a resource type on this platform, from its letters after the first:
    /// `ext("td")` is ".ztd" on Xbox Series.
    pub fn ext(&self, rest: &str) -> String {
        format!(".{}{rest}", self.letter as char)
    }
}

/// Gfx10 4 KiB tiles: tile mode 5, the mode of every Xbox dictionary texture seen.
static GFX10_4K: Tiling = Tiling { pattern, mips: mip_chain };

/// Gfx10 64 KiB tiles: tile mode 0 of the texture stores (`.ttpf`, src/ttpf.rs), whose other modes take
/// the 4 KiB tiles. The block patterns are bcpack-rs's (`block_pattern`); 1-byte pixels from the data.
pub static GFX10_64K: Tiling = Tiling { pattern: pattern_64k, mips: mip_chain };

fn pattern_64k(bytes: usize, block: bool) -> Option<&'static str> {
    Some(match (bytes, block) {
        (16, true) => "xyxyyxyxyxyx",
        // 8-byte pixels take the 8-byte blocks' pattern, as in 4 KiB tiles
        (8, _) => "xyxxyyxyxyxyx",
        // found from the data as the 4 KiB ones were (src/texture.rs): DXGI 65 and 61 textures of the stores;
        // 2 and 4 bytes the smoothest level 0 for 38 and 39 of 40 store textures (`pixel_patterns_of_64k_tiles`)
        (4, false) => "xxyyxyyxyxyxyx",
        (2, false) => "xxxyyyxyxyxyxyx",
        (1, false) => "xxxyyyxyyxyxyxyx",
        _ => return None,
    })
}

/// PS5 tile mode 5 is the Xbox's 4 KiB tiling, bit for bit (the standard swizzle of KytyPS5's
/// src/graphics/guest_gpu/tile.cpp, MIT, as ViceViewerVI ports it); mode 9 is its 64 KiB one (`PS5_64K`).
fn ps5_tiling(mode: u8) -> Option<&'static Tiling> {
    match mode {
        5 => Some(&GFX10_4K),
        9 => Some(&PS5_64K),
        _ => None,
    }
}

/// PS5 64 KiB tiles: the 4 KiB pattern, then address bits 12 to 15 from y, x, y and x (KytyPS5's tile.cpp, MIT;
/// ViceViewerVI's `Offset64K`). The Xbox's 64 KiB tiles (`GFX10_64K`) order the low bits otherwise.
pub static PS5_64K: Tiling = Tiling { pattern: ps5_pattern_64k, mips: mip_chain };

fn ps5_pattern_64k(bytes: usize, block: bool) -> Option<&'static str> {
    Some(match (bytes, block) {
        (16, true) => "yyxxyxyxyxyx",
        (8, _) => "xyyxxyxyxyxyx",
        (4, false) => "xxyyyxyxyxyxyx",
        (2, false) => "xxxyyyxyxyxyxyx",
        (1, false) => "xxxxyyyyyxyxyxyx",
        _ => return None,
    })
}

fn xbox_tiling(mode: u8) -> Option<&'static Tiling> {
    (mode == 5).then_some(&GFX10_4K)
}

/// The header's code is the DXGI number.
fn xbox_format(code: u8) -> Format {
    let dxgi = code as u32;
    Format { dxgi, bytes: element_bytes(dxgi), block: bc(dxgi) }
}

/// Bytes of one element (a 4x4 block, or a pixel) of the formats handled.
fn element_bytes(dxgi: u32) -> Option<usize> {
    Some(match dxgi {
        70..=72 | 79..=81 => 8,                    // BC1, BC4
        73..=78 | 82..=84 | 94..=99 => 16,         // BC2, BC3, BC5, BC6H, BC7
        10 | 11 => 8,                               // R16G16B16A16_FLOAT, _UNORM
        27..=32 | 87..=93 | 24 | 34 | 41 => 4,      // R8G8B8A8, B8G8R8A8/X8, R10G10B10A2, R16G16_FLOAT, R32_FLOAT
        53..=57 | 49 => 2,                          // R16, R8G8
        61 | 65 => 1,                               // R8, A8
        _ => return None,
    })
}

fn bc(dxgi: u32) -> bool {
    matches!(dxgi, 70..=84 | 94..=99)
}

/// The 4 KiB tile's address bits (lowest first) for elements of `bytes`: the BCn ones from bcpack-rs,
/// the pixel ones found from the data (src/texture.rs). 8-byte pixels take the 8-byte blocks' pattern:
/// of every way it is the smoothest for a 256 x 16 DXGI 10 texture of textures.rpf.
fn pattern(bytes: usize, block: bool) -> Option<&'static str> {
    Some(match (bytes, block) {
        (16, true) => "yyxxyxyx",
        (8, _) => "xyyxxyxyx",
        (4, false) => "xxyyyxyxyx",
        (2, false) => "xxxyyyxyxyx",
        (1, false) => "xxxxyyyyyxyx",
        _ => return None,
    })
}

fn tile_dims(pat: &str) -> (u32, u32) {
    let xs = pat.bytes().filter(|&c| c == b'x').count() as u32;
    (1 << xs, 1 << (pat.len() as u32 - xs))
}

/// Placement of one level in the texture's bytes, in elements.
pub struct Place {
    pub w: u32,
    pub h: u32,
    pub off: u64,
    pub len: u64,
    pub pw: u32,
    pub ph: u32,
    pub ox: u32,
    pub oy: u32,
}

/// The Gfx10 mip chain (bcpack-rs `mip_chain`, levels in elements of `bd` pixels square): 4 KiB tiles
/// hold up to 8 levels in their tail, 64 KiB ones up to 12. A tail level's place is counted in micro
/// blocks of 256 bytes shaped as the pattern's bits below 256 bytes say (16 x 16 elements of 1 byte,
/// 16 x 8 of 2, 8 x 8 of 4, 8 x 4 of 8, 4 x 4 of 16). bcpack-rs takes `64 / elem` x 4, which is the same
/// for its blocks of 8 and 16 bytes; for 1- and 4-byte pixels only the pattern's shape gives tail levels
/// that are level 0 made smaller (measured on 4 textures of 1 and 4 bytes, src/texture.rs).
fn mip_chain(pat: &str, elem: u64, bd: u32, w: u32, h: u32, mips: u32) -> Option<(Vec<Place>, u64)> {
    if w == 0 || h == 0 || mips == 0 || mips > 32 {
        return None;
    }
    let (bw, bh) = tile_dims(pat);
    let tile_bytes = bw as u64 * bh as u64 * elem;
    let max_in_tail = if tile_bytes == 1 << 16 { 12 } else { 8 };
    let px = |i: u32| ((w >> i).max(1), (h >> i).max(1));
    let el = |i: u32| (px(i).0.div_ceil(bd), px(i).1.div_ceil(bd));
    let mut tail = mips;
    if mips > 1 {
        for i in 0..mips {
            if el(i).0 <= bw / 2 && el(i).1 <= bh && mips - i <= max_in_tail {
                tail = i;
                break;
            }
        }
    }
    let (mw, mh) = tile_dims(&pat[..8 - elem.trailing_zeros() as usize]); // a 256-byte micro block
    let mut levels: Vec<Option<Place>> = (0..mips).map(|_| None).collect();
    let mut pos = 0;
    if tail < mips {
        pos = tile_bytes;
        for i in tail..mips {
            let slot = max_in_tail - 1 - (i - tail);
            let at: u32 = if slot > 6 { 16 << slot } else { slot << 8 };
            let morton = at >> 8;
            let (mut mx, mut my) = (0u32, 0u32);
            for bit in 0..8 {
                my |= ((morton >> (2 * bit)) & 1) << bit;
                mx |= ((morton >> (2 * bit + 1)) & 1) << bit;
            }
            let (ox, oy) = (mx * mw, my * mh);
            if ox + el(i).0 > bw || oy + el(i).1 > bh {
                return None;
            }
            levels[i as usize] = Some(Place { w: el(i).0, h: el(i).1, off: 0, len: tile_bytes, pw: bw, ph: bh, ox, oy });
        }
    }
    for i in (0..tail).rev() {
        let (ew, eh) = el(i);
        let (nx, ny) = (ew.div_ceil(bw), eh.div_ceil(bh));
        let len = (nx as u64).checked_mul(ny as u64)?.checked_mul(tile_bytes)?;
        levels[i as usize] = Some(Place { w: ew, h: eh, off: pos, len, pw: nx * bw, ph: ny * bh, ox: 0, oy: 0 });
        pos = pos.checked_add(len)?;
    }
    Some((levels.into_iter().map(Option::unwrap).collect(), pos))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A letter is found or named in the error; the Xbox values are the ones the code had before it
    /// was put behind the platform.
    #[test]
    fn platforms_are_found_by_letter() {
        assert!(std::ptr::eq(by_letter(b'z').unwrap(), &XBOX_SERIES));
        let e = format!("{:#}", by_letter(b'y').err().unwrap());
        assert!(e.contains("'y' (0x79)") && e.contains("'z' Xbox Series"), "{e}");
        let e = format!("{:#}", by_letter(0xFF).err().unwrap());
        assert!(e.contains(r"'\xff' (0xFF)"), "{e}");
        assert_eq!(XBOX_SERIES.ext("td"), ".ztd");
        let t = (XBOX_SERIES.tiling)(5).unwrap();
        assert!((XBOX_SERIES.tiling)(4).is_none() && (t.pattern)(8, true) == Some("xyyxxyxyx") && (t.pattern)(16, false).is_none());
        assert_eq!((XBOX_SERIES.format)(71), Format { dxgi: 71, bytes: Some(8), block: true });
        assert_eq!((XBOX_SERIES.format)(28), Format { dxgi: 28, bytes: Some(4), block: false });
        assert_eq!((XBOX_SERIES.format)(61), Format { dxgi: 61, bytes: Some(1), block: false });
        assert_eq!((XBOX_SERIES.format)(11), Format { dxgi: 11, bytes: Some(8), block: false });
        assert_eq!((XBOX_SERIES.format)(13), Format { dxgi: 13, bytes: None, block: false });
    }

    /// An archive opens as its header's platform; another letter is refused with what was found.
    #[test]
    fn an_archive_of_another_platform_is_refused() {
        use crate::{exe::Exe, rpf::Archive};
        let path = std::env::temp_dir().join(format!("vicerpf-platform-{}.rpf", std::process::id()));
        crate::write::empty_archive(&path, &[(crate::rpf::COL_NAME, 8)]);
        let a = Archive::open(&Exe::empty(), &path).unwrap();
        assert!(std::ptr::eq(a.platform, &XBOX_SERIES));
        let mut b = std::fs::read(&path).unwrap();
        b[0x19] = b'y';
        let other = path.with_extension("y.rpf");
        std::fs::write(&other, b).unwrap();
        let e = format!("{:#}", Archive::open(&Exe::empty(), &other).err().unwrap());
        assert!(e.contains("header byte +0x19") && e.contains("'y' (0x79)"), "{e}");
        let mut b = std::fs::read(&path).unwrap();
        b[0x18] = 1;
        let b18 = path.with_extension("b18.rpf");
        std::fs::write(&b18, b).unwrap();
        let e = format!("{:#}", Archive::open(&Exe::empty(), &b18).err().unwrap());
        assert!(e.contains("header +0x18 is 0x7A01, not 0x7A00"), "{e}");
        let _ = (std::fs::remove_file(path), std::fs::remove_file(other), std::fs::remove_file(b18));
    }

    /// Every archive of the package (VICERPF_GAME_DIR; headers and tables of contents only), nested
    /// ones included, names Xbox Series in its header.
    #[test]
    #[ignore]
    fn every_archive_of_the_package_is_xbox_series() {
        use crate::{exe::Exe, rpf::Archive};
        let Ok(dir) = std::env::var("VICERPF_GAME_DIR") else { return };
        let dir = std::path::Path::new(&dir);
        let exe = Exe::load(&dir.join(XBOX_SERIES.exe)).unwrap();
        assert!(std::ptr::eq(exe.platform, &XBOX_SERIES));
        fn walk(exe: &Exe, a: &Archive, n: &mut usize) {
            assert!(std::ptr::eq(a.platform, &XBOX_SERIES) && a.header.raw[0x18] == 0, "{}", a.label);
            *n += 1;
            for e in &a.entries {
                if a.is_archive(e) {
                    walk(exe, &a.nested(exe, e, &format!("{:016x}", e.name)).unwrap(), n);
                }
            }
        }
        let (mut n, mut dirs) = (0, vec![dir.to_path_buf()]);
        while let Some(d) = dirs.pop() {
            for p in std::fs::read_dir(d).unwrap().map(|x| x.unwrap().path()) {
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rpf") {
                    walk(&exe, &Archive::open(&exe, &p).unwrap(), &mut n);
                }
            }
        }
        println!("{n} archives: header +0x18 is 00 7A ('z') in each");
        assert!(n > 0);
    }
}
