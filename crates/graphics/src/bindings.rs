//! Root signatures and the user data the console's driver builds from them. The serialized root signature (a
//! `DXBC` container's `RTS0` part, versions 1.0 and 1.1) is read here, console flags and all. At a draw or a
//! dispatch the bound parameters' values are packed into the 32 user dwords the compiled programs read, as
//! the console's driver packs them: the driver's own dwords first (4 for compute, 8 for graphics), then each
//! parameter a stage sees in order: a descriptor table as its address's low half (programs read tables through
//! 32-bit pointers), constants one dword each, a root constant buffer as a whole buffer descriptor, a root
//! shader resource or unordered access view as its 64-bit address; then the bound heaps' addresses (resource,
//! sampler), low halves.

use std::collections::HashMap;

pub const COMPUTE_RESERVED: usize = 4;
pub const GRAPHICS_RESERVED: usize = 8;
pub const USER_DWORDS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Param {
    Table,
    Constants(u32),
    ConstantBuffer,
    ShaderResource,
    UnorderedAccess,
}

/// `D3D12_SHADER_VISIBILITY`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Visibility(pub u32);

impl Visibility {
    pub const ALL: Self = Self(0);
    pub const VERTEX: Self = Self(1);
    pub const PIXEL: Self = Self(5);
    pub const MESH: Self = Self(7);
}

#[derive(Clone, Debug, Default)]
pub struct Signature {
    pub params: Vec<(Param, Visibility)>,
    pub flags: u32,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The `RTS0` part of a serialized root signature (or the bytes themselves when they are a bare part).
fn root_part(blob: &[u8]) -> Option<&[u8]> {
    if blob.get(0..4) != Some(b"DXBC") {
        return Some(blob);
    }
    let parts = u32_at(blob, 28)? as usize;
    (0..parts.min(64)).find_map(|k| {
        let at = u32_at(blob, 32 + 4 * k)? as usize;
        let size = u32_at(blob, at + 4)? as usize;
        (blob.get(at..at + 4)? == b"RTS0").then(|| blob.get(at + 8..at + 8 + size)).flatten()
    })
}

impl Signature {
    /// Reads a serialized root signature; None when it does not read whole.
    pub fn read(blob: &[u8]) -> Option<Self> {
        let p = root_part(blob)?;
        let version = u32_at(p, 0)?;
        if !(1..=3).contains(&version) && version != 0x10001 && version != 0x10002 {
            return None;
        }
        let count = u32_at(p, 4)? as usize;
        let at = u32_at(p, 8)? as usize;
        let flags = u32_at(p, 20)?;
        let mut params = Vec::with_capacity(count.min(256));
        for k in 0..count.min(256) {
            let entry = at + 12 * k;
            let (kind, visibility, data) = (u32_at(p, entry)?, u32_at(p, entry + 4)?, u32_at(p, entry + 8)? as usize);
            let param = match kind {
                0 => Param::Table,
                1 => Param::Constants(u32_at(p, data + 8)?),
                2 => Param::ConstantBuffer,
                3 => Param::ShaderResource,
                4 => Param::UnorderedAccess,
                _ => return None,
            };
            params.push((param, Visibility(visibility)));
        }
        Some(Self { params, flags })
    }
}

/// A parameter's bound value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Table(u64),
    Constants(Vec<u32>),
    View(u64),
}

/// Dwords a parameter takes in user data.
pub fn dwords(p: Param) -> usize {
    match p {
        Param::Table => 1,
        Param::Constants(n) => n as usize,
        Param::ConstantBuffer => 4,
        Param::ShaderResource | Param::UnorderedAccess => 2,
    }
}

/// The console's descriptor for a root constant buffer at `address`: the largest size, stride 16 and the
/// native format word, as its inline constant buffer views write them.
pub fn constant_buffer(address: u64) -> [u32; 4] {
    let q0 = address | 0x0010_0000_0000_0000;
    [q0 as u32, (q0 >> 32) as u32, u32::MAX, 0x0002_403C]
}

