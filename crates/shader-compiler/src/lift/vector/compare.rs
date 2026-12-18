use super::super::context::Lifter;
use super::form::Form;
use crate::decoder::Operand;
use crate::ir::{LogicOp, Number, Test};

/// `v_cmp_*` and `v_cmpx_*`: the per-lane result, with inactive lanes false, written to every mask output.
pub fn lift(cx: &mut Lifter, rest: &str, form: &Form, operands: &[Operand], sources: &[&Operand]) -> bool {
    let Some((test, ty)) = rest.rsplit_once('_').and_then(|(t, ty)| Some((test(t)?, number(ty)?))) else { return false };
    let sixteen = matches!(ty, Number::F16 | Number::I16 | Number::U16);
    if (form.op_sel() != 0 && !sixteen) || form.has_output_modifiers() {
        return false;
    }
    let float = ty == Number::F32;
    let args = if sixteen {
        match super::half::compare_sources(cx, form, sources, test, ty) {
            Some(args) => args,
            None => return false,
        }
    } else if matches!(ty, Number::F64 | Number::I64 | Number::U64) {
        if !form.plain() {
            return false;
        }
        let Some(words) = cx.sources(sources) else { return false };
        words.concat()
    } else {
        match form.sources(cx, sources, |i| float && (test != Test::Class || i == 0)) {
            Some(args) => args,
            None => return false,
        }
    };
    let result = cx.compare(test, ty, &args);
    let active = cx.exec();
    let bit = cx.logic(LogicOp::And, &[active, result]);
    for op in operands.iter().filter(|o| o.output) {
        cx.write_mask(op, bit);
    }
    true
}

fn test(name: &str) -> Option<Test> {
    Some(match name {
        "f" => Test::False,
        "lt" => Test::Lt,
        "eq" => Test::Eq,
        "le" => Test::Le,
        "gt" => Test::Gt,
        "lg" | "ne" => Test::Ne,
        "ge" => Test::Ge,
        "o" => Test::Ordered,
        "u" => Test::Unordered,
        "nge" => Test::NotGe,
        "nlg" => Test::NotLg,
        "ngt" => Test::NotGt,
        "nle" => Test::NotLe,
        "neq" => Test::NotEq,
        "nlt" => Test::NotLt,
        "tru" | "t" => Test::True,
        "class" => Test::Class,
        _ => return None,
    })
}

fn number(name: &str) -> Option<Number> {
    Some(match name {
        "f16" => Number::F16,
        "f32" => Number::F32,
        "f64" => Number::F64,
        "i16" => Number::I16,
        "u16" => Number::U16,
        "i32" => Number::I32,
        "u32" => Number::U32,
        "i64" => Number::I64,
        "u64" => Number::U64,
        _ => return None,
    })
}
