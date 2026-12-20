//! Texture stores (`.ttpf`, RDS5 files under `data/ttdb` beside the archives), read as the game reads them:
//! the chunk table, the index of texture descriptors, and a texture's bytes as its chunks decode into the
//! store's virtual space. The layout is vicerpf's (docs/FORMAT.md "Texture stores", MIT, Ethan Aldrich).

use std::path::Path;

use anyhow::{Context, Result, ensure};
use vicerpf_core::rpf::Source;

/// One texture of a store, as its descriptor says.
pub struct Texture {
    pub hash: u64,
    pub width: u32,
    pub height: u32,
    pub array: u32,
    pub dxgi: u32,
    pub tile_mode: u32,
    pub levels: u32,
    /// The console's swizzle mode the game gives it: 9 (64 KiB tiles) or 5 (4 KiB).
    pub swizzle: u32,
    /// Where its bytes start in the store's virtual space.
    pub start: u64,
}

pub struct Store {
    pub source: Box<dyn Source>,
    /// Chunk words 1 to n - 1 (the last is the end).
    words: Vec<u64>,
    pub textures: Vec<Texture>,
}

fn vstart(w: u64) -> u64 {
    ((w >> 30) & 0x3F_FFFF) << 12
}
fn offset(w: u64) -> u64 {
    ((w & 0xFF_FFFF) << 8) & 0xFFFF_FFFF
}
fn codec(w: u64) -> u8 {
    ((w >> 26) & 0xF) as u8
}
fn pad(w: u64) -> u64 {
    w >> 52
}

fn u32_at(b: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(o..o + 4).context("read past the end")?.try_into()?))
}
fn u64_at(b: &[u8], o: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(b.get(o..o + 8).context("read past the end")?.try_into()?))
}

impl Store {
    pub fn open(path: &Path, source: Box<dyn Source>) -> Result<Store> {
        let head = source.read_at(0, 16)?;
        ensure!(&head[..4] == b"RDS5", "{} is not a texture store", path.display());
        let n = u32_at(&head, 4)? as usize;
        ensure!((3..1 << 22).contains(&n), "{}: {n} chunk words", path.display());
        let table = source.read_at(0x10, n * 8)?;
        let words: Vec<u64> = (0..n).map(|k| u64_at(&table, k * 8)).collect::<Result<_>>()?;
        let index = offset(words[0]);
        let ih = source.read_at(index, 16)?;
        ensure!(&ih[..4] == b"ETPF", "{}: no index at 0x{index:X}", path.display());
        let count = u32_at(&ih, 8)? as usize;
        let descriptors = source.read_at(index + 16, count * 16)?;
        let hashes = source.read_at(index + 16 + count as u64 * 16, count * 8)?;
        let textures = (0..count)
            .map(|k| {
                let d = |j: usize| u32_at(&descriptors, k * 16 + 4 * j);
                let (d0, d1, d2, d3) = (d(0)?, d(1)?, d(2)?, d(3)?);
                let tile_mode = (d1 >> 24) & 0xF;
                let wide = tile_mode & 7 == 0 && (d3 >> 19) & 3 == 0;
                Ok(Texture {
                    hash: u64_at(&hashes, k * 8)?,
                    width: (d0 & 0x3FFF) + 1,
                    height: ((d0 >> 14) & 0x3FFF) + 1,
                    array: ((d1 >> 10) & 0x7FF) + 1,
                    dxgi: (d1 >> 3) & 0x7F,
                    tile_mode,
                    levels: (d0 >> 28) + (d1 & 7),
                    swizzle: if wide { 9 } else { 5 },
                    start: u64::from(d2 & 0x1F_FFFF) << 12,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Store { source, words: words[1..].to_vec(), textures })
    }

    /// The decoded bytes of `[start, start + size)` of the virtual space: the chunks there, whole.
    pub fn read(&self, start: u64, size: u64) -> Result<Vec<u8>> {
        let first = self.words.partition_point(|&w| vstart(w) <= start).checked_sub(1).context("before the first chunk")?;
        ensure!(vstart(self.words[first]) == start, "0x{start:X} does not start a chunk");
        let mut out = Vec::with_capacity(size as usize);
        let mut k = first;
        while (out.len() as u64) < size {
            ensure!(k + 1 < self.words.len(), "past the last chunk");
            let (w, next) = (self.words[k], self.words[k + 1]);
            let length = (vstart(next) - vstart(w)) as usize;
            let stored = (offset(next).wrapping_sub(offset(w)) & 0xFFFF_FFFF).saturating_sub(pad(w)) as usize;
            let raw = crate::timed(crate::Stage::Read, || self.source.read_at(offset(w), stored))?;
            let mut bytes = match codec(w) {
                0 => raw,
                8 => crate::timed(crate::Stage::Zlib, || -> Result<Vec<u8>> {
                    let mut d = Vec::with_capacity(length);
                    flate2::Decompress::new(true).decompress_vec(&raw, &mut d, flate2::FlushDecompress::Finish)?;
                    Ok(d)
                })?,
                c => {
                    let codec = bcpack::BcPackCodec::from_chunk_codec(c).with_context(|| format!("chunk codec {c}"))?;
                    crate::timed(crate::Stage::BcPack, || bcpack::decode(codec, &raw, length)).map_err(|e| anyhow::anyhow!("BCPack: {e}"))?
                }
            };
            bytes.resize(length, 0);
            out.extend_from_slice(&bytes);
            k += 1;
        }
        out.truncate(size as usize);
        Ok(out)
    }
}
