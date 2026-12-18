//! BC7 block stage.
//!
//! Lane 15's two symbols name the block's control word (mode, rotation, index selection, subset count,
//! partition) through [`BC7_CONTROL`]. Endpoints are kept per subset as rows `R0 R1 G0 G1 B0 B1 A0 A1`, each
//! value left-aligned in 16 bits at the channel's precision; a p-bit counts as the lowest bit of red. With a
//! rotation the channels are kept as the pixels see them (the rotated channel in the alpha columns) and only the
//! written block swaps them back. Indices are signed values of the mode's index width.
//!
//! Record lanes (two symbols each): 0-1 references, 2-4 subset 0 R G B, 5 subset 0 A (subset 2 G with three
//! subsets), 6-8 subset 1 R G B, 9 subset 1 A (subset 2 B with three subsets), 10 subset 2 R, 11-14 primary
//! indices, and lanes 6, 7, 8, 10 again for the secondary indices of modes 4 and 5.

use super::bptc::{ANCHOR2, ANCHOR3A, ANCHOR3B};
use super::codes::BC7_CONTROL;
use super::common::{BlockBits, History, add_index, references, unweave_signed};
use super::dictionary::Dictionaries;
use super::{BcPackCodec, BcPackError};

/// One block as the stage keeps it (and as dictionary entries are stored).
#[derive(Clone, Copy, Default)]
pub struct Block {
    pub control: u16,
    pub rows: [[u16; 8]; 3],
    /// Index widths of the primary and secondary sets (0 when unused).
    pub index_bits: [u8; 2],
    pub ix: [[i16; 16]; 2],
}

/// Endpoint bits of R, G, B, A per mode, p-bit not included.
const CHANNEL_BITS: [[u8; 4]; 8] = [
    [4, 4, 4, 0],
    [6, 6, 6, 0],
    [5, 5, 5, 0],
    [7, 7, 7, 0],
    [5, 5, 5, 6],
    [7, 7, 7, 8],
    [7, 7, 7, 7],
    [5, 5, 5, 5],
];
/// Primary and secondary index bits per mode.
const INDEX_BITS: [[u8; 2]; 8] = [
    [3, 0],
    [3, 0],
    [2, 0],
    [2, 0],
    [3, 2],
    [2, 2],
    [4, 0],
    [2, 0],
];
/// Partition field bits per mode.
const PARTITION_BITS: [u32; 8] = [4, 6, 6, 6, 0, 0, 0, 6];

struct Control {
    mode: usize,
    rotation: usize,
    selection: u64,
    subsets: usize,
    partition: usize,
}

fn control(word: u16) -> Control {
    Control {
        mode: usize::from(word & 7),
        rotation: usize::from(word >> 3 & 3),
        selection: u64::from(word >> 5 & 1),
        subsets: usize::from(word >> 6 & 3),
        partition: usize::from(word >> 8 & 63),
    }
}

fn has_pbits(mode: usize) -> bool {
    matches!(mode, 0 | 1 | 3 | 6 | 7)
}

/// Bits of R, G, B, A as the stage keeps them: rotation applied, the p-bit added to red.
fn precision(c: &Control) -> [u8; 4] {
    let mut p = CHANNEL_BITS[c.mode];
    if c.rotation != 0 {
        p.swap(3, c.rotation - 1);
    } else if has_pbits(c.mode) {
        p[0] += 1;
    }
    p
}

/// Lane symbol of an endpoint column of a subset: `(lane, element)`, or `None` for a column the record does not
/// carry (its residual is 0).
fn column_source(subset: usize, column: usize, three: bool) -> Option<(usize, usize)> {
    let lane = match (subset, column / 2) {
        (0, ch @ 0..=2) => 2 + ch,
        (0, 3) if !three => 5,
        (1, ch @ 0..=2) => 6 + ch,
        (1, 3) if !three => 9,
        (2, 0) if three => 10,
        (2, 1) if three => 5,
        (2, 2) if three => 9,
        _ => return None,
    };
    Some((lane, column % 2))
}

/// Lanes of the primary (11-14) and secondary (6, 7, 8, 10) index sets; four pixels per lane.
const INDEX_LANES: [[usize; 4]; 2] = [[11, 12, 13, 14], [6, 7, 8, 10]];

