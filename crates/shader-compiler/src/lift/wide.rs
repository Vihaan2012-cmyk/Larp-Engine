use super::context::Lifter;
use crate::ir::{IntOp, Number, Op, Test, Type, Value};

/// 64-bit arithmetic on (low, high) dword pairs, from 32-bit operations.
pub fn add(cx: &mut Lifter, (lo, hi): (Value, Value), (add_lo, add_hi): (Value, Value)) -> (Value, Value) {
    let no = cx.boolean(false);
    let sum = cx.int(IntOp::Add, &[lo, add_lo]);
    let carry = cx.add(Op::Int(IntOp::CarryOut), Type::Bool, &[lo, add_lo, no]);
    (sum, cx.int(IntOp::AddCarry, &[hi, add_hi, carry]))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shift {
    Left,
    Right,
    RightArithmetic,
}

/// A 64-bit shift by `amount` (its low six bits). 32-bit shifts use the amount's low five bits,
/// so one expression serves both the in-word and the cross-word case of each half.
pub fn shift(cx: &mut Lifter, shift: Shift, (lo, hi): (Value, Value), amount: Value) -> (Value, Value) {
    let (one, thirty_one, thirty_two, sixty_three) = (cx.constant(1), cx.constant(31), cx.constant(32), cx.constant(63));
    let n = cx.int(IntOp::And, &[amount, sixty_three]);
    let small = cx.compare(Test::Lt, Number::U32, &[n, thirty_two]);
    let back = cx.int(IntOp::Sub, &[thirty_one, n]);
    match shift {
        Shift::Left => {
            let lo_shifted = cx.int(IntOp::Shl, &[lo, n]);
            let hi_shifted = cx.int(IntOp::Shl, &[hi, n]);
            let lo_half = cx.int(IntOp::ShrU, &[lo, one]);
            let carried = cx.int(IntOp::ShrU, &[lo_half, back]);
            let hi_small = cx.int(IntOp::Or, &[hi_shifted, carried]);
            let zero = cx.constant(0);
            (cx.select(small, lo_shifted, zero), cx.select(small, hi_small, lo_shifted))
        }
        Shift::Right | Shift::RightArithmetic => {
            let op = if shift == Shift::Right { IntOp::ShrU } else { IntOp::ShrS };
            let hi_shifted = cx.int(op, &[hi, n]);
            let lo_shifted = cx.int(IntOp::ShrU, &[lo, n]);
            let hi_double = cx.int(IntOp::Shl, &[hi, one]);
            let carried = cx.int(IntOp::Shl, &[hi_double, back]);
            let lo_small = cx.int(IntOp::Or, &[lo_shifted, carried]);
            let fill = if shift == Shift::Right { cx.constant(0) } else { cx.int(IntOp::ShrS, &[hi, thirty_one]) };
            (cx.select(small, lo_small, hi_shifted), cx.select(small, hi_shifted, fill))
        }
    }
}
