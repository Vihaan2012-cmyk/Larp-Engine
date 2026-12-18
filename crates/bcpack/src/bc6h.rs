//! BC6H block stage.
//!
//! Lane 15's first symbol is the mode (1-14 in the order of the public mode table, minus one), its second the
//! partition of the two-region modes 1-10. Endpoint fields are kept as written in the block (endpoint 0 at the
//! mode's base precision, endpoints 1-3 at its per-channel delta precision, whether or not the mode transforms
//! them), left-aligned in 16 bits with the top bit flipped. Indices are signed, centred on the middle of their
//! range.
//!
//! Record lanes (two symbols each): 0-1 references; 2-4 endpoint 0 R G B and 5-7 endpoint 1 R G B, each value
//! woven from its lane's two symbols; 8-10 R G B of endpoints 2 (first symbol) and 3 (second); 11-14 indices.

use super::bptc::ANCHOR2;
use super::common::{BlockBits, History, add_index, references, unweave_signed, unzig16, weave};
use super::dictionary::Dictionaries;
use super::{BcPackCodec, BcPackError};
use std::sync::OnceLock;

/// One block as the stage keeps it (and as dictionary entries are stored).
#[derive(Clone, Copy, Default)]
pub struct Block {
    /// Endpoints 0-3, R G B each.
    pub ep: [[u16; 3]; 4],
    pub mode: u8,
    pub ix: [i16; 16],
}

/// Endpoint 0's bits, then the R, G, B bits of the other endpoints, per mode 1-14.
const FIELD_BITS: [[u8; 4]; 15] = [
    [0; 4],
    [10, 5, 5, 5],
    [7, 6, 6, 6],
    [11, 5, 4, 4],
    [11, 4, 5, 4],
    [11, 4, 4, 5],
    [9, 5, 5, 5],
    [8, 6, 5, 5],
    [8, 5, 6, 5],
    [8, 5, 5, 6],
    [6, 6, 6, 6],
    [10, 10, 10, 10],
    [11, 9, 9, 9],
    [12, 8, 8, 8],
    [16, 4, 4, 4],
];

/// Mode field value and width per mode 1-14 (public).
const MODE_CODE: [(u64, u32); 15] = [
    (0, 0),
    (0b00, 2),
    (0b01, 2),
    (0b00010, 5),
    (0b00110, 5),
    (0b01010, 5),
    (0b01110, 5),
    (0b10010, 5),
    (0b10110, 5),
    (0b11010, 5),
    (0b11110, 5),
    (0b00011, 5),
    (0b00111, 5),
    (0b01011, 5),
    (0b01111, 5),
];

/// The header after the mode field, per mode 1-14, in the public specification's notation: channel `r g b`,
/// endpoint `w x y z` (0-3) and bit range, or `d` for the partition. The public tables list the high base bits of
/// modes 13 and 14 in reverse; the console writes them in ascending order, as given here.
const HEADER: [&str; 15] = [
    "",
    "gy[4] by[4] bz[4] rw[9:0] gw[9:0] bw[9:0] rx[4:0] gz[4] gy[3:0] gx[4:0] bz[0] gz[3:0] bx[4:0] bz[1] by[3:0] ry[4:0] bz[2] rz[4:0] bz[3] d[4:0]",
    "gy[5] gz[4] gz[5] rw[6:0] bz[0] bz[1] by[4] gw[6:0] by[5] bz[2] gy[4] bw[6:0] bz[3] bz[5] bz[4] rx[5:0] gy[3:0] gx[5:0] gz[3:0] bx[5:0] by[3:0] ry[5:0] rz[5:0] d[4:0]",
    "rw[9:0] gw[9:0] bw[9:0] rx[4:0] rw[10] gy[3:0] gx[3:0] gw[10] bz[0] gz[3:0] bx[3:0] bw[10] bz[1] by[3:0] ry[4:0] bz[2] rz[4:0] bz[3] d[4:0]",
    "rw[9:0] gw[9:0] bw[9:0] rx[3:0] rw[10] gz[4] gy[3:0] gx[4:0] gw[10] gz[3:0] bx[3:0] bw[10] bz[1] by[3:0] ry[3:0] bz[0] bz[2] rz[3:0] gy[4] bz[3] d[4:0]",
    "rw[9:0] gw[9:0] bw[9:0] rx[3:0] rw[10] by[4] gy[3:0] gx[3:0] gw[10] bz[0] gz[3:0] bx[4:0] bw[10] by[3:0] ry[3:0] bz[1] bz[2] rz[3:0] bz[4] bz[3] d[4:0]",
    "rw[8:0] by[4] gw[8:0] gy[4] bw[8:0] bz[4] rx[4:0] gz[4] gy[3:0] gx[4:0] bz[0] gz[3:0] bx[4:0] bz[1] by[3:0] ry[4:0] bz[2] rz[4:0] bz[3] d[4:0]",
    "rw[7:0] gz[4] by[4] gw[7:0] bz[2] gy[4] bw[7:0] bz[3] bz[4] rx[5:0] gy[3:0] gx[4:0] bz[0] gz[3:0] bx[4:0] bz[1] by[3:0] ry[5:0] rz[5:0] d[4:0]",
    "rw[7:0] bz[0] by[4] gw[7:0] gy[5] gy[4] bw[7:0] gz[5] bz[4] rx[4:0] gz[4] gy[3:0] gx[5:0] gz[3:0] bx[4:0] bz[1] by[3:0] ry[4:0] bz[2] rz[4:0] bz[3] d[4:0]",
    "rw[7:0] bz[1] by[4] gw[7:0] by[5] gy[4] bw[7:0] bz[5] bz[4] rx[4:0] gz[4] gy[3:0] gx[4:0] bz[0] gz[3:0] bx[5:0] by[3:0] ry[4:0] bz[2] rz[4:0] bz[3] d[4:0]",
    "rw[5:0] gz[4] bz[0] bz[1] by[4] gw[5:0] gy[5] by[5] bz[2] gy[4] bw[5:0] gz[5] bz[3] bz[5] bz[4] rx[5:0] gy[3:0] gx[5:0] gz[3:0] bx[5:0] by[3:0] ry[5:0] rz[5:0] d[4:0]",
    "rw[9:0] gw[9:0] bw[9:0] rx[9:0] gx[9:0] bx[9:0]",
    "rw[9:0] gw[9:0] bw[9:0] rx[8:0] rw[10] gx[8:0] gw[10] bx[8:0] bw[10]",
    "rw[9:0] gw[9:0] bw[9:0] rx[7:0] rw[11:10] gx[7:0] gw[11:10] bx[7:0] bw[11:10]",
    "rw[9:0] gw[9:0] bw[9:0] rx[3:0] rw[15:10] gx[3:0] gw[15:10] bx[3:0] bw[15:10]",
];

