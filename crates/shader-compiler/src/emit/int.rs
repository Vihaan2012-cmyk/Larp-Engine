use crate::dxil::function::{BinOp, CastOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{IntOp, Value};

use super::context::Emitter;
use super::Error;

pub fn emit(e: &mut Emitter, v: Value, op: IntOp) -> Result<V, Error> {
    let a = e.args(v)?;
    let i32 = e.t.i32;
    Ok(match op {
        IntOp::Add => e.add(a[0], a[1]),
        IntOp::Sub => e.bin(BinOp::Sub, a[0], a[1]),
        IntOp::Mul => e.bin(BinOp::Mul, a[0], a[1]),
        IntOp::And => e.and(a[0], a[1]),
        IntOp::Or => e.or(a[0], a[1]),
        IntOp::Xor => e.bin(BinOp::Xor, a[0], a[1]),
        IntOp::Not => e.not(a[0]),
        IntOp::Shl => shift(e, BinOp::Shl, a[0], a[1]),
        IntOp::ShrU => shift(e, BinOp::LShr, a[0], a[1]),
        IntOp::ShrS => shift(e, BinOp::AShr, a[0], a[1]),
        IntOp::AddCarry => {
            let sum = e.add(a[0], a[1]);
            let c = e.cast(CastOp::ZExt, a[2], i32);
            e.add(sum, c)
        }
        IntOp::SubBorrow => {
            let diff = e.bin(BinOp::Sub, a[0], a[1]);
            let c = e.cast(CastOp::ZExt, a[2], i32);
            e.bin(BinOp::Sub, diff, c)
        }
        IntOp::CarryOut => {
            let total = wide_sum(e, a[0], a[1], a[2], BinOp::Add);
            let high = wide_high(e, total);
            e.cast(CastOp::Trunc, high, e.t.i1)
        }
        IntOp::BorrowOut => {
            let total = wide_sum(e, a[0], a[1], a[2], BinOp::Sub);
            let top = wide_high(e, total);
            e.cast(CastOp::Trunc, top, e.t.i1)
        }
        IntOp::MulHiU | IntOp::MulHiI => {
            let ext = if op == IntOp::MulHiU { CastOp::ZExt } else { CastOp::SExt };
            e.features.int64 = true;
            let x = e.cast(ext, a[0], e.t.i64);
            let y = e.cast(ext, a[1], e.t.i64);
            let p = e.bin(BinOp::Mul, x, y);
            wide_high(e, p)
        }
        IntOp::MulU24 => {
            let x = e.and_c(a[0], 0xFF_FFFF);
            let y = e.and_c(a[1], 0xFF_FFFF);
            e.bin(BinOp::Mul, x, y)
        }
        IntOp::MulI24 => {
            let x = sext24(e, a[0]);
            let y = sext24(e, a[1]);
            e.bin(BinOp::Mul, x, y)
        }
        IntOp::MinU => e.binary_op(ops::UMIN, i32, a[0], a[1]),
        IntOp::MinI => e.binary_op(ops::IMIN, i32, a[0], a[1]),
        IntOp::MaxU => e.binary_op(ops::UMAX, i32, a[0], a[1]),
        IntOp::MaxI => e.binary_op(ops::IMAX, i32, a[0], a[1]),
        IntOp::Med3U => med3(e, ops::UMIN, ops::UMAX, a[0], a[1], a[2]),
        IntOp::Med3I => med3(e, ops::IMIN, ops::IMAX, a[0], a[1], a[2]),
        IntOp::BfeU => bfe(e, a[0], a[1], a[2], false),
        IntOp::BfeI => bfe(e, a[0], a[1], a[2], true),
        IntOp::Bfi => {
            let keep = e.and(a[1], a[0]);
            let inverse = e.not(a[0]);
            let base = e.and(a[2], inverse);
            e.or(keep, base)
        }
        IntOp::Bfm => {
            let w = e.and_c(a[0], 31);
            let o = e.and_c(a[1], 31);
            let one = e.u32(1);
            let bit = e.shl(one, w);
            let mask = e.add_c(bit, u32::MAX);
            e.shl(mask, o)
        }
        IntOp::Reverse => e.unary(ops::BFREV, i32, a[0]),
        IntOp::CountOnes => e.op(ops::COUNTBITS, Some(i32), i32, &[i32], &[a[0]]),
        IntOp::LeadingZeros => e.op(ops::FIRSTBIT_HI, Some(i32), i32, &[i32], &[a[0]]),
        IntOp::TrailingZeros => e.op(ops::FIRSTBIT_LO, Some(i32), i32, &[i32], &[a[0]]),
        IntOp::LeadingSignBits => e.op(ops::FIRSTBIT_SHI, Some(i32), i32, &[i32], &[a[0]]),
        IntOp::BytePermute => byte_permute(e, a[0], a[1], a[2]),
    })
}

/// Shift amounts use their low five bits.
fn shift(e: &mut Emitter, op: BinOp, x: V, by: V) -> V {
    let by = match e.constant_of(by) {
        Some(c) => e.u32(c as u32 & 31),
        None => e.and_c(by, 31),
    };
    e.bin(op, x, by)
}

fn wide_sum(e: &mut Emitter, a: V, b: V, carry: V, op: BinOp) -> V {
    e.features.int64 = true;
    let i64 = e.t.i64;
    let x = e.cast(CastOp::ZExt, a, i64);
    let y = e.cast(CastOp::ZExt, b, i64);
    let c = e.cast(CastOp::ZExt, carry, i64);
    let s = e.bin(op, x, y);
    e.bin(op, s, c)
}

fn wide_high(e: &mut Emitter, x: V) -> V {
    let k = e.b.module.int(e.t.i64, 32);
    let h = e.bin(BinOp::LShr, x, k);
    e.cast(CastOp::Trunc, h, e.t.i32)
}

fn sext24(e: &mut Emitter, x: V) -> V {
    let up = e.shl_c(x, 8);
    let k = e.u32(8);
    e.bin(BinOp::AShr, up, k)
}

fn med3(e: &mut Emitter, min: ops::Op, max: ops::Op, a: V, b: V, c: V) -> V {
    let i32 = e.t.i32;
    let lo = e.binary_op(min, i32, a, b);
    let hi = e.binary_op(max, i32, a, b);
    let mid = e.binary_op(min, i32, hi, c);
    e.binary_op(max, i32, lo, mid)
}

/// (value, offset, width): offset uses its low five bits; a width of 32 or more keeps every bit above it.
fn bfe(e: &mut Emitter, value: V, offset: V, width: V, signed: bool) -> V {
    let offset = match e.constant_of(offset) {
        Some(c) => e.u32(c as u32 & 31),
        None => e.and_c(offset, 31),
    };
    let shifted = e.bin(if signed { BinOp::AShr } else { BinOp::LShr }, value, offset);
    if let Some(w) = e.constant_of(width) {
        let w = w as u32;
        return match (w, signed) {
            (0, _) => e.u32(0),
            (32.., _) => shifted,
            (_, false) => e.and_c(shifted, (1u32 << w) - 1),
            (_, true) => {
                let up = e.shl_c(shifted, 32 - w);
                let k = e.u32(32 - w);
                e.bin(BinOp::AShr, up, k)
            }
        };
    }
    let (k32, k0) = (e.u32(32), e.u32(0));
    let w = e.binary_op(ops::UMIN, e.t.i32, width, k32);
    let wide = e.icmp(Pred::Uge, w, k32);
    let zero = e.icmp(Pred::Eq, w, k0);
    let narrowed = if signed {
        let left = e.bin(BinOp::Sub, k32, w);
        let left = e.and_c(left, 31);
        let up = e.shl(shifted, left);
        e.bin(BinOp::AShr, up, left)
    } else {
        let one = e.u32(1);
        let w5 = e.and_c(w, 31);
        let bit = e.shl(one, w5);
        let mask = e.add_c(bit, u32::MAX);
        e.and(shifted, mask)
    };
    let kept = e.select(wide, shifted, narrowed);
    let z = e.u32(0);
    e.select(zero, z, kept)
}

/// Each result byte picked by a selector byte: 0-7 from {a, b} (b low), 8-11 sign bits, 12 zero, 13+ ones.
fn byte_permute(e: &mut Emitter, a: V, b: V, selector: V) -> V {
    if let Some(sel) = e.constant_of(selector) {
        let mut out = e.u32(0);
        for k in 0..4 {
            let s = (sel as u32 >> (8 * k)) & 0xFF;
            let byte = constant_byte(e, a, b, s);
            let placed = e.shl_c(byte, 8 * k);
            out = e.or(out, placed);
        }
        return out;
    }
    e.features.int64 = true;
    let i64 = e.t.i64;
    let hi = e.cast(CastOp::ZExt, a, i64);
    let k = e.b.module.int(i64, 32);
    let hi = e.bin(BinOp::Shl, hi, k);
    let lo = e.cast(CastOp::ZExt, b, i64);
    let both = e.bin(BinOp::Or, hi, lo);
    let mut out = e.u32(0);
    for k in 0..4u32 {
        let s = e.lshr_c(selector, 8 * k);
        let s = e.and_c(s, 0xFF);
        let bits = e.shl_c(s, 3);
        let bits = e.and_c(bits, 63);
        let bits64 = e.cast(CastOp::ZExt, bits, i64);
        let moved = e.bin(BinOp::LShr, both, bits64);
        let byte = e.cast(CastOp::Trunc, moved, e.t.i32);
        let byte = e.and_c(byte, 0xFF);
        let sign = {
            let which = e.and_c(s, 3);
            let pos = e.shl_c(which, 4);
            let pos = e.add_c(pos, 15);
            let pos64 = e.cast(CastOp::ZExt, pos, i64);
            let bit = e.bin(BinOp::LShr, both, pos64);
            let bit = e.cast(CastOp::Trunc, bit, e.t.i32);
            let bit = e.and_c(bit, 1);
            let ff = e.u32(0xFF);
            e.bin(BinOp::Mul, bit, ff)
        };
        let (eight, twelve, thirteen) = (e.u32(8), e.u32(12), e.u32(13));
        let is_data = e.icmp(Pred::Ult, s, eight);
        let is_sign = e.icmp(Pred::Ult, s, twelve);
        let is_zero = e.icmp(Pred::Ult, s, thirteen);
        let ff = e.u32(0xFF);
        let zero = e.u32(0);
        let r = e.select(is_zero, zero, ff);
        let r = e.select(is_sign, sign, r);
        let r = e.select(is_data, byte, r);
        let placed = e.shl_c(r, 8 * k);
        out = e.or(out, placed);
    }
    out
}

fn constant_byte(e: &mut Emitter, a: V, b: V, s: u32) -> V {
    match s {
        0..=3 => {
            let x = e.lshr_c(b, 8 * s);
            e.and_c(x, 0xFF)
        }
        4..=7 => {
            let x = e.lshr_c(a, 8 * (s - 4));
            e.and_c(x, 0xFF)
        }
        8..=11 => {
            let source = if s < 10 { b } else { a };
            let bit = if s % 2 == 0 { 15 } else { 31 };
            let x = e.lshr_c(source, bit);
            let x = e.and_c(x, 1);
            let ff = e.u32(0xFF);
            e.bin(BinOp::Mul, x, ff)
        }
        12 => e.u32(0),
        _ => e.u32(0xFF),
    }
}
