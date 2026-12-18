//! Block stage of BC1, BC3, BC4 and BC5: endpoints and indices are small unsigned fields, each the sum of the
//! referenced block's field and a residual, modulo the field's width.
//!
//! Indices are kept as positions along the endpoint line (0 at the first endpoint, the largest value at the
//! second) and turned into BCn codes only when the block is written. BC4-style endpoints are kept with their top
//! bit flipped.

use super::codes::{BC1_QUAD, BC3_ALPHA_PAIR, BC3_COLOUR_QUAD, BC4_PAIR, BC5_PAIR};
use super::common::{History, references};
use super::dictionary::Dictionaries;
use super::lanes::LaneError;
use super::{BcPackCodec, BcPackError};

/// One block's fields (or a dictionary entry): endpoint fields, then pixel indices.
#[derive(Clone, Copy, Default)]
pub struct Fields {
    pub ep: [u8; 8],
    pub ix: [u8; 32],
}

/// Field widths of a format.
struct Layout {
    ep: [u8; 8],
    ix: [u8; 32],
    /// Two lane symbols per block.
    paired: bool,
}

const fn layout(ep: [u8; 8], three_bit: usize, two_bit: usize, paired: bool) -> Layout {
    let mut ix = [0u8; 32];
    let mut p = 0;
    while p < three_bit + two_bit {
        ix[p] = if p < three_bit { 3 } else { 2 };
        p += 1;
    }
    Layout { ep, ix, paired }
}

/// BC1: colour 0 R G B, colour 1 R G B; 16 two-bit indices.
const BC1: Layout = layout([5, 6, 5, 5, 6, 5, 0, 0], 0, 16, false);
/// BC3: the BC1 colour fields then alpha 0 and 1; 16 three-bit alpha indices, then 16 two-bit colour indices.
const BC3: Layout = layout([5, 6, 5, 5, 6, 5, 8, 8], 16, 16, true);
/// BC4: two endpoints; 16 three-bit indices.
const BC4: Layout = layout([8, 8, 0, 0, 0, 0, 0, 0], 16, 0, false);
/// BC5: red's two endpoints, green's two; red's 16 indices, then green's.
const BC5: Layout = layout([8, 8, 8, 8, 0, 0, 0, 0], 32, 0, true);

/// Unsigned field from a zigzag residual symbol, modulo `2^bits`.
#[inline]
fn residual(symbol: u8, bits: u8) -> u8 {
    let mask = ((1u16 << bits) - 1) as u8;
    ((symbol >> 1) ^ 0u8.wrapping_sub(symbol & 1)) & mask
}

/// Two-bit index residuals from quad symbols: symbol `q` covers the 2x2 pixels of quad `q` (quads in raster
/// order over the 4x4 block).
fn quads(table: &[u8; 256], symbols: impl Iterator<Item = u8>, ix: &mut [u8]) {
    for (q, symbol) in symbols.enumerate() {
        let code = table[usize::from(symbol)];
        let corner = (q / 2) * 8 + (q % 2) * 2;
        for (k, pixel) in [corner, corner + 1, corner + 4, corner + 5]
            .into_iter()
            .enumerate()
        {
            ix[pixel] = (code >> (2 * k)) & 3;
        }
    }
}

/// Three-bit index residuals from pair symbols: symbol `k` covers pixels `2k` and `2k + 1`.
fn pairs(table: &[[u8; 2]; 64], symbols: impl Iterator<Item = u8>, ix: &mut [u8]) {
    for (k, symbol) in symbols.enumerate() {
        let [a, b] = table[usize::from(symbol & 63)];
        ix[2 * k] = a;
        ix[2 * k + 1] = b;
    }
}

/// Residual fields of a BC1 record (one symbol per lane): lanes 2-7 colour fields, lanes 8-11 index quads.
fn bc1_residuals(rec: &[u8]) -> Fields {
    let mut f = Fields::default();
    for (k, &bits) in BC1.ep[..6].iter().enumerate() {
        f.ep[k] = residual(rec[2 + k], bits);
    }
    quads(&BC1_QUAD, rec[8..12].iter().copied(), &mut f.ix);
    f
}

/// BC3 record (two symbols per lane, `rec[2 * lane + e]`): lane 2 alpha endpoints, lanes 3-6 alpha index pairs,
/// lanes 7-9 colour R, G, B (endpoint 0 then 1), lanes 10-11 colour index quads.
fn bc3_residuals(rec: &[u8]) -> Fields {
    let sym = |lane: usize, e: usize| rec[2 * lane + e];
    let mut f = Fields::default();
    for (channel, bits) in [5u8, 6, 5].into_iter().enumerate() {
        f.ep[channel] = residual(sym(7 + channel, 0), bits);
        f.ep[3 + channel] = residual(sym(7 + channel, 1), bits);
    }
    f.ep[6] = residual(sym(2, 0), 8);
    f.ep[7] = residual(sym(2, 1), 8);
    pairs(&BC3_ALPHA_PAIR, rec[6..14].iter().copied(), &mut f.ix[..16]);
    quads(
        &BC3_COLOUR_QUAD,
        rec[20..24].iter().copied(),
        &mut f.ix[16..],
    );
    f
}

/// BC4 record: lanes 2-3 endpoints, lanes 4-11 index pairs.
fn bc4_residuals(rec: &[u8]) -> Fields {
    let mut f = Fields::default();
    f.ep[0] = residual(rec[2], 8);
    f.ep[1] = residual(rec[3], 8);
    pairs(&BC4_PAIR, rec[4..12].iter().copied(), &mut f.ix);
    f
}

