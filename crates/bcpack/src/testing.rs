//! Builds valid BCPack streams from block records, for tests: a rANS encoder for single fragments and an
//! interleaver that orders the lanes' bytes as the decoder's schedule takes them. Not part of the decoder.

use super::model::{L, model};
use super::{BcPackCodec, bc6h, bc7, codes, lanes, plain};
use std::collections::VecDeque;

/// Each lane's alphabet bits minus one, and symbols per lane per block.
pub fn lane_layout(codec: BcPackCodec) -> (&'static [u8], usize) {
    match codec {
        BcPackCodec::Bc6h => (&bc6h::LANES, 2),
        BcPackCodec::Bc7 => (&bc7::LANES, 2),
        _ => plain::lanes(codec),
    }
}

/// `(frequency, first slot)` of `symbol` under model `(eab, q)`, as the decoder sees it.
fn interval(eab: u8, q: u8, symbol: u8) -> (u32, u32) {
    model(usize::from(eab), usize::from(q)).interval(symbol)
}

/// Whether model `(eab, q)` can code every symbol in `symbols`.
pub fn codes_all(eab: u8, q: u8, symbols: &[u8]) -> bool {
    symbols
        .iter()
        .all(|&s| u32::from(s) < 2u32 << eab && interval(eab, q, s).0 > 0)
}

/// One fragment of `symbols` for a lane of full width `full` (alphabet bits minus one): header, length, payload.
/// The state starts at 0 and, with `clear`, is cleared again after the fragment.
pub fn encode_fragment(full: u8, shrink: u8, q: u8, clear: bool, symbols: &[u8]) -> Vec<u8> {
    let eab = full - shrink;
    assert!(!symbols.is_empty() && codes_all(eab, q, symbols));
    // Start where decoding the last symbol must end: at or below the bound, so the lane stops there.
    let (f_last, _) = interval(eab, q, *symbols.last().unwrap());
    let mut x = f_last << 8;
    let mut payload = Vec::new();
    for &s in symbols.iter().rev() {
        let (f, c) = interval(eab, q, s);
        while u64::from(x) >= u64::from(f) << 16 {
            payload.push(x as u8);
            x >>= 8;
        }
        x = (x / f) << 16 | (x % f + c);
        debug_assert!(x > L);
    }
    while x > 0 {
        payload.push(x as u8);
        x >>= 8;
    }
    payload.reverse();
    let n = payload.len();
    assert!((1..=65792).contains(&n));
    let long = n > 256;
    let mut out = vec![shrink << 6 | u8::from(long) << 5 | u8::from(clear) << 4 | (q & 15)];
    if long {
        out.extend_from_slice(&((n - 257) as u16).to_le_bytes());
    } else {
        out.push((n - 1) as u8);
    }
    out.extend_from_slice(&payload);
    out
}

/// Orders per-lane byte queues into one stream by running the decoder's schedule over them. Also returns the
/// records the schedule decoded.
pub fn interleave(
    full: &[u8],
    per_block: usize,
    blocks: usize,
    mut lane_bytes: Vec<VecDeque<u8>>,
) -> Result<(Vec<u8>, Vec<u8>), lanes::LaneError> {
    let mut stream = Vec::new();
    let mut records = vec![0u8; blocks * full.len() * per_block];
    lanes::run(
        full,
        per_block,
        blocks,
        |j| {
            let b = lane_bytes[j].pop_front()?;
            stream.push(b);
            Some(b)
        },
        &mut records,
    )?;
    Ok((stream, records))
}

/// A small xorshift generator.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Random block records for `codec`: mostly small symbols, as real residuals are, with valid BC6H modes and BC7
/// control codes on lane 15. `spread` (0-3) widens the symbol distribution.
pub fn random_records(codec: BcPackCodec, blocks: usize, spread: u32, rng: &mut Rng) -> Vec<u8> {
    let (full, per) = lane_layout(codec);
    let stride = full.len() * per;
    let controls: Vec<usize> = (0..512).filter(|&i| codes::BC7_CONTROL[i] != 0).collect();
    let mut records = vec![0u8; blocks * stride];
    for rec in records.chunks_exact_mut(stride) {
        for (j, &w) in full.iter().enumerate() {
            let alphabet = 2usize << w;
            for e in 0..per {
                let roll = rng.below(16) as u32;
                let cap = match roll {
                    r if r < 8 - 2 * spread => 1,
                    r if r < 12 - spread => 4,
                    r if r < 15 => 16,
                    _ => alphabet,
                }
                .min(alphabet);
                rec[j * per + e] = rng.below(cap) as u8;
            }
        }
        match codec {
            BcPackCodec::Bc6h => rec[30] = rng.below(14) as u8,
            BcPackCodec::Bc7 => {
                let k = controls[rng.below(controls.len())];
                rec[30] = (k & 31) as u8;
                rec[31] = (k >> 5) as u8;
            }
            _ => {}
        }
    }
    records
}

/// A valid stream carrying `records`. Each lane's symbols (plus one trailing pad symbol, so a lane that is done
/// early waits instead of asking for more bytes) are cut into fragments of about `fragment` symbols, each coded
/// with a random model that fits it.
pub fn pack(codec: BcPackCodec, records: &[u8], fragment: usize, rng: &mut Rng) -> Vec<u8> {
    let (full, per) = lane_layout(codec);
    let stride = full.len() * per;
    let blocks = records.len() / stride;
    let mut queues = Vec::new();
    for (j, &w) in full.iter().enumerate() {
        let mut symbols: Vec<u8> = records
            .chunks_exact(stride)
            .flat_map(|rec| rec[j * per..j * per + per].iter().copied())
            .collect();
        symbols.push(0);
        let mut bytes = Vec::new();
        let mut at = 0;
        while at < symbols.len() {
            let n = (fragment / 2 + rng.below(fragment.max(1))).max(1);
            let chunk = &symbols[at..(at + n).min(symbols.len())];
            at += chunk.len();
            // Pick a model that codes the chunk: random shrink and shape, tried until one fits.
            let mut choice = None;
            for _ in 0..64 {
                let shrink = rng.below(4) as u8;
                let q = rng.below(16) as u8;
                if shrink <= w && codes_all(w - shrink, q, chunk) {
                    choice = Some((shrink, q));
                    break;
                }
            }
            let (shrink, q) = choice.unwrap_or_else(|| {
                (0..16u8)
                    .map(|q| (0, q))
                    .find(|&(_, q)| codes_all(w, q, chunk))
                    .expect("some full-width model codes every symbol")
            });
            bytes.extend(encode_fragment(w, shrink, q, true, chunk));
        }
        queues.push(VecDeque::from(bytes));
    }
    let (stream, decoded) =
        interleave(full, per, blocks, queues).expect("built streams schedule cleanly");
    assert_eq!(
        decoded, records,
        "the schedule must hand back the packed records"
    );
    stream
}
