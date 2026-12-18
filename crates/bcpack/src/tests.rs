use super::testing::{Rng, interleave, lane_layout, pack, random_records};
use super::*;

const CODECS: [BcPackCodec; 6] = [
    BcPackCodec::Bc1,
    BcPackCodec::Bc3,
    BcPackCodec::Bc4,
    BcPackCodec::Bc5,
    BcPackCodec::Bc6h,
    BcPackCodec::Bc7,
];

#[test]
fn chunk_codec_ids_map_to_modes() {
    assert_eq!(BcPackCodec::from_chunk_codec(1), Some(BcPackCodec::Bc1));
    assert_eq!(BcPackCodec::from_chunk_codec(7), Some(BcPackCodec::Bc7));
    assert_eq!(BcPackCodec::from_chunk_codec(0), None);
    assert_eq!(BcPackCodec::from_chunk_codec(8), None);
}

#[test]
fn lane_layouts_match_lane_counts() {
    for c in CODECS {
        assert_eq!(lane_layout(c).0.len(), c.lane_count());
        assert_eq!(lane_layout(c).1, c.block_bytes() / 8);
    }
}

#[test]
fn sizes_and_unsupported_codecs_are_refused() {
    assert_eq!(
        decode(BcPackCodec::Bc2, &[0; 64], 4096),
        Err(BcPackError::Unsupported {
            codec: BcPackCodec::Bc2
        })
    );
    assert!(matches!(
        decode(BcPackCodec::Bc1, &[0; 64], 100),
        Err(BcPackError::BadSize { .. })
    ));
    assert!(matches!(
        decode(BcPackCodec::Bc1, &[], 0),
        Err(BcPackError::BadSize { .. })
    ));
}

#[test]
fn short_and_empty_streams_fail_cleanly() {
    for c in CODECS {
        for len in [0usize, 1, 3, 8, 9, 40] {
            let src: Vec<u8> = (0..len).map(|i| (i * 37 + 5) as u8).collect();
            let r = decode(c, &src, 16 * c.block_bytes());
            assert!(r.is_err(), "{c:?} len {len}");
        }
    }
}

/// The schedule hands every lane its own bytes back: records survive pack + lane decode for all layouts, block
/// counts around the history size, and fragment sizes from a few symbols to long fragments.
#[test]
fn lane_round_trip() {
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    for c in CODECS {
        let (full, per) = lane_layout(c);
        for &blocks in &[1usize, 2, 7, 16, 255, 256, 300] {
            for &fragment in &[3usize, 40, 700] {
                let records = random_records(c, blocks, (blocks % 4) as u32, &mut rng);
                let stream = pack(c, &records, fragment, &mut rng);
                let mut got = vec![0u8; records.len()];
                let used = lanes::decode(&stream, full, per, blocks, &mut got).unwrap();
                assert_eq!(got, records, "{c:?} blocks {blocks} fragment {fragment}");
                assert!(used <= stream.len());
                // Trailing bytes are ignored.
                let mut padded = stream.clone();
                padded.extend([0xA5; 13]);
                let mut again = vec![0u8; records.len()];
                lanes::decode(&padded, full, per, blocks, &mut again).unwrap();
                assert_eq!(again, records);
                // A full block decode of a valid stream succeeds.
                decode(c, &stream, blocks * c.block_bytes()).unwrap();
            }
        }
    }
}

#[test]
fn truncated_streams_are_errors_not_hangs() {
    let mut rng = Rng(77);
    for c in CODECS {
        let records = random_records(c, 40, 1, &mut rng);
        let stream = pack(c, &records, 25, &mut rng);
        for cut in [0, 1, stream.len() / 3, stream.len() / 2, stream.len() - 1] {
            // The last bytes may belong to the pad symbol, which no block needs.
            if cut + 4 >= stream.len() {
                continue;
            }
            assert!(
                decode(c, &stream[..cut], 40 * c.block_bytes()).is_err(),
                "{c:?} cut {cut}/{}",
                stream.len()
            );
        }
    }
}

#[test]
fn interleaving_stops_on_lanes_without_input() {
    let (full, per) = lane_layout(BcPackCodec::Bc1);
    let queues = vec![Default::default(); full.len()];
    assert!(interleave(full, per, 4, queues).is_err());
}

