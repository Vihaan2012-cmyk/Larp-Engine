//! What one lane computes: integer, float, comparison and logic operations on 32-bit words.

use crate::ir::{Compare, Float64Op, FloatOp, IntOp, LogicOp, Number, Test};

pub fn int(op: IntOp, a: &[u32]) -> u32 {
    let x = |k: usize| a[k];
    let s = |k: usize| a[k] as i32;
    match op {
        IntOp::Add => x(0).wrapping_add(x(1)),
        IntOp::Sub => x(0).wrapping_sub(x(1)),
        IntOp::AddCarry => x(0).wrapping_add(x(1)).wrapping_add(x(2) & 1),
        IntOp::CarryOut => ((x(0) as u64 + x(1) as u64 + (x(2) & 1) as u64) >> 32) as u32,
        IntOp::SubBorrow => x(0).wrapping_sub(x(1)).wrapping_sub(x(2) & 1),
        IntOp::BorrowOut => ((x(0) as u64).wrapping_sub(x(1) as u64).wrapping_sub((x(2) & 1) as u64) >> 32 != 0) as u32,
        IntOp::Mul => x(0).wrapping_mul(x(1)),
        IntOp::MulHiU => ((x(0) as u64 * x(1) as u64) >> 32) as u32,
        IntOp::MulHiI => ((s(0) as i64 * s(1) as i64) >> 32) as u32,
        IntOp::MulU24 => (x(0) & 0xFF_FFFF).wrapping_mul(x(1) & 0xFF_FFFF),
        IntOp::MulI24 => (((x(0) << 8) as i32 >> 8).wrapping_mul((x(1) << 8) as i32 >> 8)) as u32,
        IntOp::And => x(0) & x(1),
        IntOp::Or => x(0) | x(1),
        IntOp::Xor => x(0) ^ x(1),
        IntOp::Not => !x(0),
        IntOp::Shl => x(0) << (x(1) & 31),
        IntOp::ShrU => x(0) >> (x(1) & 31),
        IntOp::ShrS => (s(0) >> (x(1) & 31)) as u32,
        IntOp::MinU => x(0).min(x(1)),
        IntOp::MinI => s(0).min(s(1)) as u32,
        IntOp::MaxU => x(0).max(x(1)),
        IntOp::MaxI => s(0).max(s(1)) as u32,
        IntOp::Med3U => x(0).min(x(1)).max(x(0).max(x(1)).min(x(2))),
        IntOp::Med3I => s(0).min(s(1)).max(s(0).max(s(1)).min(s(2))) as u32,
        IntOp::BfeU | IntOp::BfeI => {
            let offset = x(1) & 31;
            let width = x(2);
            let shifted = if op == IntOp::BfeI { (s(0) >> offset) as u32 } else { x(0) >> offset };
            match width {
                0 => 0,
                32.. => shifted,
                w if op == IntOp::BfeI => ((shifted << (32 - w)) as i32 >> (32 - w)) as u32,
                w => shifted & ((1 << w) - 1),
            }
        }
        IntOp::Bfi => (x(1) & x(0)) | (x(2) & !x(0)),
        IntOp::Bfm => (1u32 << (x(0) & 31)).wrapping_sub(1) << (x(1) & 31),
        IntOp::Reverse => x(0).reverse_bits(),
        IntOp::CountOnes => x(0).count_ones(),
        IntOp::LeadingZeros => if x(0) == 0 { u32::MAX } else { x(0).leading_zeros() },
        IntOp::TrailingZeros => if x(0) == 0 { u32::MAX } else { x(0).trailing_zeros() },
        IntOp::LeadingSignBits => {
            let v = if s(0) < 0 { !x(0) } else { x(0) };
            if v == 0 { u32::MAX } else { v.leading_zeros() }
        }
        IntOp::BytePermute => {
            let both = (x(0) as u64) << 32 | x(1) as u64;
            (0..4).fold(0, |out, k| {
                let sel = (x(2) >> (8 * k)) & 0xFF;
                let byte = match sel {
                    0..=7 => (both >> (8 * sel)) as u32 & 0xFF,
                    8..=11 => ((both >> (16 * (sel & 3) + 15)) & 1) as u32 * 0xFF,
                    12 => 0,
                    _ => 0xFF,
                };
                out | byte << (8 * k)
            })
        }
    }
}

fn f(x: u32) -> f32 {
    f32::from_bits(x)
}

fn bits(x: f32) -> u32 {
    x.to_bits()
}

