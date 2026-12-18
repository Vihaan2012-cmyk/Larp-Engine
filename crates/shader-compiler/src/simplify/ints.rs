use super::rewrite::Rewriter;
use crate::ir::{IntOp, Value};

/// Integer folding and identities; every rewrite is exact.
pub fn rule(rw: &mut Rewriter, v: Value, op: IntOp) -> Option<Value> {
    let args = rw.args(v);
    let mut consts = [None; 4];
    for (slot, &a) in consts.iter_mut().zip(args.iter()) {
        *slot = rw.as_const(a).or_else(|| rw.as_bool(a).map(u32::from));
    }
    let consts = &consts[..args.len().min(4)];
    if consts.iter().all(Option::is_some) {
        let mut c = [0u32; 4];
        consts.iter().enumerate().for_each(|(i, k)| c[i] = k.unwrap());
        let r = evaluate(op, &c[..consts.len()]);
        return Some(if matches!(op, IntOp::CarryOut | IntOp::BorrowOut) { rw.boolean(r != 0) } else { rw.constant(r) });
    }
    identity(rw, op, &args, consts)
}

fn identity(rw: &mut Rewriter, op: IntOp, a: &[Value], c: &[Option<u32>]) -> Option<Value> {
    use IntOp::*;
    let (x, y) = (a[0], a.get(1).copied());
    let (cx, cy) = (c[0], c.get(1).copied().flatten());
    let either = |k: u32| cx == Some(k) || cy == Some(k);
    let other = |k: u32| if cy == Some(k) { Some(x) } else if cx == Some(k) { y } else { None };
    match op {
        Add | Or | Xor if either(0) => other(0),
        Sub if cy == Some(0) => Some(x),
        Shl | ShrU | ShrS if cy.is_some_and(|k| k & 31 == 0) => Some(x),
        Mul if either(1) => other(1),
        Mul | And if either(0) => Some(rw.constant(0)),
        And if either(u32::MAX) => other(u32::MAX),
        Or if either(u32::MAX) => Some(rw.constant(u32::MAX)),
        And | Or | MinU | MinI | MaxU | MaxI if Some(x) == y => Some(x),
        Xor | Sub if Some(x) == y => Some(rw.constant(0)),
        Xor => cancel(rw, x, y?).or_else(|| cancel(rw, y?, x)),
        Not if matches!(rw.op(x), crate::ir::Op::Int(Not)) => Some(rw.arg(x, 0)),
        AddCarry | SubBorrow if rw.as_bool(a[2]) == Some(false) => Some(rw.int(if op == AddCarry { Add } else { Sub }, &[x, y?])),
        CarryOut if rw.as_bool(a[2]) == Some(false) && either(0) => Some(rw.boolean(false)),
        BorrowOut if rw.as_bool(a[2]) == Some(false) && cy == Some(0) => Some(rw.boolean(false)),
        BfeU if cy.is_some_and(|o| o & 31 == 0) && c[2].is_some_and(|w| w >= 32) => Some(x),
        _ => None,
    }
}

/// The value an integer operation computes, booleans given as 0 or 1.
pub fn evaluate(op: IntOp, a: &[u32]) -> u32 {
    use IntOp::*;
    let (x, y, z) = (a[0], a.get(1).copied().unwrap_or(0), a.get(2).copied().unwrap_or(0));
    let signed = |v: u32| v as i32;
    match op {
        Add => x.wrapping_add(y),
        Sub => x.wrapping_sub(y),
        AddCarry => x.wrapping_add(y).wrapping_add(z),
        CarryOut => ((x as u64 + y as u64 + z as u64) >> 32) as u32,
        SubBorrow => x.wrapping_sub(y).wrapping_sub(z),
        BorrowOut => (y as u64 + z as u64 > x as u64) as u32,
        Mul => x.wrapping_mul(y),
        MulHiU => ((x as u64 * y as u64) >> 32) as u32,
        MulHiI => ((signed(x) as i64 * signed(y) as i64) >> 32) as u32,
        MulU24 => (x & 0xff_ffff).wrapping_mul(y & 0xff_ffff),
        MulI24 => (sign_extend(x, 24) as i32).wrapping_mul(sign_extend(y, 24) as i32) as u32,
        And => x & y,
        Or => x | y,
        Xor => x ^ y,
        Not => !x,
        Shl => x << (y & 31),
        ShrU => x >> (y & 31),
        ShrS => (signed(x) >> (y & 31)) as u32,
        MinU => x.min(y),
        MinI => signed(x).min(signed(y)) as u32,
        MaxU => x.max(y),
        MaxI => signed(x).max(signed(y)) as u32,
        Med3U => x.min(y).max(x.max(y).min(z)),
        Med3I => {
            let (x, y, z) = (signed(x), signed(y), signed(z));
            x.min(y).max(x.max(y).min(z)) as u32
        }
        BfeU => field(x, y, z),
        BfeI => {
            let (offset, width) = (y & 31, z);
            match width {
                0 => 0,
                32.. => (signed(x) >> offset) as u32,
                _ => sign_extend(x >> offset, width),
            }
        }
        Bfi => (y & x) | (z & !x),
        Bfm => (((1u64 << (x & 31)) - 1) as u32) << (y & 31),
        Reverse => x.reverse_bits(),
        CountOnes => x.count_ones(),
        LeadingZeros => if x == 0 { u32::MAX } else { x.leading_zeros() },
        TrailingZeros => if x == 0 { u32::MAX } else { x.trailing_zeros() },
        LeadingSignBits => {
            let differs = if signed(x) < 0 { !x } else { x };
            if differs == 0 { u32::MAX } else { differs.leading_zeros() }
        }
        BytePermute => (0..4).map(|i| permute_byte(x, y, z >> (8 * i) & 0xff) << (8 * i)).fold(0, |acc, b| acc | b),
    }
}

fn field(value: u32, offset: u32, width: u32) -> u32 {
    let shifted = value >> (offset & 31);
    match width {
        0 => 0,
        32.. => shifted,
        _ => shifted & ((1 << width) - 1),
    }
}

fn sign_extend(value: u32, bits: u32) -> u32 {
    (((value << (32 - bits)) as i32) >> (32 - bits)) as u32
}

fn permute_byte(high: u32, low: u32, selector: u32) -> u32 {
    let bytes = (high as u64) << 32 | low as u64;
    let sign_of = |word: u32, bit: u32| if word >> bit & 1 == 1 { 0xff } else { 0 };
    match selector {
        0..=7 => (bytes >> (8 * selector)) as u32 & 0xff,
        8 => sign_of(low, 15),
        9 => sign_of(low, 31),
        10 => sign_of(high, 15),
        11 => sign_of(high, 31),
        12 => 0,
        _ => 0xff,
    }
}

/// (p ^ q) ^ q = p: the xor swap idiom.
fn cancel(rw: &Rewriter, pair: Value, other: Value) -> Option<Value> {
    if rw.op(pair) != crate::ir::Op::Int(IntOp::Xor) {
        return None;
    }
    let (p, q) = (rw.arg(pair, 0), rw.arg(pair, 1));
    if q == other {
        Some(p)
    } else if p == other {
        Some(q)
    } else {
        None
    }
}
