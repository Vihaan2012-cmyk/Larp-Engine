#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Pixel,
    Vertex,
    Geometry,
    Hull,
    Domain,
    Compute,
    Mesh,
    Amplification,
    Other(u32),
}

pub struct Part<'a> {
    pub fourcc: [u8; 4],
    pub data: &'a [u8],
}

pub fn parts(container: &[u8]) -> Option<Vec<Part<'_>>> {
    if container.get(..4)? != b"DXBC" {
        return None;
    }
    let count = u32_at(container, 28)? as usize;
    (0..count)
        .map(|i| {
            let at = u32_at(container, 32 + 4 * i)? as usize;
            let size = u32_at(container, at + 4)? as usize;
            Some(Part { fourcc: container.get(at..at + 4)?.try_into().ok()?, data: container.get(at + 8..at + 8 + size)? })
        })
        .collect()
}

pub fn part<'a>(parts: &[Part<'a>], fourcc: &[u8; 4]) -> Option<&'a [u8]> {
    parts.iter().find(|p| &p.fourcc == fourcc).map(|p| p.data)
}

pub fn stage(dxil: &[u8]) -> Option<Stage> {
    Some(match u32_at(dxil, 0)? >> 16 {
        0 => Stage::Pixel,
        1 => Stage::Vertex,
        2 => Stage::Geometry,
        3 => Stage::Hull,
        4 => Stage::Domain,
        5 => Stage::Compute,
        13 => Stage::Mesh,
        14 => Stage::Amplification,
        other => Stage::Other(other),
    })
}

/// The Xbox data table inside a DXIL part: tagged blocks.
pub fn xdat(dxil: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    const AT: usize = 0x18;
    if dxil.get(AT..AT + 4)? != b"XDAT" {
        return None;
    }
    let count = u32_at(dxil, AT + 4)? as usize;
    (0..count)
        .map(|i| {
            let entry = AT + 12 + 12 * i;
            let (tag, at, size) = (u32_at(dxil, entry)?, u32_at(dxil, entry + 4)? as usize, u32_at(dxil, entry + 8)? as usize);
            Some((tag, dxil.get(at..at + size)?))
        })
        .collect()
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}
