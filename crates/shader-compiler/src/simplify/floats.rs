use super::rewrite::Rewriter;
use crate::ir::{FloatOp, Op, Value};

/// Float folding where the answer cannot depend on the float mode: inputs and result finite and not
/// denormal. Approximations (rcp, rsq, sqrt, exp, log, sin, cos) are never folded.
pub fn rule(rw: &mut Rewriter, v: Value, op: FloatOp) -> Option<Value> {
    use FloatOp::*;
    let a = rw.args(v);
    let x = a[0];
    match op {
        Neg | Abs => {
            if let Some(c) = rw.as_const(x) {
                return Some(rw.constant(if op == Neg { c ^ 0x8000_0000 } else { c & 0x7fff_ffff }));
            }
            match (op, rw.op(x)) {
                (Neg, Op::Float(Neg)) => Some(rw.arg(x, 0)),
                (Abs, Op::Float(Abs | Neg)) => {
                    let inner = rw.arg(x, 0);
                    Some(rw.emit(Op::Float(Abs), crate::ir::Type::Bits, &[inner]))
                }
                _ => None,
            }
        }
        FromU32 => Some(rw.constant((rw.as_const(x)? as f32).to_bits())),
        FromI32 => Some(rw.constant((rw.as_const(x)? as i32 as f32).to_bits())),
        ToI32 => Some(rw.constant(finite(rw, x)? as i32 as u32)),
        ToU32 => Some(rw.constant(finite(rw, x)? as u32)),
        FromF16 => Some(rw.constant(half_to_f32(rw.as_const(x)? & 0xffff)?.to_bits())),
        Add | Mul | Fma | Mad | Min | Max | Med3 | Floor | Ceil | Trunc | RoundEven | Clamp => {
            let mut f = [0f32; 3];
            for (slot, &x) in f.iter_mut().zip(a.iter()) {
                *slot = finite(rw, x)?;
            }
            let f = &f[..a.len().min(3)];
            if matches!(op, Min | Max | Med3) && f.iter().any(|v| *v == 0.0) {
                return None;
            }
            let r = match op {
                Add => f[0] + f[1],
                Mul => f[0] * f[1],
                Fma => f[0].mul_add(f[1], f[2]),
                Mad => f[0] * f[1] + f[2],
                Min => f[0].min(f[1]),
                Max => f[0].max(f[1]),
                Med3 => f[0].min(f[1]).max(f[0].max(f[1]).min(f[2])),
                Floor => f[0].floor(),
                Ceil => f[0].ceil(),
                Trunc => f[0].trunc(),
                RoundEven => f[0].round_ties_even(),
                _ => f[0].clamp(0.0, 1.0),
            };
            (r.is_finite() && !is_denormal(r.to_bits())).then(|| rw.constant(r.to_bits()))
        }
        _ => None,
    }
}

/// A constant f32 that is not denormal (any denormal mode reads it the same).
pub fn exact_f32(rw: &Rewriter, v: Value) -> Option<f32> {
    let bits = rw.as_const(v)?;
    (!is_denormal(bits)).then(|| f32::from_bits(bits))
}

fn finite(rw: &Rewriter, v: Value) -> Option<f32> {
    exact_f32(rw, v).filter(|f| f.is_finite())
}

pub fn ordered(p: f32, q: f32) -> bool {
    !p.is_nan() && !q.is_nan()
}

fn is_denormal(bits: u32) -> bool {
    bits & 0x7f80_0000 == 0 && bits & 0x007f_ffff != 0
}

/// A normal (or zero, or infinite) f16 as f32; denormals and NaN are left alone.
fn half_to_f32(h: u32) -> Option<f32> {
    let (sign, exponent, mantissa) = (h >> 15, h >> 10 & 0x1f, h & 0x3ff);
    let bits = match exponent {
        0 if mantissa == 0 => sign << 31,
        0 => return None,
        31 if mantissa == 0 => sign << 31 | 0x7f80_0000,
        31 => return None,
        e => sign << 31 | (e + 127 - 15) << 23 | mantissa << 13,
    };
    Some(f32::from_bits(bits))
}
