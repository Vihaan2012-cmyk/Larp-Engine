use super::floats::{exact_f32, ordered};
use super::rewrite::Rewriter;
use crate::ir::{Compare, LogicOp, Number, Op, Test, Type, Value};

/// Boolean logic: constants, double negation, a value with itself or its negation.
pub fn logic(rw: &mut Rewriter, v: Value, op: LogicOp) -> Option<Value> {
    let a = rw.args(v);
    let (x, y) = (a[0], a.get(1).copied());
    let (bx, by) = (rw.as_bool(x), y.and_then(|y| rw.as_bool(y)));
    let negation_of = |rw: &Rewriter, p: Value, q: Value| rw.op(p) == Op::Logic(LogicOp::Not) && rw.arg(p, 0) == q;
    match op {
        LogicOp::Not => {
            if let Some(b) = bx {
                return Some(rw.boolean(!b));
            }
            (rw.op(x) == Op::Logic(LogicOp::Not)).then(|| rw.arg(x, 0))
        }
        _ => {
            let y = y?;
            let absorbing = match op {
                LogicOp::And => Some(false),
                LogicOp::Or => Some(true),
                _ => None,
            };
            match (bx, by) {
                (Some(p), Some(q)) => {
                    let r = match op {
                        LogicOp::And => p && q,
                        LogicOp::Or => p || q,
                        _ => p != q,
                    };
                    return Some(rw.boolean(r));
                }
                (Some(c), _) | (_, Some(c)) if Some(c) == absorbing => return Some(rw.boolean(c)),
                (Some(c), _) | (_, Some(c)) => {
                    let other = if bx.is_some() { y } else { x };
                    return Some(match (op, c) {
                        (LogicOp::Xor, true) => rw.logic(LogicOp::Not, &[other]),
                        _ => other,
                    });
                }
                _ => {}
            }
            if x == y {
                return Some(if op == LogicOp::Xor { rw.boolean(false) } else { x });
            }
            if negation_of(rw, x, y) || negation_of(rw, y, x) {
                return Some(rw.boolean(op != LogicOp::And));
            }
            None
        }
    }
}

/// (condition, if true, if false)
pub fn select(rw: &mut Rewriter, v: Value) -> Option<Value> {
    let a = rw.args(v);
    let (c, x, y) = (a[0], a[1], a[2]);
    if let Some(b) = rw.as_bool(c) {
        return Some(if b { x } else { y });
    }
    if x == y {
        return Some(x);
    }
    match (rw.op(x), rw.op(y)) {
        (_, Op::Undef) => return Some(x),
        (Op::Undef, _) => return Some(y),
        _ => {}
    }
    if rw.ty(v) == Type::Bool {
        match (rw.as_bool(x), rw.as_bool(y)) {
            (Some(true), Some(false)) => return Some(c),
            (Some(false), Some(true)) => return Some(rw.logic(LogicOp::Not, &[c])),
            _ => {}
        }
    }
    let same_condition = |rw: &Rewriter, arm: Value, pick: usize| (rw.op(arm) == Op::Select && rw.arg(arm, 0) == c).then(|| rw.arg(arm, pick));
    if let Some(inner) = same_condition(rw, x, 1) {
        let ty = rw.ty(v);
        return Some(rw.emit(Op::Select, ty, &[c, inner, y]));
    }
    if let Some(inner) = same_condition(rw, y, 2) {
        let ty = rw.ty(v);
        return Some(rw.emit(Op::Select, ty, &[c, x, inner]));
    }
    if rw.op(c) == Op::Logic(LogicOp::Not) {
        let inner = rw.arg(c, 0);
        let ty = rw.ty(v);
        return Some(rw.emit(Op::Select, ty, &[inner, y, x]));
    }
    None
}

/// Comparisons: constants, a value with itself (integers), and booleans carried as 1/0 words.
pub fn compare(rw: &mut Rewriter, v: Value, c: Compare) -> Option<Value> {
    let a = rw.args(v);
    if c.test == Test::True || c.test == Test::False {
        return Some(rw.boolean(c.test == Test::True));
    }
    let integer = matches!(c.ty, Number::I32 | Number::U32);
    if integer && a.len() == 2 {
        let (x, y) = (a[0], a[1]);
        if let (Some(p), Some(q)) = (rw.as_const(x), rw.as_const(y)) {
            return Some(rw.boolean(integer_test(c, p, q)?));
        }
        if x == y {
            return Some(rw.boolean(matches!(c.test, Test::Eq | Test::Le | Test::Ge)));
        }
        if let Some(r) = carried_boolean(rw, c.test, x, y).or_else(|| carried_boolean(rw, c.test, y, x)) {
            return Some(r);
        }
    }
    if c.ty == Number::F32 && a.len() == 2 && c.test != Test::Class {
        let (p, q) = (exact_f32(rw, a[0])?, exact_f32(rw, a[1])?);
        return Some(rw.boolean(float_test(c.test, p, q)?));
    }
    None
}

/// `select(c, k1, k2) == k` (or `!=`) where k picks one side: the condition itself or its negation.
fn carried_boolean(rw: &mut Rewriter, test: Test, s: Value, k: Value) -> Option<Value> {
    if rw.op(s) != Op::Select || !matches!(test, Test::Eq | Test::Ne) {
        return None;
    }
    let (cond, yes, no) = (rw.arg(s, 0), rw.as_const(rw.arg(s, 1))?, rw.as_const(rw.arg(s, 2))?);
    let k = rw.as_const(k)?;
    if yes == no || (k != yes && k != no) {
        return None;
    }
    let holds_when_true = (k == yes) == (test == Test::Eq);
    Some(if holds_when_true { cond } else { rw.logic(LogicOp::Not, &[cond]) })
}

fn integer_test(c: Compare, p: u32, q: u32) -> Option<bool> {
    let signed = c.ty == Number::I32;
    let order = if signed { (p as i32).cmp(&(q as i32)) } else { p.cmp(&q) };
    use std::cmp::Ordering::*;
    Some(match c.test {
        Test::Lt => order == Less,
        Test::Le => order != Greater,
        Test::Gt => order == Greater,
        Test::Ge => order != Less,
        Test::Eq => order == Equal,
        Test::Ne => order != Equal,
        _ => return None,
    })
}

fn float_test(test: Test, p: f32, q: f32) -> Option<bool> {
    let ordered = ordered(p, q);
    Some(match test {
        Test::Lt => p < q,
        Test::Le => p <= q,
        Test::Gt => p > q,
        Test::Ge => p >= q,
        Test::Eq => p == q,
        Test::Ne => ordered && p != q,
        Test::Ordered => ordered,
        Test::Unordered => !ordered,
        Test::NotGe => !(p >= q),
        Test::NotLg => !(ordered && p != q),
        Test::NotGt => !(p > q),
        Test::NotLe => !(p <= q),
        Test::NotEq => p != q,
        Test::NotLt => !(p < q),
        _ => return None,
    })
}
