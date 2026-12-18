//! BCPack: the lossless packing of BC1-BC7 block streams that the console's DirectStorage hardware unpacks.
//! Decode only; BC2 is not supported (no title data uses it).
//!
//! A packed stream has no header. It is an interleaved array of rANS lanes (12 for BC1/BC3/BC4/BC5, 16 for
//! BC6H/BC7, see `lanes.rs`) whose symbols form one record per block. A record holds two back references, one for
//! the endpoints and one for the indices, each pointing at one of the previous 255 blocks or, before the first
//! block, into a fixed per-format dictionary; and the residuals of the block's endpoints and indices against the
//! referenced blocks. The block stages (`plain.rs`, `bc6h.rs`, `bc7.rs`) rebuild the fields and write the BCn
//! blocks. The rANS models, the index code tables, the BC7 control table and the dictionaries are constants of
//! the format.

use thiserror::Error;

mod bc6h;
mod bc7;
mod bptc;
mod codes;
mod common;
mod dictionary;
mod lanes;
mod model;
mod plain;
mod tables;

pub use lanes::LaneError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BcPackCodec {
    Bc1 = 1,
    Bc2 = 2,
    Bc3 = 3,
    Bc4 = 4,
    Bc5 = 5,
    Bc6h = 6,
    Bc7 = 7,
}

impl BcPackCodec {
    /// Chunk codec ids 1..=7 are BCPack modes; 0 is raw and 8 is zlib.
    pub fn from_chunk_codec(codec: u8) -> Option<BcPackCodec> {
        Some(match codec {
            1 => BcPackCodec::Bc1,
            2 => BcPackCodec::Bc2,
            3 => BcPackCodec::Bc3,
            4 => BcPackCodec::Bc4,
            5 => BcPackCodec::Bc5,
            6 => BcPackCodec::Bc6h,
            7 => BcPackCodec::Bc7,
            _ => return None,
        })
    }

    pub const fn block_bytes(self) -> usize {
        match self {
            BcPackCodec::Bc1 | BcPackCodec::Bc4 => 8,
            _ => 16,
        }
    }

    /// Interleaved rANS lanes in the stream.
    pub const fn lane_count(self) -> usize {
        match self {
            BcPackCodec::Bc6h | BcPackCodec::Bc7 => 16,
            _ => 12,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BcPackError {
    #[error("BCPack {codec:?}: decoded size {size} is not a whole number of blocks")]
    BadSize { codec: BcPackCodec, size: usize },
    #[error("BCPack {codec:?} is not supported")]
    Unsupported { codec: BcPackCodec },
    #[error("BCPack {codec:?}: {source}")]
    Lanes {
        codec: BcPackCodec,
        #[source]
        source: LaneError,
    },
    #[error("BCPack {codec:?} block {block}: {what}")]
    BadBlock {
        codec: BcPackCodec,
        block: usize,
        what: &'static str,
    },
}

impl BcPackError {
    /// The codec of the chunk the error is about.
    pub fn codec(&self) -> BcPackCodec {
        match self {
            BcPackError::BadSize { codec, .. }
            | BcPackError::Unsupported { codec }
            | BcPackError::Lanes { codec, .. }
            | BcPackError::BadBlock { codec, .. } => *codec,
        }
    }
}

/// Decode options. Every constant of the format is known, so nothing is approximated any more and the fields have
/// no effect; they are kept so existing callers compile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeOptions {
    pub allow_provisional: bool,
    pub approximate_unknown: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Decoded {
    pub data: Vec<u8>,
}

/// Whether [`decode`] handles this codec.
pub fn is_supported(codec: BcPackCodec) -> bool {
    codec != BcPackCodec::Bc2
}

/// Decodes one BCPack stream into `out_size` bytes of BCn blocks (in the order the blocks were packed). The
/// stream carries no size: bytes after the last one the lanes need are ignored; a stream that runs out first is
/// an error.
pub fn decode(codec: BcPackCodec, packed: &[u8], out_size: usize) -> Result<Vec<u8>, BcPackError> {
    decode_with(codec, packed, out_size, &DecodeOptions::default()).map(|d| d.data)
}

pub fn decode_with(
    codec: BcPackCodec,
    packed: &[u8],
    out_size: usize,
    _opts: &DecodeOptions,
) -> Result<Decoded, BcPackError> {
    if out_size == 0 || !out_size.is_multiple_of(codec.block_bytes()) {
        return Err(BcPackError::BadSize {
            codec,
            size: out_size,
        });
    }
    let mut data = vec![0u8; out_size];
    decode_into(codec, packed, &mut data)?;
    Ok(Decoded { data })
}

/// [`decode`] into a caller's buffer, whose length gives the block count.
pub fn decode_into(codec: BcPackCodec, packed: &[u8], out: &mut [u8]) -> Result<(), BcPackError> {
    if out.is_empty() || !out.len().is_multiple_of(codec.block_bytes()) {
        return Err(BcPackError::BadSize {
            codec,
            size: out.len(),
        });
    }
    let dicts = dictionary::get();
    match codec {
        BcPackCodec::Bc2 => Err(BcPackError::Unsupported { codec }),
        BcPackCodec::Bc6h => bc6h::decode(dicts, packed, out),
        BcPackCodec::Bc7 => bc7::decode(dicts, packed, out),
        _ => plain::decode(codec, dicts, packed, out),
    }
}

#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testing;

#[cfg(test)]
mod tests;