/// The user data stage `stage` sees: the 32 dwords, and how many the root data spans (from `reserved`).
pub fn user_data(sig: &Signature, values: &HashMap<u32, Value>, reserved: usize, stage: Visibility, heaps: [u64; 2]) -> ([u32; USER_DWORDS], usize) {
    let mut u = [0u32; USER_DWORDS];
    let mut at = reserved;
    let mut put = |at: usize, k: usize, v: u32| {
        if let Some(slot) = u.get_mut(at + k) {
            *slot = v;
        }
    };
    for (i, &(param, seen)) in sig.params.iter().enumerate() {
        if stage != Visibility::ALL && seen != Visibility::ALL && seen != stage {
            continue;
        }
        match (param, values.get(&(i as u32))) {
            (Param::Table, Some(Value::Table(a))) => put(at, 0, *a as u32),
            (Param::Constants(n), Some(Value::Constants(c))) => {
                for (k, v) in c.iter().enumerate().take(n as usize) {
                    put(at, k, *v);
                }
            }
            (Param::ConstantBuffer, Some(Value::View(a))) => {
                for (k, w) in constant_buffer(*a).into_iter().enumerate() {
                    put(at, k, w);
                }
            }
            (Param::ShaderResource | Param::UnorderedAccess, Some(Value::View(a))) => {
                put(at, 0, *a as u32);
                put(at, 1, (*a >> 32) as u32);
            }
            _ => {}
        }
        at += dwords(param);
    }
    put(at, 0, heaps[0] as u32);
    put(at, 1, heaps[1] as u32);
    (u, at)
}

/// Where parameter `param` starts in stage `stage`'s user data (None when the stage does not see it).
pub fn position(sig: &Signature, reserved: usize, stage: Visibility, param: u32) -> Option<usize> {
    let mut at = reserved;
    for (i, &(p, seen)) in sig.params.iter().enumerate() {
        let visible = stage == Visibility::ALL || seen == Visibility::ALL || seen == stage;
        if i as u32 == param {
            return visible.then_some(at);
        }
        if visible {
            at += dwords(p);
        }
    }
    None
}

/// Where each root constant buffer sits in a stage's user data: (parameter, first user dword).
pub fn constant_buffers(sig: &Signature, reserved: usize, stage: Visibility) -> Vec<(u32, usize)> {
    let mut at = reserved;
    let mut out = Vec::new();
    for (i, &(param, seen)) in sig.params.iter().enumerate() {
        if stage != Visibility::ALL && seen != Visibility::ALL && seen != stage {
            continue;
        }
        if param == Param::ConstantBuffer {
            out.push((i as u32, at));
        }
        at += dwords(param);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 1.1 RTS0 part with a table, 3 constants (pixel only) and a root constant buffer.
    fn sample() -> Vec<u8> {
        let mut p = Vec::new();
        let words: &[u32] = &[
            2, 3, 24, 0, 0, 0x10, // header: version, params, params at, samplers, samplers at, flags
            0, 0, 60, // table, all, data at 60
            1, 5, 68, // constants, pixel, data at 68
            2, 0, 80, // constant buffer, all, data at 80
            0, 0, // table: 0 ranges, at 0
            0, 0, 3, // constants: register, space, count
            0, 0, 0, // descriptor: register, space, flags
        ];
        for w in words {
            p.extend_from_slice(&w.to_le_bytes());
        }
        p
    }

    #[test]
    fn reads_parameters() {
        let s = Signature::read(&sample()).unwrap();
        assert_eq!(s.params, vec![(Param::Table, Visibility::ALL), (Param::Constants(3), Visibility::PIXEL), (Param::ConstantBuffer, Visibility::ALL)]);
        assert_eq!(s.flags, 0x10);
    }

    #[test]
    fn packs_as_the_console_driver() {
        let s = Signature::read(&sample()).unwrap();
        let values = HashMap::from([(0, Value::Table(0x1234_5678_9abc)), (1, Value::Constants(vec![7, 8, 9])), (2, Value::View(0x2_0000_1000))]);
        let (u, n) = user_data(&s, &values, GRAPHICS_RESERVED, Visibility::PIXEL, [0x1000_0000, 0x2000_0000]);
        assert_eq!(&u[8..16], &[0x5678_9abc, 7, 8, 9, 0x1000, 0x0010_0002, u32::MAX, 0x0002_403C]);
        assert_eq!(n, 16);
        assert_eq!(&u[16..18], &[0x1000_0000, 0x2000_0000]);
        let (v, m) = user_data(&s, &values, GRAPHICS_RESERVED, Visibility::VERTEX, [0, 0]);
        assert_eq!(m, 13, "the pixel-only constants are not the vertex stage's");
        assert_eq!(v[9], 0x1000);
        assert_eq!(constant_buffers(&s, GRAPHICS_RESERVED, Visibility::VERTEX), vec![(2, 9)]);
    }
}