/// BC5 record (two symbols per lane): lane 2 red endpoints, lane 3 green endpoints, lanes 4-11 index pairs
/// (red's pixels, then green's).
fn bc5_residuals(rec: &[u8]) -> Fields {
    let mut f = Fields::default();
    for (k, &symbol) in rec[4..8].iter().enumerate() {
        f.ep[k] = residual(symbol, 8);
    }
    pairs(&BC5_PAIR, rec[8..24].iter().copied(), &mut f.ix);
    f
}

/// BC1 index code of each position along the line.
const BC1_CODE: [u32; 4] = [0, 2, 3, 1];
/// BC4 index code of each position along the line.
const BC4_CODE: [u64; 8] = [0, 2, 3, 4, 5, 6, 7, 1];

fn write_colour(ep: &[u8], ix: &[u8], out: &mut [u8]) {
    let rgb565 = |c: &[u8]| u16::from(c[0]) << 11 | u16::from(c[1]) << 5 | u16::from(c[2]);
    let mut codes = 0u32;
    for (p, &v) in ix[..16].iter().enumerate() {
        codes |= BC1_CODE[usize::from(v & 3)] << (2 * p);
    }
    out[0..2].copy_from_slice(&rgb565(&ep[0..3]).to_le_bytes());
    out[2..4].copy_from_slice(&rgb565(&ep[3..6]).to_le_bytes());
    out[4..8].copy_from_slice(&codes.to_le_bytes());
}

fn write_single(e0: u8, e1: u8, ix: &[u8], out: &mut [u8]) {
    let mut v = u64::from(e0 ^ 0x80) | u64::from(e1 ^ 0x80) << 8;
    for (p, &i) in ix[..16].iter().enumerate() {
        v |= BC4_CODE[usize::from(i & 7)] << (16 + 3 * p);
    }
    out[..8].copy_from_slice(&v.to_le_bytes());
}

fn write_block(codec: BcPackCodec, f: &Fields, out: &mut [u8]) {
    match codec {
        BcPackCodec::Bc1 => write_colour(&f.ep, &f.ix, out),
        BcPackCodec::Bc3 => {
            write_single(f.ep[6], f.ep[7], &f.ix[..16], &mut out[..8]);
            write_colour(&f.ep, &f.ix[16..], &mut out[8..]);
        }
        BcPackCodec::Bc4 => write_single(f.ep[0], f.ep[1], &f.ix, out),
        _ => {
            write_single(f.ep[0], f.ep[1], &f.ix[..16], &mut out[..8]);
            write_single(f.ep[2], f.ep[3], &f.ix[16..], &mut out[8..]);
        }
    }
}

/// The lane layout of a format: alphabet bits minus one per lane, and symbols per lane per block.
pub fn lanes(codec: BcPackCodec) -> (&'static [u8], usize) {
    match codec {
        BcPackCodec::Bc1 => (&[7, 7, 4, 5, 4, 4, 5, 4, 7, 7, 7, 7], 1),
        BcPackCodec::Bc3 => (&[3, 3, 7, 5, 5, 5, 5, 4, 5, 4, 7, 7], 2),
        BcPackCodec::Bc4 => (&[7, 7, 7, 7, 5, 5, 5, 5, 5, 5, 5, 5], 1),
        _ => (&[3, 3, 7, 7, 5, 5, 5, 5, 5, 5, 5, 5], 2),
    }
}

pub fn decode(
    codec: BcPackCodec,
    dicts: &Dictionaries,
    stream: &[u8],
    out: &mut [u8],
) -> Result<(), BcPackError> {
    let (layout, dictionary, split): (&Layout, &[Fields], fn(&[u8]) -> Fields) = match codec {
        BcPackCodec::Bc1 => (&BC1, &dicts.bc1, bc1_residuals),
        BcPackCodec::Bc3 => (&BC3, &dicts.bc3, bc3_residuals),
        BcPackCodec::Bc4 => (&BC4, &dicts.bc4, bc4_residuals),
        BcPackCodec::Bc5 => (&BC5, &dicts.bc5, bc5_residuals),
        _ => unreachable!("not a plain format"),
    };
    let (full, per_block) = lanes(codec);
    let block_bytes = codec.block_bytes();
    let blocks = out.len() / block_bytes;
    let stride = full.len() * per_block;
    let mut records = vec![0u8; blocks * stride];
    super::lanes::decode(stream, full, per_block, blocks, &mut records)
        .map_err(|e: LaneError| BcPackError::Lanes { codec, source: e })?;
    let mut history = History::new(dictionary, Fields::default());
    for (i, (rec, block)) in records
        .chunks_exact(stride)
        .zip(out.chunks_exact_mut(block_bytes))
        .enumerate()
    {
        let (ep_back, ix_back) = references(rec, layout.paired);
        let mut f = split(rec);
        let ep_ref = history.get(i, ep_back).ep;
        let ix_ref = history.get(i, ix_back).ix;
        for (k, &bits) in layout.ep.iter().enumerate() {
            let mask = ((1u16 << bits) - 1) as u8;
            f.ep[k] = f.ep[k].wrapping_add(ep_ref[k]) & mask;
        }
        for (k, &bits) in layout.ix.iter().enumerate() {
            let mask = (1u8 << bits) - 1;
            f.ix[k] = f.ix[k].wrapping_add(ix_ref[k]) & mask;
        }
        history.set(i, f);
        write_block(codec, &f, block);
    }
    Ok(())
}