/// One header field: `bits` bits of a value from bit `low` up. `channel` 3 is the partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Piece {
    channel: u8,
    endpoint: u8,
    low: u8,
    bits: u8,
}

fn parse_header(spec: &str) -> Vec<Piece> {
    spec.split_whitespace()
        .map(|token| {
            let (name, range) = token.split_once('[').expect("field[bits]");
            let range = range.strip_suffix(']').expect("closing bracket");
            let (high, low) = match range.split_once(':') {
                Some((h, l)) => (h.parse::<u8>().unwrap(), l.parse::<u8>().unwrap()),
                None => {
                    let b = range.parse::<u8>().unwrap();
                    (b, b)
                }
            };
            let mut chars = name.chars();
            let (channel, endpoint) = match (chars.next(), chars.next()) {
                (Some('d'), None) => (3, 0),
                (Some(c), Some(e)) => (
                    "rgb".find(c).expect("channel") as u8,
                    "wxyz".find(e).expect("endpoint") as u8,
                ),
                _ => panic!("bad BC6H header token {token}"),
            };
            Piece {
                channel,
                endpoint,
                low,
                bits: high - low + 1,
            }
        })
        .collect()
}

fn headers() -> &'static [Vec<Piece>; 15] {
    static PARSED: OnceLock<[Vec<Piece>; 15]> = OnceLock::new();
    PARSED.get_or_init(|| HEADER.map(parse_header))
}

fn index_bits(mode: u8) -> u8 {
    match mode {
        1..=10 => 3,
        11..=14 => 4,
        _ => 0,
    }
}

/// The predictor before the first block when a reference is 0: zero endpoints, zero indices of mode 11.
const BLANK: Block = Block {
    ep: [[0; 3]; 4],
    mode: 11,
    ix: [0; 16],
};

fn rebuild(rec: &[u8], index: usize, history: &History<'_, Block>) -> Result<Block, BcPackError> {
    let sym = |lane: usize, e: usize| rec[2 * lane + e];
    let mode = sym(15, 0).wrapping_add(1);
    if !(1..=14).contains(&mode) {
        return Err(BcPackError::BadBlock {
            codec: BcPackCodec::Bc6h,
            block: index,
            what: "mode out of range",
        });
    }
    let two_regions = mode <= 10;
    // Left shift of endpoint 0's fields, then of the others' R, G, B.
    let shift = FIELD_BITS[usize::from(mode)].map(|b| 16 - u32::from(b));
    let (ep_back, ix_back) = references(rec, true);

    let base = history.get(index, ep_back);
    let mut block = Block {
        mode,
        ..Block::default()
    };
    let endpoints = if two_regions { 4 } else { 2 };
    for endpoint in 0..endpoints {
        for ch in 0..3 {
            let code = match endpoint {
                0 => weave(sym(2 + ch, 0), sym(2 + ch, 1)),
                1 => weave(sym(5 + ch, 0), sym(5 + ch, 1)),
                _ => u16::from(sym(8 + ch, endpoint - 2)),
            };
            let s = if endpoint == 0 {
                shift[0]
            } else {
                shift[1 + ch]
            };
            let sum = base.ep[endpoint][ch].wrapping_add(unzig16(code) << s);
            block.ep[endpoint][ch] = sum & (0xFFFF << s);
        }
    }
    if !two_regions {
        // One-region modes keep endpoint 0 re-aligned as endpoint 2 and a copy of endpoint 1 as endpoint 3, for
        // later blocks that reference this one.
        for ch in 0..3 {
            block.ep[2][ch] = (block.ep[0][ch] >> shift[0]) << shift[1];
        }
        block.ep[3] = block.ep[1];
    }

    let reference = history.get(index, ix_back);
    let bits = index_bits(mode);
    for lane in 11..15 {
        for e in 0..2 {
            let (even, odd) = unweave_signed(sym(lane, e));
            // Lanes 11-13 list the odd bits' pixel first.
            let pair = if lane < 14 { [odd, even] } else { [even, odd] };
            for (h, residual) in pair.into_iter().enumerate() {
                let p = 4 * (lane - 11) + 2 * e + h;
                block.ix[p] =
                    add_index(residual, bits, reference.ix[p], index_bits(reference.mode));
            }
        }
    }
    Ok(block)
}

