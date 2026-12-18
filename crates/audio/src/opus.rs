//! Opus decoding with libopus.

use anyhow::{bail, Result};
use audiopus_sys as sys;

/// Samples per channel in one 20 ms Opus frame at 48 kHz, the frame size the
/// game's packets use; a decode buffer of [`MAX_FRAME`] holds any packet.
pub const FRAME: usize = 960;
pub const MAX_FRAME: usize = 5760;

pub struct Decoder {
    raw: *mut sys::OpusDecoder,
    channels: usize,
}

// SAFETY: a decoder is used by one thread at a time (it is moved, not shared).
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(channels: usize) -> Result<Decoder> {
        let mut err = 0;
        // SAFETY: plain constructor call.
        let raw = unsafe { sys::opus_decoder_create(48000, channels as i32, &mut err) };
        if raw.is_null() || err != 0 {
            bail!("opus_decoder_create failed ({err})");
        }
        Ok(Decoder { raw, channels })
    }

    /// Decodes one packet, appending interleaved float samples to `out`.
    /// Returns the samples per channel decoded.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize> {
        let start = out.len();
        out.resize(start + MAX_FRAME * self.channels, 0.0);
        // SAFETY: the output buffer holds MAX_FRAME frames.
        let n = unsafe {
            sys::opus_decode_float(self.raw, packet.as_ptr(), packet.len() as i32, out[start..].as_mut_ptr(), MAX_FRAME as i32, 0)
        };
        if n < 0 {
            out.truncate(start);
            bail!("opus_decode_float failed ({n})");
        }
        out.truncate(start + n as usize * self.channels);
        Ok(n as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_decoder_create, destroyed once.
        unsafe { sys::opus_decoder_destroy(self.raw) };
    }
}

/// The packets of a stream stored the way the game's banks store Opus: a
/// little-endian u16 length before each packet, in 2048-byte blocks whose
/// unused tails are padding.
pub fn packets(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p + 2 <= data.len() {
        let len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
        let block_end = (p / 2048 + 1) * 2048;
        if len == 0 || p + 2 + len > block_end.min(data.len()) {
            p = block_end; // padding to the end of the block
            continue;
        }
        out.push(&data[p + 2..p + 2 + len]);
        p += 2 + len;
    }
    out
}

/// Decodes a whole stored stream to float samples (one channel per stream).
pub fn decode_stream(data: &[u8], samples: usize) -> Result<Vec<f32>> {
    let mut d = Decoder::new(1)?;
    let mut pcm = Vec::with_capacity(samples + MAX_FRAME);
    for p in packets(data) {
        d.decode(p, &mut pcm)?;
    }
    pcm.truncate(samples.max(1).min(pcm.len()));
    Ok(pcm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_skip_block_padding() {
        let mut data = vec![0u8; 4096];
        data[0..2].copy_from_slice(&3u16.to_le_bytes());
        data[2..5].copy_from_slice(&[0xF8, 1, 2]);
        data[5..7].copy_from_slice(&2u16.to_le_bytes());
        data[7..9].copy_from_slice(&[0xF8, 9]);
        // rest of block 0 is padding; block 1 holds one packet
        data[2048..2050].copy_from_slice(&1u16.to_le_bytes());
        data[2050] = 0xF8;
        let p = packets(&data);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], &[0xF8, 1, 2]);
        assert_eq!(p[2], &[0xF8]);
    }

    #[test]
    fn decodes_a_silent_frame() {
        // A 20 ms CELT fullband mono frame of digital silence (TOC 0xF8 with
        // no payload bytes is a valid "silence" packet in libopus).
        let mut d = Decoder::new(1).unwrap();
        let mut out = Vec::new();
        let n = d.decode(&[0xF8], &mut out).unwrap();
        assert_eq!(n, FRAME);
        assert!(out.iter().all(|s| s.abs() < 1e-3));
    }
}
