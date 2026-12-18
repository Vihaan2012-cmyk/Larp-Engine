//! GFX10 unified buffer formats, element by element: what `tbuffer_*` and formatted `buffer_*` accesses read
//! and write. Written from the format list itself, apart from the emitter's table.

use super::lanes::{from_f16, to_f16};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Unorm,
    Snorm,
    Uscaled,
    Sscaled,
    Uint,
    Sint,
    Float,
}

const SIX: [Kind; 6] = [Kind::Unorm, Kind::Snorm, Kind::Uscaled, Kind::Sscaled, Kind::Uint, Kind::Sint];
const SEVEN: [Kind; 7] = [Kind::Unorm, Kind::Snorm, Kind::Uscaled, Kind::Sscaled, Kind::Uint, Kind::Sint, Kind::Float];
const WIDE: [Kind; 3] = [Kind::Uint, Kind::Sint, Kind::Float];

/// Component widths from X up, and how they convert. Names list components from the top bit down, so
/// `10_11_11` has an 11-bit X at the bottom.
pub fn layout(format: u32) -> ([u32; 4], Kind) {
    let (widths, kinds, first): ([u32; 4], &[Kind], u32) = match format {
        1..=6 => ([8, 0, 0, 0], &SIX, 1),
        7..=13 => ([16, 0, 0, 0], &SEVEN, 7),
        14..=19 => ([8, 8, 0, 0], &SIX, 14),
        20..=22 => ([32, 0, 0, 0], &WIDE, 20),
        23..=29 => ([16, 16, 0, 0], &SEVEN, 23),
        30..=36 => ([11, 11, 10, 0], &SEVEN, 30),
        37..=43 => ([10, 11, 11, 0], &SEVEN, 37),
        44..=49 => ([2, 10, 10, 10], &SIX, 44),
        50..=55 => ([10, 10, 10, 2], &SIX, 50),
        56..=61 => ([8, 8, 8, 8], &SIX, 56),
        62..=64 => ([32, 32, 0, 0], &WIDE, 62),
        65..=71 => ([16, 16, 16, 16], &SEVEN, 65),
        72..=74 => ([32, 32, 32, 0], &WIDE, 72),
        75..=77 => ([32, 32, 32, 32], &WIDE, 75),
        _ => return ([0; 4], Kind::Uint),
    };
    (widths, kinds[(format - first) as usize])
}

fn mask(bits: u32) -> u32 {
    if bits >= 32 { u32::MAX } else { (1 << bits) - 1 }
}

/// An unsigned float of 5 exponent bits and `mantissa` bits.
fn small_float(u: u32, mantissa: u32) -> f32 {
    from_f16(u << (10 - mantissa))
}

fn to_small_float(x: f32, mantissa: u32) -> u32 {
    if x.is_nan() {
        return mask(5 + mantissa);
    }
    if x <= 0.0 {
        return 0;
    }
    let h = to_f16(x, false);
    let drop = 10 - mantissa;
    let rounded = if h >= 0x7C00 { 0x7C00 } else { (h + (1 << (drop - 1)) - 1 + ((h >> drop) & 1)) & !mask(drop) };
    (rounded.min(0x7C00)) >> drop
}

fn decode(u: u32, bits: u32, kind: Kind) -> u32 {
    let s = if bits >= 32 { u as i32 } else { ((u << (32 - bits)) as i32) >> (32 - bits) };
    match kind {
        Kind::Unorm => (u as f32 / mask(bits) as f32).to_bits(),
        Kind::Snorm => (s as f32 / mask(bits - 1) as f32).max(-1.0).to_bits(),
        Kind::Uscaled => (u as f32).to_bits(),
        Kind::Sscaled => (s as f32).to_bits(),
        Kind::Uint => u,
        Kind::Sint => s as u32,
        Kind::Float => match bits {
            32 => u,
            16 => from_f16(u).to_bits(),
            11 => small_float(u, 6).to_bits(),
            _ => small_float(u, 5).to_bits(),
        },
    }
}

fn encode(v: u32, bits: u32, kind: Kind) -> u32 {
    let f = f32::from_bits(v);
    let r = match kind {
        Kind::Unorm => ((if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) }) * mask(bits) as f32).round_ties_even() as u32,
        Kind::Snorm => ((if f.is_nan() { 0.0 } else { f.clamp(-1.0, 1.0) }) * mask(bits - 1) as f32).round_ties_even() as i32 as u32,
        Kind::Uscaled => f as u32,
        Kind::Sscaled => f as i32 as u32,
        Kind::Uint | Kind::Sint => v,
        Kind::Float => match bits {
            32 => v,
            16 => to_f16(f, false),
            11 => to_small_float(f, 6),
            _ => to_small_float(f, 5),
        },
    };
    r & mask(bits)
}

/// Whether two 16-bit halves hold floats (as f16) rather than integers.
fn half_floats(kind: Kind) -> bool {
    !matches!(kind, Kind::Uint | Kind::Sint)
}

/// The element's bytes start here: at most 4-byte aligned, and to its own size when smaller.
pub fn start(address: u32, format: u32) -> u32 {
    let total: u32 = layout(format).0.iter().sum();
    match total {
        0..=8 => address,
        9..=16 => address & !1,
        _ => address & !3,
    }
}

pub fn bytes(format: u32) -> u32 {
    layout(format).0.iter().sum::<u32>().div_ceil(8)
}

/// `components` results through the descriptor's destination selects (3 bits each: 0 zero, 1 one, 4-7 X-W).
pub fn read(element: u128, format: u32, select: u32, components: usize, half: bool) -> Vec<u32> {
    let (widths, kind) = layout(format);
    let one = if matches!(kind, Kind::Uint | Kind::Sint) { 1 } else { 1f32.to_bits() };
    let mut offset = 0;
    let mut channel = [0u32; 4];
    for (c, &bits) in widths.iter().enumerate() {
        channel[c] = if bits == 0 { if c == 3 { one } else { 0 } } else { decode((element >> offset) as u32 & mask(bits), bits, kind) };
        offset += bits;
    }
    let values: Vec<u32> = (0..components)
        .map(|i| match (select >> (3 * i)) & 7 {
            s @ 4..=7 => channel[s as usize - 4],
            1 => one,
            _ => 0,
        })
        .collect();
    if !half {
        return values;
    }
    let halves: Vec<u32> = values.iter().map(|&v| if half_floats(kind) { to_f16(f32::from_bits(v), false) } else { v & 0xFFFF }).collect();
    halves.chunks(2).map(|p| p[0] | p.get(1).map_or(0, |h| h << 16)).collect()
}

/// The element `values` encode to (X first); `half` values hold two components per dword.
pub fn write(values: &[u32], format: u32, half: bool) -> u128 {
    let (widths, kind) = layout(format);
    let mut v = [0u32; 4];
    if half {
        for (k, &w) in values.iter().enumerate() {
            for part in 0..2 {
                if 2 * k + part < 4 {
                    let bits = (w >> (16 * part)) & 0xFFFF;
                    v[2 * k + part] = if half_floats(kind) { from_f16(bits).to_bits() } else { bits };
                }
            }
        }
    } else {
        v[..values.len().min(4)].copy_from_slice(&values[..values.len().min(4)]);
    }
    let mut element = 0u128;
    let mut offset = 0;
    for (c, &bits) in widths.iter().enumerate() {
        element |= (encode(v[c], bits, kind) as u128) << offset;
        offset += bits;
    }
    element
}
