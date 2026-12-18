use crate::dxil::function::{BinOp, CastOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Float64Op, FloatOp, Value};

use super::context::{Emitter, Lowered};
use super::Error;

/// Legacy multiplies keep the console's rule that 0 × anything (infinity and NaN too) is 0: a zero-length
/// vector normalised by `rsq` stays 0 instead of turning into NaN.
pub fn emit(e: &mut Emitter, v: Value, op: FloatOp) -> Result<V, Error> {
    let raw = e.args(v)?;
    let a: Vec<V> = match op {
        FloatOp::FromI32 | FloatOp::FromU32 | FloatOp::FromF16 | FloatOp::Ldexp => raw.clone(),
        _ => raw.iter().map(|&x| e.float_view(x)).collect(),
    };
    let f32 = e.t.f32;
    let r = match op {
        FloatOp::Add => e.bin(BinOp::Add, a[0], a[1]),
        FloatOp::Mul => e.bin(BinOp::Mul, a[0], a[1]),
        FloatOp::MulLegacy => legacy_mul(e, a[0], a[1]),
        FloatOp::MadLegacy => {
            let p = legacy_mul(e, a[0], a[1]);
            e.bin(BinOp::Add, p, a[2])
        }
        FloatOp::Fma | FloatOp::Mad => e.tertiary(ops::FMAD, f32, a[0], a[1], a[2]),
        FloatOp::Min => e.binary_op(ops::FMIN, f32, a[0], a[1]),
        FloatOp::Max => e.binary_op(ops::FMAX, f32, a[0], a[1]),
        FloatOp::Med3 => {
            let lo = e.binary_op(ops::FMIN, f32, a[0], a[1]);
            let hi = e.binary_op(ops::FMAX, f32, a[0], a[1]);
            let mid = e.binary_op(ops::FMIN, f32, hi, a[2]);
            e.binary_op(ops::FMAX, f32, lo, mid)
        }
        FloatOp::FmaToF16 => {
            let r = e.tertiary(ops::FMAD, f32, a[0], a[1], a[2]);
            return Ok(half(e, r));
        }
        FloatOp::Abs => e.unary(ops::FABS, f32, a[0]),
        FloatOp::Neg => {
            let m = e.f32c(-0.0);
            e.bin(BinOp::Sub, m, a[0])
        }
        FloatOp::Clamp => e.unary(ops::SATURATE, f32, a[0]),
        FloatOp::Floor => e.unary(ops::ROUND_NI, f32, a[0]),
        FloatOp::Ceil => e.unary(ops::ROUND_PI, f32, a[0]),
        FloatOp::Trunc => e.unary(ops::ROUND_Z, f32, a[0]),
        FloatOp::RoundEven => e.unary(ops::ROUND_NE, f32, a[0]),
        FloatOp::Fract => e.unary(ops::FRC, f32, a[0]),
        FloatOp::Rcp => {
            let one = e.f32c(1.0);
            e.bin(BinOp::SDiv, one, a[0])
        }
        FloatOp::Rsq => e.unary(ops::RSQRT, f32, a[0]),
        FloatOp::Sqrt => e.unary(ops::SQRT, f32, a[0]),
        FloatOp::Exp2 => e.unary(ops::EXP, f32, a[0]),
        FloatOp::Log2 => e.unary(ops::LOG, f32, a[0]),
        FloatOp::SinTurns | FloatOp::CosTurns => {
            let turn = e.unary(ops::FRC, f32, a[0]);
            let tau = e.f32c(std::f32::consts::TAU);
            let angle = e.bin(BinOp::Mul, turn, tau);
            e.unary(if op == FloatOp::SinTurns { ops::SIN } else { ops::COS }, f32, angle)
        }
        FloatOp::Ldexp => ldexp(e, a[0], a[1]),
        FloatOp::ToI32 => return Ok(e.cast(CastOp::FpToSi, a[0], e.t.i32)),
        FloatOp::ToU32 => return Ok(e.cast(CastOp::FpToUi, a[0], e.t.i32)),
        FloatOp::FromI32 => e.cast(CastOp::SiToFp, a[0], f32),
        FloatOp::FromU32 => e.cast(CastOp::UiToFp, a[0], f32),
        FloatOp::ToF16 => return Ok(half(e, a[0])),
        FloatOp::ToF16TowardZero => return Ok(to_half(e, a[0], true)),
        FloatOp::FromF16 => e.op(ops::LEGACY_F16_TO_F32, None, f32, &[e.t.i32], &[a[0]]),
        FloatOp::ToU8 => {
            let r = e.unary(ops::ROUND_NE, f32, a[0]);
            let (lo, hi) = (e.f32c(0.0), e.f32c(255.0));
            let r = e.binary_op(ops::FMAX, f32, r, lo);
            let r = e.binary_op(ops::FMIN, f32, r, hi);
            return Ok(e.cast(CastOp::FpToUi, r, e.t.i32));
        }
        FloatOp::CubeMajor | FloatOp::CubeS | FloatOp::CubeT | FloatOp::CubeFace => cube(e, op, a[0], a[1], a[2]),
    };
    Ok(e.to_bits(r))
}