/// Blocks with both references 0 and all residuals 0 are blank: zero endpoints and indices.
#[test]
fn blank_records_give_blank_blocks() {
    let mut rng = Rng(9);
    let c = BcPackCodec::Bc1;
    let mut records = vec![0u8; 3 * 12];
    // Index quads: the symbol whose pixels are all at position 0.
    let zero = codes::BC1_QUAD.iter().position(|&q| q == 0).unwrap() as u8;
    for rec in records.chunks_exact_mut(12) {
        rec[8..12].fill(zero);
    }
    let stream = pack(c, &records, 10, &mut rng);
    let out = decode(c, &stream, 24).unwrap();
    assert_eq!(out, vec![0u8; 24]);

    // BC4 keeps endpoints with the top bit flipped.
    let c = BcPackCodec::Bc4;
    let zero = codes::BC4_PAIR.iter().position(|&p| p == [0, 0]).unwrap() as u8;
    for rec in records.chunks_exact_mut(12) {
        rec[4..12].fill(zero);
    }
    let stream = pack(c, &records, 10, &mut rng);
    let out = decode(c, &stream, 24).unwrap();
    assert_eq!(out, [0x80, 0x80, 0, 0, 0, 0, 0, 0].repeat(3));
}

/// A BC1 record's residuals: colour fields as zigzag codes, index quads through the code table, and the
/// line positions turned into BC1 codes.
#[test]
fn bc1_fields_land_in_the_block() {
    let mut rng = Rng(10);
    let c = BcPackCodec::Bc1;
    let mut rec = [0u8; 12];
    // R0 = 3 (code 6), G0 = -1 = 63 (code 1), B1 = 1 (code 2).
    rec[2] = 6;
    rec[3] = 1;
    rec[7] = 2;
    // Quad 0 takes the table's symbol whose pixels all sit at position 3 (the second endpoint).
    let s = codes::BC1_QUAD.iter().position(|&q| q == 0xFF).unwrap() as u8;
    rec[8] = s;
    let stream = pack(c, &rec, 10, &mut rng);
    let out = decode(c, &stream, 8).unwrap();
    let c0 = u16::from_le_bytes([out[0], out[1]]);
    let c1 = u16::from_le_bytes([out[2], out[3]]);
    assert_eq!(c0, 3 << 11 | 63 << 5);
    assert_eq!(c1, 1);
    let codes = u32::from_le_bytes(out[4..8].try_into().unwrap());
    // Pixels 0, 1, 4, 5 have BC1 code 1 (the second endpoint); the other quads take symbol 0's positions.
    let mut want = 0u32;
    for p in 0..16 {
        let quad = (p / 8) * 2 + (p % 4) / 2;
        let k = (p / 4 % 2) * 2 + p % 2;
        let symbol = if quad == 0 { s } else { 0 };
        let position = codes::BC1_QUAD[usize::from(symbol)] >> (2 * k) & 3;
        want |= [0, 2, 3, 1][usize::from(position)] << (2 * p);
    }
    assert_eq!(codes, want);
    assert_eq!(codes & 0x0F0F, 0x0505);
}

#[test]
fn bc7_unused_control_codes_are_errors() {
    let mut rng = Rng(11);
    let c = BcPackCodec::Bc7;
    let k = (0..512).find(|&i| codes::BC7_CONTROL[i] == 0).unwrap();
    let mut rec = [0u8; 32];
    rec[30] = (k & 31) as u8;
    rec[31] = (k >> 5) as u8;
    let stream = pack(c, &rec, 10, &mut rng);
    assert!(matches!(
        decode(c, &stream, 16),
        Err(BcPackError::BadBlock { .. })
    ));
}

/// Streams whose decoded blocks were checked against an independent BCPack decoder: per vector the codec, the
/// block count, the FNV-1a 64 hash of the decoded blocks and the stream. Each covers the dictionary (references
/// past the first block), the 256-block history and fragments with varied models.
const VECTORS: &[u8] = include_bytes!("testdata/vectors.bin");

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn checked_vectors_decode_exactly() {
    let mut rest = VECTORS;
    let mut seen = 0;
    while !rest.is_empty() {
        let codec = BcPackCodec::from_chunk_codec(rest[0]).unwrap();
        let blocks = u32::from_le_bytes(rest[1..5].try_into().unwrap()) as usize;
        let hash = u64::from_le_bytes(rest[5..13].try_into().unwrap());
        let len = u32::from_le_bytes(rest[13..17].try_into().unwrap()) as usize;
        let stream = &rest[17..17 + len];
        rest = &rest[17 + len..];
        let out = decode(codec, stream, blocks * codec.block_bytes()).unwrap();
        assert_eq!(fnv1a(&out), hash, "{codec:?} {blocks} blocks");
        seen += 1;
    }
    assert_eq!(seen, 12);
}
