#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Pixel = 0,
    Vertex = 1,
    Geometry = 2,
    Hull = 3,
    Domain = 4,
    Compute = 5,
    Mesh = 13,
    Amplification = 14,
}

impl Stage {
    pub fn prefix(self) -> &'static str {
        match self {
            Stage::Pixel => "ps",
            Stage::Vertex => "vs",
            Stage::Geometry => "gs",
            Stage::Hull => "hs",
            Stage::Domain => "ds",
            Stage::Compute => "cs",
            Stage::Mesh => "ms",
            Stage::Amplification => "as",
        }
    }

    pub fn psv(self) -> u8 {
        self as u8
    }
}

pub const SHADER_MODEL: (u32, u32) = (6, 6);
pub const DXIL_VERSION: (u32, u32) = (1, 6);

pub struct Part {
    pub fourcc: [u8; 4],
    pub data: Vec<u8>,
}

pub fn program(stage: Stage, bitcode: &[u8]) -> Vec<u8> {
    let (major, minor) = SHADER_MODEL;
    let (dxil_major, dxil_minor) = DXIL_VERSION;
    let padded = bitcode.len().next_multiple_of(4);
    let total = 24 + padded;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(((stage as u32) << 16) | (major << 4) | minor).to_le_bytes());
    out.extend_from_slice(&((total / 4) as u32).to_le_bytes());
    out.extend_from_slice(b"DXIL");
    out.extend_from_slice(&((dxil_major << 8) | dxil_minor).to_le_bytes());
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&(bitcode.len() as u32).to_le_bytes());
    out.extend_from_slice(bitcode);
    out.resize(total, 0);
    out
}

pub fn features(flags: u64) -> Part {
    Part { fourcc: *b"SFI0", data: flags.to_le_bytes().to_vec() }
}

pub fn empty_signature(fourcc: [u8; 4]) -> Part {
    let mut data = Vec::with_capacity(8);
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&8u32.to_le_bytes());
    Part { fourcc, data }
}

pub fn assemble(parts: &[Part]) -> Vec<u8> {
    let header = 32 + 4 * parts.len();
    let total = header + parts.iter().map(|p| 8 + p.data.len().next_multiple_of(4)).sum::<usize>();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"DXBC");
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    let mut offset = header;
    for p in parts {
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += 8 + p.data.len().next_multiple_of(4);
    }
    for p in parts {
        out.extend_from_slice(&p.fourcc);
        let size = p.data.len().next_multiple_of(4);
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&p.data);
        out.resize(out.len() + size - p.data.len(), 0);
    }
    out
}