/// One shared function per program: five instructions inline at every use would add a tenth to the program.
fn legacy_mul(e: &mut Emitter, x: V, y: V) -> V {
    let f32 = e.t.f32;
    e.call_pure("legacy_mul", f32, &[f32, f32], &[x, y], |e, a| {
        let p = e.bin(BinOp::Mul, a[0], a[1]);
        let zero = e.f32c(0.0);
        let x0 = e.b.compare(Pred::FOeq, a[0], zero);
        let y0 = e.b.compare(Pred::FOeq, a[1], zero);
        let either = e.or(x0, y0);
        e.select(either, zero, p)
    })
}

/// f32 to f16 bits rounding to nearest: past the largest half it is infinity, as on the console (D3D's
/// conversion stops at the largest finite half).
pub fn half(e: &mut Emitter, f: V) -> V {
    to_half(e, f, false)
}

/// f32 to f16 bits exactly as the console converts: nearest even (or toward zero), a NaN as its sign and
/// 0x7E00, overflow to infinity (or to the largest finite value toward zero). One shared function each.
fn to_half(e: &mut Emitter, f: V, toward_zero: bool) -> V {
    let i32 = e.t.i32;
    let bits = e.to_bits(f);
    let name = if toward_zero { "f32_to_f16_toward_zero" } else { "f32_to_f16" };
    e.call_pure(name, i32, &[i32], &[bits], |e, a| half_bits(e, a[0], toward_zero))
}

fn half_bits(e: &mut Emitter, b: V, toward_zero: bool) -> V {
    let sign = e.lshr_c(b, 16);
    let sign = e.and_c(sign, 0x8000);
    let a = e.and_c(b, 0x7FFF_FFFF);
    let top = e.lshr_c(a, 13);
    let normal = e.add_c(top, (-(112i32 << 10)) as u32);
    let normal = if toward_zero {
        normal
    } else {
        let rest = e.and_c(a, 0x1FFF);
        let half_way = e.u32(0x1000);
        let above = e.icmp(Pred::Ugt, rest, half_way);
        let tie = e.icmp(Pred::Eq, rest, half_way);
        let odd = e.and_c(normal, 1);
        let zero = e.u32(0);
        let odd = e.icmp(Pred::Ne, odd, zero);
        let tie_up = e.and(tie, odd);
        let up = e.or(above, tie_up);
        let up = e.zext(up, e.t.i32);
        e.add(normal, up)
    };
    let small = {
        let x = e.to_float(a);
        let scale = e.f32c(16_777_216.0);
        let x = e.bin(BinOp::Mul, x, scale);
        let x = e.unary(if toward_zero { ops::ROUND_Z } else { ops::ROUND_NE }, e.t.f32, x);
        e.cast(CastOp::FpToUi, x, e.t.i32)
    };
    let tiny = e.u32(0x3880_0000);
    let is_small = e.icmp(Pred::Ult, a, tiny);
    let r = e.select(is_small, small, normal);
    let (limit, over) = if toward_zero { (0x477F_E000, 0x7BFF) } else { (0x477F_F000, 0x7C00) };
    let limit = e.u32(limit);
    let big = e.icmp(Pred::Uge, a, limit);
    let over = e.u32(over);
    let r = e.select(big, over, r);
    let inf_bits = e.u32(0x7F80_0000);
    let inf = e.icmp(Pred::Eq, a, inf_bits);
    let infinity = e.u32(0x7C00);
    let r = e.select(inf, infinity, r);
    let nan = e.icmp(Pred::Ugt, a, inf_bits);
    let quiet = e.u32(0x7E00);
    let r = e.select(nan, quiet, r);
    e.or(sign, r)
}