fn write(block: &Block, partition: u8, out: &mut [u8]) {
    let mode = usize::from(block.mode);
    let shift = FIELD_BITS[mode].map(|b| 16 - u32::from(b));
    let field = |endpoint: usize, ch: usize| {
        let s = if endpoint == 0 {
            shift[0]
        } else {
            shift[1 + ch]
        };
        u64::from((block.ep[endpoint][ch] ^ 0x8000) >> s)
    };
    let mut w = BlockBits::default();
    let (code, code_bits) = MODE_CODE[mode];
    w.push(code, code_bits);
    for piece in &headers()[mode] {
        let v = if piece.channel == 3 {
            u64::from(partition)
        } else {
            field(usize::from(piece.endpoint), usize::from(piece.channel))
        };
        w.push(v >> piece.low, u32::from(piece.bits));
    }
    let bits = index_bits(block.mode);
    let anchor = if mode <= 10 {
        usize::from(ANCHOR2[usize::from(partition)])
    } else {
        0
    };
    for (p, &v) in block.ix.iter().enumerate() {
        let n = if p == 0 || p == anchor {
            bits - 1
        } else {
            bits
        };
        // Back from centred to unsigned.
        let u = (v as u16).wrapping_add(1 << (bits - 1));
        w.push(u64::from(u), u32::from(n));
    }
    out.copy_from_slice(&w.bytes());
}

pub const LANES: [u8; 16] = [3, 3, 7, 7, 7, 4, 4, 4, 5, 5, 5, 7, 7, 7, 7, 4];

pub fn decode(dicts: &Dictionaries, stream: &[u8], out: &mut [u8]) -> Result<(), BcPackError> {
    let blocks = out.len() / 16;
    let stride = 32;
    let mut records = vec![0u8; blocks * stride];
    super::lanes::decode(stream, &LANES, 2, blocks, &mut records).map_err(|source| {
        BcPackError::Lanes {
            codec: BcPackCodec::Bc6h,
            source,
        }
    })?;
    let mut history = History::new(&dicts.bc6h, BLANK);
    for (i, (rec, out)) in records
        .chunks_exact(stride)
        .zip(out.chunks_exact_mut(16))
        .enumerate()
    {
        let block = rebuild(rec, i, &history)?;
        history.set(i, block);
        write(&block, rec[31] & 31, out);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_fill_the_block_exactly() {
        for mode in 1..=14u8 {
            let header: u32 = headers()[usize::from(mode)]
                .iter()
                .map(|p| u32::from(p.bits))
                .sum();
            let index = 16 * u32::from(index_bits(mode)) - if mode <= 10 { 2 } else { 1 };
            assert_eq!(
                MODE_CODE[usize::from(mode)].1 + header + index,
                128,
                "mode {mode}"
            );
        }
    }

    #[test]
    fn header_fields_cover_each_precision() {
        for mode in 1..=14usize {
            let mut seen = [[0u32; 3]; 4];
            for p in &headers()[mode] {
                if p.channel < 3 {
                    for b in p.low..p.low + p.bits {
                        let slot = &mut seen[usize::from(p.endpoint)][usize::from(p.channel)];
                        assert_eq!(*slot & 1 << b, 0, "mode {mode} bit set twice");
                        *slot |= 1 << b;
                    }
                }
            }
            let [w, r, g, b] = FIELD_BITS[mode];
            let full = |n: u8| (1u32 << n) - 1;
            assert_eq!(seen[0], [full(w); 3], "mode {mode} endpoint 0");
            let others = if mode <= 10 { 1..4 } else { 1..2 };
            for e in others {
                assert_eq!(
                    seen[e],
                    [full(r), full(g), full(b)],
                    "mode {mode} endpoint {e}"
                );
            }
        }
    }
}
