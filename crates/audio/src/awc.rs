//! The game's AWC sound banks (`ADAT`): a header of streams, each with
//! tagged chunks. Chunk tags seen in this build: `0x55` data, `0x76` format
//! (samples u32 at 0, sample rate u16 at 8, codec u8 at 0x1C: 0x0B Opus),
//! `0x36`, `0xA3` and, for multichannel music, `0x48` (channel formats).

use std::collections::HashMap;

/// One stream of a bank, by its chunks' byte ranges within the bank.
#[derive(Clone, Debug)]
pub struct Stream {
    pub id: u32,
    pub tags: HashMap<u8, std::ops::Range<usize>>,
}

impl Stream {
    /// Samples and sample rate, from the format chunk.
    pub fn format(&self, bank: &[u8]) -> Option<(u32, u32)> {
        let f = &bank[self.tags.get(&0x76)?.clone()];
        (f.len() >= 10).then(|| (u32::from_le_bytes(f[0..4].try_into().unwrap()), u32::from(u16::from_le_bytes([f[8], f[9]]))))
    }

    /// The codec byte (0x0B: Opus).
    pub fn codec(&self, bank: &[u8]) -> Option<u8> {
        let f = &bank[self.tags.get(&0x76)?.clone()];
        f.get(0x1C).copied()
    }

    pub fn data<'a>(&self, bank: &'a [u8]) -> Option<&'a [u8]> {
        Some(&bank[self.tags.get(&0x55)?.clone()])
    }
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The streams of the bank starting at `bank[0]` (`ADAT`), or `None` if the
/// header does not hold together.
pub fn streams(bank: &[u8]) -> Option<Vec<Stream>> {
    if bank.get(..4)? != b"ADAT" {
        return None;
    }
    let flags = u32_at(bank, 4)?;
    let count = u32_at(bank, 8)? as usize;
    let header = u32_at(bank, 12)? as usize;
    if count == 0 || count > 1 << 20 || header < 16 || header > bank.len() {
        return None;
    }
    let mut at = 16;
    if flags & 0x0040_0000 != 0 {
        at += 4;
    }
    if flags & 0x0001_0000 != 0 {
        at += count * 2;
    }
    if flags & 0x0020_0000 != 0 {
        at += (count + 1) * 4;
    }
    let table = at;
    at += count * 4;
    let mut out = Vec::with_capacity(count);
    for s in 0..count {
        let info = u32_at(bank, table + s * 4)?;
        let mut tags = HashMap::new();
        for _ in 0..info >> 29 {
            if at + 8 > header {
                return None;
            }
            let tag = u64::from_le_bytes(bank[at..at + 8].try_into().ok()?);
            at += 8;
            let size = ((tag >> 28) & 0x0FFF_FFFF) as usize;
            let off = (tag & 0x0FFF_FFFF) as usize;
            if off + size > bank.len() {
                return None;
            }
            tags.insert((tag >> 56) as u8, off..off + size);
        }
        out.push(Stream { id: info & 0x1FFF_FFFF, tags });
    }
    Some(out)
}

/// Finds banks in an archive by their `ADAT` signature, from `start`,
/// returning (offset, streams) for the first `max` that parse.
pub fn find_banks(archive: &[u8], start: usize, max: usize) -> Vec<(usize, Vec<Stream>)> {
    let mut out = Vec::new();
    let mut pos = start;
    while out.len() < max {
        let Some(i) = archive[pos..].windows(4).position(|w| w == b"ADAT") else { break };
        let at = pos + i;
        pos = at + 4;
        if let Some(s) = streams(&archive[at..]) {
            out.push((at, s));
        }
    }
    out
}