/// x * 2^n, in two exact steps so large and small exponents both work.
fn ldexp(e: &mut Emitter, x: V, n: V) -> V {
    let x = e.to_float(x);
    let (lo, hi) = (e.u32(-252i32 as u32), e.u32(254));
    let n = e.binary_op(ops::IMAX, e.t.i32, n, lo);
    let n = e.binary_op(ops::IMIN, e.t.i32, n, hi);
    let one = e.u32(1);
    let half = e.bin(BinOp::AShr, n, one);
    let rest = e.bin(BinOp::Sub, n, half);
    let first = power(e, half);
    let second = power(e, rest);
    let y = e.bin(BinOp::Mul, x, first);
    e.bin(BinOp::Mul, y, second)
}

/// 2^n for n in [-126, 127].
fn power(e: &mut Emitter, n: V) -> V {
    let biased = e.add_c(n, 127);
    let bits = e.shl_c(biased, 23);
    e.to_float(bits)
}

fn cube(e: &mut Emitter, op: FloatOp, x: V, y: V, z: V) -> V {
    let f32 = e.t.f32;
    let (ax, ay, az) = (e.unary(ops::FABS, f32, x), e.unary(ops::FABS, f32, y), e.unary(ops::FABS, f32, z));
    let zx = e.b.compare(Pred::FOge, az, ax);
    let zy = e.b.compare(Pred::FOge, az, ay);
    let z_major = e.and(zx, zy);
    let y_major = e.b.compare(Pred::FOge, ay, ax);
    let zero = e.f32c(0.0);
    let (xn, yn, zn) = (e.b.compare(Pred::FOlt, x, zero), e.b.compare(Pred::FOlt, y, zero), e.b.compare(Pred::FOlt, z, zero));
    let neg = |e: &mut Emitter, v: V| {
        let m = e.f32c(-0.0);
        e.bin(BinOp::Sub, m, v)
    };
    let (mx, my, mz) = (neg(e, x), neg(e, y), neg(e, z));
    let pick = |e: &mut Emitter, zv: V, yv: V, xv: V| {
        let r = e.select(y_major, yv, xv);
        e.select(z_major, zv, r)
    };
    match op {
        FloatOp::CubeMajor => {
            let two = e.f32c(2.0);
            let m = pick(e, z, y, x);
            e.bin(BinOp::Mul, m, two)
        }
        FloatOp::CubeS => {
            let zs = e.select(zn, mx, x);
            let xs = e.select(xn, z, mz);
            pick(e, zs, x, xs)
        }
        FloatOp::CubeT => {
            let yt = e.select(yn, mz, z);
            pick(e, my, yt, my)
        }
        _ => {
            let face = |e: &mut Emitter, neg: V, a: f32, b: f32| {
                let (a, b) = (e.f32c(a), e.f32c(b));
                e.select(neg, b, a)
            };
            let (fz, fy, fx) = (face(e, zn, 4.0, 5.0), face(e, yn, 2.0, 3.0), face(e, xn, 0.0, 1.0));
            pick(e, fz, fy, fx)
        }
    }
}

pub fn wide(e: &mut Emitter, v: Value, op: Float64Op) -> Result<Lowered, Error> {
    e.features.doubles = true;
    let a = e.args(v)?;
    let f64 = e.t.f64;
    let make = |e: &mut Emitter, lo: V, hi: V| e.op(ops::MAKE_DOUBLE, Some(f64), f64, &[e.t.i32, e.t.i32], &[lo, hi]);
    Ok(match op {
        Float64Op::Add => {
            let x = make(e, a[0], a[1]);
            let y = make(e, a[2], a[3]);
            let s = e.bin(BinOp::Add, x, y);
            let parts = e.op(ops::SPLIT_DOUBLE, Some(f64), e.t.split_double, &[f64], &[s]);
            Lowered::Many(vec![e.extract(parts, 0), e.extract(parts, 1)])
        }
        Float64Op::ToF32 => {
            let x = make(e, a[0], a[1]);
            let r = e.cast(CastOp::FpTrunc, x, e.t.f32);
            Lowered::One(e.to_bits(r))
        }
    })
}