fn rebuild(rec: &[u8], index: usize, history: &History<'_, Block>) -> Result<Block, BcPackError> {
    let sym = |lane: usize, e: usize| rec[2 * lane + e];
    let word = BC7_CONTROL[usize::from(sym(15, 1) & 15) << 5 | usize::from(sym(15, 0) & 31)];
    if word == 0 {
        return Err(BcPackError::BadBlock {
            codec: BcPackCodec::Bc7,
            block: index,
            what: "unused control code",
        });
    }
    let c = control(word);
    let prec = precision(&c);
    let (ep_back, ix_back) = references(rec, true);

    let base = history.get(index, ep_back);
    let mut block = Block {
        control: word,
        ..Block::default()
    };
    // Subsets the referenced block lacks are predicted from its first subset.
    let shared = c.subsets.min(usize::from(base.control >> 6 & 3));
    let columns = if prec[3] > 0 { 8 } else { 6 };
    for column in 0..columns {
        let bits = prec[column / 2];
        if bits == 0 {
            continue;
        }
        let shift = 16 - u32::from(bits);
        let keep = 0xFFFFu16 << shift;
        for subset in 0..c.subsets {
            let code =
                column_source(subset, column, c.subsets == 3).map_or(0, |(lane, e)| sym(lane, e));
            let delta = u16::from(code >> 1) ^ 0u16.wrapping_sub(u16::from(code & 1));
            let from = base.rows[if subset < shared { subset } else { 0 }][column] & keep;
            block.rows[subset][column] = from.wrapping_add(delta << shift);
        }
    }

    let reference = history.get(index, ix_back);
    block.index_bits = INDEX_BITS[c.mode];
    for set in 0..2 {
        let bits = block.index_bits[set];
        if bits == 0 {
            continue;
        }
        for (k, &lane) in INDEX_LANES[set].iter().enumerate() {
            for e in 0..2 {
                let (even, odd) = unweave_signed(sym(lane, e));
                // The first three lanes of a set list the odd bits' pixel first.
                let pair = if k < 3 { [odd, even] } else { [even, odd] };
                for (h, residual) in pair.into_iter().enumerate() {
                    let p = 4 * k + 2 * e + h;
                    block.ix[set][p] = add_index(
                        residual,
                        bits,
                        reference.ix[set][p],
                        reference.index_bits[set],
                    );
                }
            }
        }
    }
    Ok(block)
}

/// Writes `block` as a BC7 block.
fn write(block: &Block, out: &mut [u8]) {
    let c = control(block.control);
    let prec = precision(&c);
    let mut w = BlockBits::default();
    w.push(1 << c.mode, c.mode as u32 + 1);
    w.push(c.partition as u64, PARTITION_BITS[c.mode]);
    if matches!(c.mode, 4 | 5) {
        w.push(c.rotation as u64, 2);
    }
    if c.mode == 4 {
        w.push(c.selection, 1);
    }
    let value = |subset: usize, column: usize, bits: u8| {
        u64::from(block.rows[subset][column] >> (16 - bits))
    };
    // Channels in block order: undo the rotation.
    let mut order = [0usize, 1, 2, 3];
    if c.rotation != 0 {
        order.swap(3, c.rotation - 1);
    }
    let pbits = has_pbits(c.mode);
    let endpoints = 2 * c.subsets;
    for ch in order {
        let bits = prec[ch];
        if bits == 0 {
            continue;
        }
        // Red carries the p-bit as its lowest bit.
        let pbit = u32::from(ch == 0 && pbits);
        for e in 0..endpoints {
            w.push(
                value(e / 2, 2 * ch + e % 2, bits) >> pbit,
                u32::from(bits) - pbit,
            );
        }
    }
    if c.mode == 1 {
        // One p-bit per subset.
        for subset in 0..c.subsets {
            w.push(value(subset, 0, prec[0]) & 1, 1);
        }
    } else if pbits {
        for e in 0..endpoints {
            w.push(value(e / 2, e % 2, prec[0]) & 1, 1);
        }
    }
    let anchors: [usize; 3] = match c.subsets {
        2 => [0, usize::from(ANCHOR2[c.partition]), 0],
        3 => [
            0,
            usize::from(ANCHOR3A[c.partition]),
            usize::from(ANCHOR3B[c.partition]),
        ],
        _ => [0; 3],
    };
    let mut put_set = |set: usize| {
        let bits = u32::from(block.index_bits[set]);
        for (p, &v) in block.ix[set].iter().enumerate() {
            let n = if anchors.contains(&p) { bits - 1 } else { bits };
            w.push(u64::from(v as u16), n);
        }
    };
    if c.mode == 4 {
        // Mode 4 stores its two-bit set first.
        put_set(1);
        put_set(0);
    } else {
        put_set(0);
        if c.mode == 5 {
            put_set(1);
        }
    }
    out.copy_from_slice(&w.bytes());
}

pub const LANES: [u8; 16] = [3, 3, 7, 7, 7, 7, 7, 6, 6, 4, 5, 7, 7, 7, 7, 4];

pub fn decode(dicts: &Dictionaries, stream: &[u8], out: &mut [u8]) -> Result<(), BcPackError> {
    let blocks = out.len() / 16;
    let stride = 32;
    let mut records = vec![0u8; blocks * stride];
    super::lanes::decode(stream, &LANES, 2, blocks, &mut records).map_err(|source| {
        BcPackError::Lanes {
            codec: BcPackCodec::Bc7,
            source,
        }
    })?;
    let mut history = History::new(&dicts.bc7, Block::default());
    for (i, (rec, out)) in records
        .chunks_exact(stride)
        .zip(out.chunks_exact_mut(16))
        .enumerate()
    {
        let block = rebuild(rec, i, &history)?;
        history.set(i, block);
        write(&block, out);
    }
    Ok(())
}
