use crate::dxil::function::{BinOp, CastOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Compare, Number, Test, Value};

use super::context::Emitter;
use super::Error;

pub fn emit(e: &mut Emitter, v: Value, c: Compare) -> Result<V, Error> {
    let a = e.args(v)?;
    match c.test {
        Test::False => return Ok(e.bool(false)),
        Test::True => return Ok(e.bool(true)),
        Test::Class => return class(e, &a, c.ty),
        _ => {}
    }
    let float = matches!(c.ty, Number::F16 | Number::F32 | Number::F64);
    let (x, y) = operands(e, &a, c.ty);
    let pred = if float { float_pred(c.test) } else { int_pred(c.test, matches!(c.ty, Number::I16 | Number::I32 | Number::I64)) };
    Ok(e.icmp(pred, x, y))
}

fn operands(e: &mut Emitter, a: &[V], ty: Number) -> (V, V) {
    match ty {
        Number::F32 => (e.to_float(a[0]), e.to_float(a[1])),
        Number::F16 => {
            let f32 = e.t.f32;
            let i32 = e.t.i32;
            let x = e.op(ops::LEGACY_F16_TO_F32, None, f32, &[i32], &[a[0]]);
            let y = e.op(ops::LEGACY_F16_TO_F32, None, f32, &[i32], &[a[1]]);
            (x, y)
        }
        Number::F64 => {
            e.features.doubles = true;
            (double(e, a[0], a[1]), double(e, a[2], a[3]))
        }
        Number::I16 => (sext16(e, a[0]), sext16(e, a[1])),
        Number::U16 => (e.and_c(a[0], 0xFFFF), e.and_c(a[1], 0xFFFF)),
        Number::I32 | Number::U32 => (a[0], a[1]),
        Number::I64 | Number::U64 => (long(e, a[0], a[1]), long(e, a[2], a[3])),
    }
}

fn sext16(e: &mut Emitter, x: V) -> V {
    let up = e.shl_c(x, 16);
    let k = e.u32(16);
    e.bin(BinOp::AShr, up, k)
}

pub fn double(e: &mut Emitter, lo: V, hi: V) -> V {
    let f64 = e.t.f64;
    let i32 = e.t.i32;
    e.op(ops::MAKE_DOUBLE, Some(f64), f64, &[i32, i32], &[lo, hi])
}

pub fn long(e: &mut Emitter, lo: V, hi: V) -> V {
    e.features.int64 = true;
    let i64 = e.t.i64;
    let l = e.cast(CastOp::ZExt, lo, i64);
    let h = e.cast(CastOp::ZExt, hi, i64);
    let k = e.b.module.int(i64, 32);
    let h = e.bin(BinOp::Shl, h, k);
    e.bin(BinOp::Or, h, l)
}

fn float_pred(t: Test) -> Pred {
    match t {
        Test::Lt => Pred::FOlt,
        Test::Eq => Pred::FOeq,
        Test::Le => Pred::FOle,
        Test::Gt => Pred::FOgt,
        Test::Ne => Pred::FOne,
        Test::Ge => Pred::FOge,
        Test::Ordered => Pred::FOrd,
        Test::Unordered => Pred::FUno,
        Test::NotGe => Pred::FUlt,
        Test::NotLg => Pred::FUeq,
        Test::NotGt => Pred::FUle,
        Test::NotLe => Pred::FUgt,
        Test::NotEq => Pred::FUne,
        Test::NotLt => Pred::FUge,
        Test::False => Pred::FFalse,
        Test::True | Test::Class => Pred::FTrue,
    }
}

fn int_pred(t: Test, signed: bool) -> Pred {
    match (t, signed) {
        (Test::Lt, true) => Pred::Slt,
        (Test::Lt, false) => Pred::Ult,
        (Test::Le, true) => Pred::Sle,
        (Test::Le, false) => Pred::Ule,
        (Test::Gt, true) => Pred::Sgt,
        (Test::Gt, false) => Pred::Ugt,
        (Test::Ge, true) => Pred::Sge,
        (Test::Ge, false) => Pred::Uge,
        (Test::Eq, _) => Pred::Eq,
        _ => Pred::Ne,
    }
}

/// Whether the value's class (signalling NaN, quiet NaN, -inf, -normal, -denormal, -0, +0, +denormal,
/// +normal, +inf: bits 0-9 of the mask) is in the mask.
fn class(e: &mut Emitter, a: &[V], ty: Number) -> Result<V, Error> {
    let (bits, mask) = match ty {
        Number::F32 => (vec![a[0]], a[1]),
        Number::F16 => (vec![e.and_c(a[0], 0xFFFF)], a[1]),
        Number::F64 => (vec![a[0], a[1]], a[2]),
        _ => return Err(Error::unsupported("class test of an integer")),
    };
    let (sign_bit, exp_bits, man_bits) = match ty {
        Number::F16 => (15, 5, 10),
        Number::F64 => (31, 11, 20),
        _ => (31, 8, 23),
    };
    let top = *bits.last().unwrap();
    let sign = e.lshr_c(top, sign_bit);
    let sign = e.and_c(sign, 1);
    let exponent = e.lshr_c(top, man_bits);
    let exponent = e.and_c(exponent, (1 << exp_bits) - 1);
    let mantissa_top = e.and_c(top, (1 << man_bits) - 1);
    let mantissa = if bits.len() == 2 { e.or(mantissa_top, bits[0]) } else { mantissa_top };
    let quiet_bit = e.lshr_c(mantissa_top, man_bits - 1);
    let quiet = e.and_c(quiet_bit, 1);

    let zero = e.u32(0);
    let max = e.u32((1 << exp_bits) - 1);
    let exp_max = e.icmp(Pred::Eq, exponent, max);
    let exp_zero = e.icmp(Pred::Eq, exponent, zero);
    let man_zero = e.icmp(Pred::Eq, mantissa, zero);

    let (n6, n7, n8, n9, n11) = (e.u32(6), e.u32(7), e.u32(8), e.u32(9), e.u32(11));
    let finite_class = {
        let denorm_or_zero = e.select(man_zero, n6, n7);
        e.select(exp_zero, denorm_or_zero, n8)
    };
    let positive = {
        let special = e.select(man_zero, n9, zero);
        e.select(exp_max, special, finite_class)
    };
    let negative = e.bin(BinOp::Sub, n11, positive);
    let is_negative = e.icmp(Pred::Ne, sign, zero);
    let index = e.select(is_negative, negative, positive);
    let nan = {
        let not_inf = e.not(man_zero);
        e.and(exp_max, not_inf)
    };
    let is_quiet = e.icmp(Pred::Ne, quiet, zero);
    let one = e.u32(1);
    let nan_index = e.select(is_quiet, one, zero);
    let index = e.select(nan, nan_index, index);
    let bit = e.lshr(mask, index);
    let bit = e.and_c(bit, 1);
    Ok(e.icmp(Pred::Ne, bit, zero))
}
