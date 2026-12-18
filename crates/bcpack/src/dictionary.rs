//! The per-format dictionaries: 255 fixed blocks per format that a back reference reaches before the first
//! block of a stream (entry `k` stands for block `-1 - k`). They are constants of the format.
//!
//! `dictionaries.bin` layout (little-endian, no padding): the magic `BCPKDICT`, then per format, each table
//! holding all 255 entries before the next table starts:
//!
//! | format | tables |
//! |--------|--------|
//! | BC1    | 6 endpoint bytes; 16 index bytes |
//! | BC3    | 8 endpoint bytes; 32 index bytes |
//! | BC4    | 2 endpoint bytes; 16 index bytes |
//! | BC5    | 4 endpoint bytes; 32 index bytes |
//! | BC6H   | 12 u16 endpoint channels (endpoints 0-3, R G B each); u8 mode (1-14); 16 i16 indices |
//! | BC7    | u16 control; 24 u16 endpoint channels (subsets 0-2, R0 R1 G0 G1 B0 B1 A0 A1 each); 2 u8 index widths; 32 i16 indices (primary set, then secondary) |
//!
//! Plain fields are laid out as [`plain::Fields`]; BC6H and BC7 values as their stages keep them (left-aligned
//! endpoints, signed indices).

use super::{bc6h, bc7, plain};
use std::sync::OnceLock;

const BLOB: &[u8] = include_bytes!("dictionaries.bin");
const MAGIC: &[u8; 8] = b"BCPKDICT";
pub const ENTRIES: usize = 255;

pub struct Dictionaries {
    pub bc1: Vec<plain::Fields>,
    pub bc3: Vec<plain::Fields>,
    pub bc4: Vec<plain::Fields>,
    pub bc5: Vec<plain::Fields>,
    pub bc6h: Vec<bc6h::Block>,
    pub bc7: Vec<bc7::Block>,
}

struct Cursor(&'static [u8]);

impl Cursor {
    fn take(&mut self, n: usize) -> &'static [u8] {
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        head
    }

    /// `ENTRIES` rows of `n` bytes.
    fn rows(&mut self, n: usize) -> std::slice::ChunksExact<'static, u8> {
        self.take(ENTRIES * n).chunks_exact(n)
    }
}

fn u16s(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn plain_table(c: &mut Cursor, endpoints: usize, indices: usize) -> Vec<plain::Fields> {
    let mut v = vec![plain::Fields::default(); ENTRIES];
    for (f, row) in v.iter_mut().zip(c.rows(endpoints)) {
        f.ep[..endpoints].copy_from_slice(row);
    }
    for (f, row) in v.iter_mut().zip(c.rows(indices)) {
        f.ix[..indices].copy_from_slice(row);
    }
    v
}

fn parse() -> Dictionaries {
    assert_eq!(&BLOB[..8], MAGIC, "dictionaries.bin: bad magic");
    let mut c = Cursor(&BLOB[8..]);
    let bc1 = plain_table(&mut c, 6, 16);
    let bc3 = plain_table(&mut c, 8, 32);
    let bc4 = plain_table(&mut c, 2, 16);
    let bc5 = plain_table(&mut c, 4, 32);

    let mut bc6h = vec![bc6h::Block::default(); ENTRIES];
    for (b, row) in bc6h.iter_mut().zip(c.rows(24)) {
        for (slot, v) in b.ep.iter_mut().flatten().zip(u16s(row)) {
            *slot = v;
        }
    }
    for (b, row) in bc6h.iter_mut().zip(c.rows(1)) {
        b.mode = row[0];
    }
    for (b, row) in bc6h.iter_mut().zip(c.rows(32)) {
        for (slot, v) in b.ix.iter_mut().zip(u16s(row)) {
            *slot = v as i16;
        }
    }

    let mut bc7 = vec![bc7::Block::default(); ENTRIES];
    for (b, row) in bc7.iter_mut().zip(c.rows(2)) {
        b.control = u16::from_le_bytes([row[0], row[1]]);
    }
    for (b, row) in bc7.iter_mut().zip(c.rows(48)) {
        for (slot, v) in b.rows.iter_mut().flatten().zip(u16s(row)) {
            *slot = v;
        }
    }
    for (b, row) in bc7.iter_mut().zip(c.rows(2)) {
        b.index_bits = [row[0], row[1]];
    }
    for (b, row) in bc7.iter_mut().zip(c.rows(64)) {
        for (slot, v) in b.ix.iter_mut().flatten().zip(u16s(row)) {
            *slot = v as i16;
        }
    }
    assert!(
        c.0.is_empty(),
        "dictionaries.bin: {} bytes left over",
        c.0.len()
    );
    Dictionaries {
        bc1,
        bc3,
        bc4,
        bc5,
        bc6h,
        bc7,
    }
}

pub fn get() -> &'static Dictionaries {
    static DICTS: OnceLock<Dictionaries> = OnceLock::new();
    DICTS.get_or_init(parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_parses_whole_and_entries_are_plausible() {
        let d = get();
        assert_eq!(d.bc7.len(), ENTRIES);
        // BC7 entries are single-set blocks with 3- or 4-bit indices.
        for b in &d.bc7 {
            assert!(matches!(b.index_bits, [3, 0] | [4, 0]));
        }
        for b in &d.bc6h {
            assert!((1..=14).contains(&b.mode));
        }
        // Plain fields fit their widths.
        assert!(
            d.bc1
                .iter()
                .all(|f| f.ep[0] < 32 && f.ep[1] < 64 && f.ix[..16].iter().all(|&i| i < 4))
        );
        assert!(d.bc4.iter().all(|f| f.ix[..16].iter().all(|&i| i < 8)));
    }
}
