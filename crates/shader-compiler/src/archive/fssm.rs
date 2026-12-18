use std::io::Read;

use flate2::read::ZlibDecoder;

use super::dxbc::{u32_at, u64_at};

pub const XBCH_TAG: u32 = 13;
const NO_STAGE: u64 = 0xDEAD_BEEF_DEAD_BEEF;
const PAYLOAD: usize = 16;

/// The precompiled hardware programs of one container (`FSSM`, unpacked from its `XBCH` block).
pub struct Fssm {
    blob: Vec<u8>,
}

pub struct HardwareProgram<'a> {
    pub slot: usize,
    pub record: &'a [u8],
    pub code: &'a [u8],
}

impl Fssm {
    pub fn unpack(xbch: &[u8]) -> Option<Self> {
        if xbch.get(..4)? != b"XBCH" {
            return None;
        }
        let stored = u64_at(xbch, 8)? as usize;
        let size = u64_at(xbch, 16)? as usize;
        let mut blob = Vec::with_capacity(size);
        ZlibDecoder::new(xbch.get(24..24 + stored)?).read_to_end(&mut blob).ok()?;
        (blob.get(..4)? == b"FSSM").then_some(Self { blob })
    }

    pub fn programs(&self) -> Option<Vec<HardwareProgram<'_>>> {
        let payload = self.blob.get(PAYLOAD..)?;
        let slots = 2 * u64_at(payload, 0)? as usize;
        let mut out = Vec::new();
        for slot in 0..slots {
            let at = u64_at(payload, 8 + 8 * slot)?;
            if at == NO_STAGE {
                continue;
            }
            let record = payload.get(at as usize..)?;
            let (code_at, code_len) = (u64_at(record, 0)? as usize, u64_at(record, 8)? as usize);
            out.push(HardwareProgram { slot, record, code: payload.get(code_at..code_at + code_len)? });
        }
        Some(out)
    }
}

impl HardwareProgram<'_> {
    pub fn word(&self, index: usize) -> u32 {
        u32_at(self.record, index * 4).unwrap_or(0)
    }

    pub fn wave32(&self) -> bool {
        self.word(5) & 0x20 != 0
    }

    pub fn user_sgprs(&self) -> u32 {
        (self.word(5) >> 16) & 0xFF
    }
}