fn legacy_mul(a: f32, b: f32) -> f32 {
    if a == 0.0 || b == 0.0 { 0.0 } else { a * b }
}

thread_local! {
    /// Float operations a GPU may round differently (fused or not, approximate transcendentals nudged by one
    /// unit in the last place, denormals flushed): results that change under it depend on rounding, not on the
    /// program.
    pub static NUDGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn nudged(op: FloatOp, r: u32) -> u32 {
    let approximate = matches!(op, FloatOp::Rcp | FloatOp::Rsq | FloatOp::Exp2 | FloatOp::Log2 | FloatOp::SinTurns | FloatOp::CosTurns | FloatOp::Sqrt);
    if approximate && NUDGE.with(|n| n.get()) && f32::from_bits(r).is_finite() && r & 0x7FFF_FFFF != 0 { r + 1 } else { r }
}

/// A NaN made from operands that are not NaN: the console's positive quiet NaN (the nudge gives NVIDIA's).
fn made_nan(op: FloatOp, a: &[u32], r: u32) -> u32 {
    let reads_floats = !matches!(op, FloatOp::FromI32 | FloatOp::FromU32 | FloatOp::FromF16 | FloatOp::Ldexp);
    let gives_float = !matches!(op, FloatOp::ToI32 | FloatOp::ToU32 | FloatOp::ToF16 | FloatOp::ToF16TowardZero | FloatOp::ToU8 | FloatOp::FmaToF16);
    let fresh = gives_float && f32::from_bits(r).is_nan() && !(reads_floats && a.iter().any(|&x| f32::from_bits(x).is_nan()));
    match (fresh, NUDGE.with(|n| n.get())) {
        (true, false) => 0x7FC0_0000,
        (true, true) => 0x7FFF_FFFF,
        _ => r,
    }
}

pub fn float(op: FloatOp, a: &[u32]) -> u32 {
    if !NUDGE.with(|n| n.get()) {
        return made_nan(op, a, exact_float(op, a));
    }
    let flush = |x: u32| if x & 0x7F80_0000 == 0 { x & 0x8000_0000 } else { x };
    let reads_floats = !matches!(op, FloatOp::FromI32 | FloatOp::FromU32 | FloatOp::FromF16 | FloatOp::Ldexp);
    let a: Vec<u32> = a.iter().map(|&x| if reads_floats { flush(x) } else { x }).collect();
    let r = made_nan(op, &a, exact_float(op, &a));
    let writes_float = !matches!(op, FloatOp::ToI32 | FloatOp::ToU32 | FloatOp::ToF16 | FloatOp::ToF16TowardZero | FloatOp::ToU8 | FloatOp::FmaToF16);
    nudged(op, if writes_float { flush(r) } else { r })
}

fn exact_float(op: FloatOp, a: &[u32]) -> u32 {
    let x = |k: usize| f(a[k]);
    let unfused = NUDGE.with(|n| n.get());
    match op {
        FloatOp::Add => bits(x(0) + x(1)),
        FloatOp::Mul => bits(x(0) * x(1)),
        FloatOp::MulLegacy => bits(legacy_mul(x(0), x(1))),
        FloatOp::Fma if unfused => bits(x(0) * x(1) + x(2)),
        FloatOp::Fma => bits(x(0).mul_add(x(1), x(2))),
        FloatOp::Mad if unfused => bits(x(0).mul_add(x(1), x(2))),
        FloatOp::Mad => bits(x(0) * x(1) + x(2)),
        FloatOp::MadLegacy => bits(legacy_mul(x(0), x(1)) + x(2)),
        FloatOp::Min => bits(x(0).min(x(1))),
        FloatOp::Max => bits(x(0).max(x(1))),
        FloatOp::Med3 => bits(x(0).min(x(1)).max(x(0).max(x(1)).min(x(2)))),
        FloatOp::FmaToF16 => to_f16(x(0).mul_add(x(1), x(2)), false),
        FloatOp::Abs => a[0] & 0x7FFF_FFFF,
        FloatOp::Neg => a[0] ^ 0x8000_0000,
        FloatOp::Clamp => bits(if x(0).is_nan() { 0.0 } else { x(0).clamp(0.0, 1.0) }),
        FloatOp::Floor => bits(x(0).floor()),
        FloatOp::Ceil => bits(x(0).ceil()),
        FloatOp::Trunc => bits(x(0).trunc()),
        FloatOp::RoundEven => bits(x(0).round_ties_even()),
        FloatOp::Fract => bits(if x(0).is_infinite() { f32::NAN } else { (x(0) - x(0).floor()).min(f32::from_bits(0x3F7F_FFFF)) }),
        FloatOp::Rcp => bits(1.0 / x(0)),
        FloatOp::Rsq => bits(1.0 / x(0).sqrt()),
        FloatOp::Sqrt => bits(x(0).sqrt()),
        FloatOp::Exp2 => bits(x(0).exp2()),
        FloatOp::Log2 => bits(x(0).log2()),
        FloatOp::SinTurns => bits(((x(0) - x(0).floor()) * std::f32::consts::TAU).sin()),
        FloatOp::CosTurns => bits(((x(0) - x(0).floor()) * std::f32::consts::TAU).cos()),
        FloatOp::Ldexp => {
            let n = (a[1] as i32).clamp(-252, 254);
            let half = n >> 1;
            let pow = |k: i32| f32::from_bits(((k + 127) as u32) << 23);
            bits(x(0) * pow(half) * pow(n - half))
        }
        FloatOp::ToI32 => x(0) as i32 as u32,
        FloatOp::ToU32 => x(0) as u32,
        FloatOp::FromI32 => bits(a[0] as i32 as f32),
        FloatOp::FromU32 => bits(a[0] as f32),
        FloatOp::ToF16 => to_f16(x(0), false),
        FloatOp::ToF16TowardZero => to_f16(x(0), true),
        FloatOp::FromF16 => bits(from_f16(a[0])),
        FloatOp::ToU8 => x(0).round_ties_even().clamp(0.0, 255.0) as u32,
        FloatOp::CubeMajor | FloatOp::CubeS | FloatOp::CubeT | FloatOp::CubeFace => cube(op, x(0), x(1), x(2)),
    }
}

fn cube(op: FloatOp, x: f32, y: f32, z: f32) -> u32 {
    let z_major = z.abs() >= x.abs() && z.abs() >= y.abs();
    let y_major = y.abs() >= x.abs();
    let pick = |zv: f32, yv: f32, xv: f32| if z_major { zv } else if y_major { yv } else { xv };
    bits(match op {
        FloatOp::CubeMajor => pick(z, y, x) * 2.0,
        FloatOp::CubeS => pick(if z < 0.0 { -x } else { x }, x, if x < 0.0 { z } else { -z }),
        FloatOp::CubeT => pick(-y, if y < 0.0 { -z } else { z }, -y),
        _ => pick(if z < 0.0 { 5.0 } else { 4.0 }, if y < 0.0 { 3.0 } else { 2.0 }, if x < 0.0 { 1.0 } else { 0.0 }),
    })
}

pub fn float64(op: Float64Op, a: &[u32]) -> Vec<u32> {
    let d = |k: usize| f64::from_bits((a[k + 1] as u64) << 32 | a[k] as u64);
    match op {
        Float64Op::Add => {
            let r = (d(0) + d(2)).to_bits();
            vec![r as u32, (r >> 32) as u32]
        }
        Float64Op::ToF32 => vec![(d(0) as f32).to_bits()],
    }
}

/// f16 bits in the low half to f32.
pub fn from_f16(h: u32) -> f32 {
    let (sign, exp, man) = ((h >> 15) & 1, (h >> 10) & 0x1F, h & 0x3FF);
    let magnitude = match (exp, man) {
        (0, 0) => 0.0,
        (0, m) => m as f32 * (2f32).powi(-24),
        (31, 0) => f32::INFINITY,
        (31, _) => f32::NAN,
        (e, m) => (1.0 + m as f32 / 1024.0) * (2f32).powi(e as i32 - 15),
    };
    if sign == 1 { -magnitude } else { magnitude }
}

/// f32 to f16 bits: nearest even, or toward zero.
pub fn to_f16(x: f32, toward_zero: bool) -> u32 {
    let b = x.to_bits();
    let sign = (b >> 16) & 0x8000;
    if x.is_nan() {
        return sign | 0x7E00;
    }
    let a = x.abs();
    if a.is_infinite() {
        return sign | 0x7C00;
    }
    let max = if toward_zero { 65504.0 } else { 65520.0 };
    if a >= max {
        return sign | if toward_zero { 0x7BFF } else { 0x7C00 };
    }
    let scaled = if a < 6.103_515_6e-5 { a * (2f32).powi(24) } else { 0.0 };
    let h = if a < 6.103_515_6e-5 {
        round(scaled, toward_zero) as u32
    } else {
        let exp = ((a.to_bits() >> 23) & 0xFF) as i32 - 127;
        let man = (a / (2f32).powi(exp) - 1.0) * 1024.0;
        let m = round(man, toward_zero) as u32;
        (((exp + 15) as u32) << 10) + m
    };
    sign | h
}

fn round(x: f32, toward_zero: bool) -> f32 {
    if toward_zero { x.trunc() } else { x.round_ties_even() }
}

pub fn compare(c: Compare, a: &[u32]) -> bool {
    match c.test {
        Test::False => return false,
        Test::True => return true,
        Test::Class => return class(c.ty, a),
        _ => {}
    }
    let ord = match c.ty {
        Number::F16 => from_f16(a[0] & 0xFFFF).partial_cmp(&from_f16(a[1] & 0xFFFF)),
        Number::F32 => f(a[0]).partial_cmp(&f(a[1])),
        Number::F64 => wide(a, 0).map(f64::from_bits).and_then(|x| x.partial_cmp(&f64::from_bits(wide(a, 2).unwrap()))),
        Number::I16 => Some((a[0] as i16).cmp(&(a[1] as i16))),
        Number::U16 => Some((a[0] as u16).cmp(&(a[1] as u16))),
        Number::I32 => Some((a[0] as i32).cmp(&(a[1] as i32))),
        Number::U32 => Some(a[0].cmp(&a[1])),
        Number::I64 => Some((wide(a, 0).unwrap() as i64).cmp(&(wide(a, 2).unwrap() as i64))),
        Number::U64 => Some(wide(a, 0).unwrap().cmp(&wide(a, 2).unwrap())),
    };
    use std::cmp::Ordering::*;
    let float = matches!(c.ty, Number::F16 | Number::F32 | Number::F64);
    match (c.test, ord) {
        (Test::Ordered, o) => o.is_some(),
        (Test::Unordered, o) => o.is_none(),
        (Test::Lt, Some(o)) => o == Less,
        (Test::Eq, Some(o)) => o == Equal,
        (Test::Le, Some(o)) => o != Greater,
        (Test::Gt, Some(o)) => o == Greater,
        (Test::Ne, Some(o)) => o != Equal,
        (Test::Ge, Some(o)) => o != Less,
        (Test::Lt | Test::Eq | Test::Le | Test::Gt | Test::Ge, None) => false,
        (Test::Ne, None) => !float,
        (Test::NotGe, o) => o.is_none_or(|o| o == Less),
        (Test::NotLg, o) => o.is_none_or(|o| o == Equal),
        (Test::NotGt, o) => o.is_none_or(|o| o != Greater),
        (Test::NotLe, o) => o.is_none_or(|o| o == Greater),
        (Test::NotEq, o) => o.is_none_or(|o| o != Equal),
        (Test::NotLt, o) => o.is_none_or(|o| o != Less),
        _ => unreachable!(),
    }
}

fn wide(a: &[u32], k: usize) -> Option<u64> {
    Some((a[k + 1] as u64) << 32 | a[k] as u64)
}

/// Bits 0-9 of the mask: signalling NaN, quiet NaN, -inf, -normal, -denormal, -0, +0, +denormal, +normal, +inf.
fn class(ty: Number, a: &[u32]) -> bool {
    let (top, low, mask, exp_bits, man_bits, sign_bit) = match ty {
        Number::F16 => (a[0] & 0xFFFF, 0, a[1], 5, 10, 15),
        Number::F64 => (a[1], a[0], a[2], 11, 20, 31),
        _ => (a[0], 0, a[1], 8, 23, 31),
    };
    let exponent = (top >> man_bits) & ((1 << exp_bits) - 1);
    let mantissa_top = top & ((1 << man_bits) - 1);
    let man_zero = mantissa_top | low == 0;
    let exp_max = exponent == (1 << exp_bits) - 1;
    let index = if exp_max && !man_zero {
        (mantissa_top >> (man_bits - 1)) & 1
    } else {
        let positive = if exp_max { 9 } else if exponent == 0 { if man_zero { 6 } else { 7 } } else { 8 };
        if (top >> sign_bit) & 1 == 1 { 11 - positive } else { positive }
    };
    (mask >> index) & 1 == 1
}

pub fn logic(op: LogicOp, a: &[u32]) -> u32 {
    match op {
        LogicOp::And => a[0] & a[1],
        LogicOp::Or => a[0] | a[1],
        LogicOp::Xor => a[0] ^ a[1],
        LogicOp::Not => (a[0] == 0) as u32,
    }
}
