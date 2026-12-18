use super::context::Lifter;
use super::wide;
use crate::decoder::spec::Family;
use crate::decoder::{EXEC, Inst, Operand, Value as Reg};
use super::registers::{SCC, Var};
use crate::ir::{Input, IntOp, Number, Op, Test, Type, Value};

/// Scalar ALU instructions: values the same in every lane, so each lane computes them itself.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    if !matches!(inst.family, Family::Sop1 | Family::Sop2 | Family::Sopc | Family::Sopk) {
        return false;
    }
    let program = cx.program;
    let operands = program.operands(inst);
    let dst = operands.iter().find(|o| o.output && !o.implicit);
    let srcs: Vec<&Operand> = operands.iter().filter(|o| !o.output && !o.implicit).collect();
    let name = inst.name();

    if name == "s_movk_i32" {
        let Some(Reg::Immediate(raw)) = srcs.first().map(|o| o.value) else { return false };
        let v = cx.constant(raw as u16 as i16 as i32 as u32);
        cx.put(dst, &[v]);
        return true;
    }
    if name == "s_getpc_b64" {
        let base = cx.f.add_input(Op::Input(Input::CodeBase), Type::Bits);
        let high = cx.f.add_input(Op::Input(Input::CodeBaseHigh), Type::Bits);
        let next = cx.constant(inst.pc + inst.bytes());
        let lo = cx.int(IntOp::Add, &[base, next]);
        cx.put(dst, &[lo, high]);
        return true;
    }
    if let Some(done) = immediate_form(cx, name, dst, operands) {
        return done;
    }
    let Some(w) = cx.sources(&srcs) else { return false };

    if let Some(kind) = exec_update(name) {
        return lift_exec_update(cx, kind, dst, &w);
    }
    if let Some(kind) = name.strip_prefix("s_").and_then(|n| n.strip_suffix("_b32").or_else(|| n.strip_suffix("_b64")))
        && let Some(result) = bitwise_words(cx, kind, &w)
    {
        let scc = cx.nonzero(&result);
        cx.put(dst, &result);
        cx.set(SCC, scc);
        return true;
    }
    if let Some((test, ty)) = name.strip_prefix("s_cmp_").and_then(compare) {
        let args: Vec<Value> = w.iter().flatten().copied().collect();
        let scc = if ty == Number::U64 { compare_u64(cx, test, &args) } else { cx.compare(test, ty, &args) };
        cx.set(SCC, scc);
        return true;
    }
    arithmetic(cx, name, dst, &w)
}

/// SOPK: the destination register is also the first source; the second is a 16-bit immediate.
fn immediate_form(cx: &mut Lifter, name: &str, dst: Option<&Operand>, operands: &[Operand]) -> Option<bool> {
    let rest = name.strip_prefix("s_")?;
    if !(rest.starts_with("addk_") || rest.starts_with("mulk_") || rest.starts_with("cmpk_") || rest == "cmovk_i32") {
        return None;
    }
    let register = operands.iter().find(|o| matches!(o.kind, crate::decoder::spec::OperandKind::Sdst))?;
    let Reg::Immediate(raw) = operands.iter().find(|o| matches!(o.value, Reg::Immediate(_)))?.value else { return Some(false) };
    let current = cx.read(register, 0)?;
    let signed = rest.ends_with("i32");
    let immediate = cx.constant(if signed { raw as u16 as i16 as i32 as u32 } else { raw & 0xffff });
    match rest {
        "addk_i32" => {
            let r = cx.int(IntOp::Add, &[current, immediate]);
            let overflow = signed_overflow(cx, true, current, immediate, r);
            cx.put(dst, &[r]);
            cx.set(SCC, overflow);
        }
        "mulk_i32" => {
            let r = cx.int(IntOp::Mul, &[current, immediate]);
            cx.put(dst, &[r]);
        }
        "cmovk_i32" => {
            let scc = cx.get(SCC);
            let r = cx.select(scc, immediate, current);
            cx.put(dst, &[r]);
        }
        _ => {
            let (test, ty) = compare(rest.strip_prefix("cmpk_")?)?;
            let scc = cx.compare(test, ty, &[current, immediate]);
            cx.set(SCC, scc);
        }
    }
    Some(true)
}

fn arithmetic(cx: &mut Lifter, name: &str, dst: Option<&Operand>, w: &[Vec<Value>]) -> bool {
    let a = |i: usize| w[i][0];
    let (result, scc): (Vec<Value>, Option<Value>) = match name {
        "s_absdiff_i32" => {
            let difference = cx.int(IntOp::Sub, &[a(0), a(1)]);
            let zero = cx.constant(0);
            let negative = cx.compare(Test::Lt, Number::I32, &[difference, zero]);
            let negated = cx.int(IntOp::Sub, &[zero, difference]);
            let r = cx.select(negative, negated, difference);
            (vec![r], Some(cx.nonzero(&[r])))
        }
        "s_bitreplicate_b64_b32" => {
            let sixteen = cx.constant(16);
            let high = cx.int(IntOp::ShrU, &[a(0), sixteen]);
            (vec![replicate_bits(cx, a(0)), replicate_bits(cx, high)], None)
        }
        "s_flbit_i32_b64" => {
            let (lo, hi) = (w[0][0], w[0][1]);
            let (thirty_two, none) = (cx.constant(32), cx.constant(u32::MAX));
            let (high_set, low_set) = (cx.nonzero(&[hi]), cx.nonzero(&[lo]));
            let (high_count, low_count) = (cx.int(IntOp::LeadingZeros, &[hi]), cx.int(IntOp::LeadingZeros, &[lo]));
            let low_count = cx.int(IntOp::Add, &[low_count, thirty_two]);
            let low = cx.select(low_set, low_count, none);
            (vec![cx.select(high_set, high_count, low)], None)
        }
        "s_brev_b64" => (vec![cx.int(IntOp::Reverse, &[w[0][1]]), cx.int(IntOp::Reverse, &[w[0][0]])], None),
        "s_bitcmp0_b32" | "s_bitcmp1_b32" | "s_bitcmp0_b64" | "s_bitcmp1_b64" => {
            let bit = bit_of(cx, &w[0], a(1));
            let zero = cx.constant(0);
            let test = if name.starts_with("s_bitcmp1") { Test::Ne } else { Test::Eq };
            (vec![], Some(cx.compare(test, Number::U32, &[bit, zero])))
        }
        "s_bitset0_b32" | "s_bitset1_b32" | "s_bitset0_b64" | "s_bitset1_b64" => {
            let Some(dst) = dst else { return false };
            let old: Option<Vec<Value>> = (0..dst.dwords as usize).map(|k| cx.read(dst, k)).collect();
            let Some(old) = old else { return false };
            (set_bit(cx, &old, a(0), name.starts_with("s_bitset1")), None)
        }
        "s_wqm_b32" | "s_wqm_b64" => {
            let r = whole_quads(cx, &w[0]);
            let scc = cx.nonzero(&r);
            (r, Some(scc))
        }
        "s_lshl_b64" | "s_lshr_b64" | "s_ashr_i64" => {
            let shift = match name {
                "s_lshl_b64" => wide::Shift::Left,
                "s_lshr_b64" => wide::Shift::Right,
                _ => wide::Shift::RightArithmetic,
            };
            let (lo, hi) = wide::shift(cx, shift, (w[0][0], w[0][1]), a(1));
            let scc = cx.nonzero(&[lo, hi]);
            (vec![lo, hi], Some(scc))
        }
        "s_bfm_b64" => {
            let (thirty_two, zero, all, sixty_three) = (cx.constant(32), cx.constant(0), cx.constant(u32::MAX), cx.constant(63));
            let width = cx.int(IntOp::And, &[a(0), sixty_three]);
            let ones = cx.int(IntOp::Bfm, &[width, zero]);
            let big = cx.compare(Test::Ge, Number::U32, &[width, thirty_two]);
            let mask = (cx.select(big, all, ones), cx.select(big, ones, zero));
            let (lo, hi) = wide::shift(cx, wide::Shift::Left, mask, a(1));
            (vec![lo, hi], None)
        }
        "s_mov_b32" | "s_mov_b64" => (w[0].clone(), None),
        "s_cmov_b32" | "s_cmov_b64" => {
            let scc = cx.get(SCC);
            let old: Vec<Value> = (0..w[0].len()).map(|k| dst.and_then(|d| cx.read(d, k)).unwrap()).collect();
            ((0..w[0].len()).map(|k| cx.select(scc, w[0][k], old[k])).collect(), None)
        }
        "s_cselect_b32" | "s_cselect_b64" => {
            let scc = cx.get(SCC);
            ((0..w[0].len()).map(|k| cx.select(scc, w[0][k], w[1][k])).collect(), None)
        }
        "s_add_u32" => {
            let no = cx.boolean(false);
            (vec![cx.int(IntOp::Add, &[a(0), a(1)])], Some(cx.add(Op::Int(IntOp::CarryOut), Type::Bool, &[a(0), a(1), no])))
        }
        "s_addc_u32" => {
            let carry = cx.get(SCC);
            (vec![cx.int(IntOp::AddCarry, &[a(0), a(1), carry])], Some(cx.add(Op::Int(IntOp::CarryOut), Type::Bool, &[a(0), a(1), carry])))
        }
        "s_sub_u32" => {
            let no = cx.boolean(false);
            (vec![cx.int(IntOp::Sub, &[a(0), a(1)])], Some(cx.add(Op::Int(IntOp::BorrowOut), Type::Bool, &[a(0), a(1), no])))
        }
        "s_subb_u32" => {
            let borrow = cx.get(SCC);
            (vec![cx.int(IntOp::SubBorrow, &[a(0), a(1), borrow])], Some(cx.add(Op::Int(IntOp::BorrowOut), Type::Bool, &[a(0), a(1), borrow])))
        }
        "s_add_i32" | "s_sub_i32" => {
            let add = name == "s_add_i32";
            let r = cx.int(if add { IntOp::Add } else { IntOp::Sub }, &[a(0), a(1)]);
            (vec![r], Some(signed_overflow(cx, add, a(0), a(1), r)))
        }
        "s_lshl_b32" | "s_lshr_b32" | "s_ashr_i32" => {
            let op = match name {
                "s_lshl_b32" => IntOp::Shl,
                "s_lshr_b32" => IntOp::ShrU,
                _ => IntOp::ShrS,
            };
            let r = cx.int(op, &[a(0), a(1)]);
            (vec![r], Some(cx.nonzero(&[r])))
        }
        "s_mul_i32" => (vec![cx.int(IntOp::Mul, &[a(0), a(1)])], None),
        "s_mul_hi_u32" => (vec![cx.int(IntOp::MulHiU, &[a(0), a(1)])], None),
        "s_mul_hi_i32" => (vec![cx.int(IntOp::MulHiI, &[a(0), a(1)])], None),
        "s_min_i32" | "s_min_u32" | "s_max_i32" | "s_max_u32" => {
            let signed = name.ends_with("i32");
            let (op, test) = match (name.starts_with("s_min"), signed) {
                (true, true) => (IntOp::MinI, Test::Lt),
                (true, false) => (IntOp::MinU, Test::Lt),
                (false, true) => (IntOp::MaxI, Test::Gt),
                (false, false) => (IntOp::MaxU, Test::Gt),
            };
            let ty = if signed { Number::I32 } else { Number::U32 };
            (vec![cx.int(op, &[a(0), a(1)])], Some(cx.compare(test, ty, &[a(0), a(1)])))
        }
        "s_bfe_u32" | "s_bfe_i32" => {
            let (thirty_one, sixteen, width_mask) = (cx.constant(31), cx.constant(16), cx.constant(0x7f));
            let offset = cx.int(IntOp::And, &[a(1), thirty_one]);
            let shifted = cx.int(IntOp::ShrU, &[a(1), sixteen]);
            let width = cx.int(IntOp::And, &[shifted, width_mask]);
            let op = if name.ends_with("u32") { IntOp::BfeU } else { IntOp::BfeI };
            let r = cx.int(op, &[a(0), offset, width]);
            (vec![r], Some(cx.nonzero(&[r])))
        }
        "s_bfm_b32" => (vec![cx.int(IntOp::Bfm, &[a(0), a(1)])], None),
        "s_brev_b32" => (vec![cx.int(IntOp::Reverse, &[a(0)])], None),
        "s_bcnt1_i32_b32" | "s_bcnt1_i32_b64" => {
            let counts: Vec<Value> = w[0].iter().map(|&d| cx.int(IntOp::CountOnes, &[d])).collect();
            let r = counts.into_iter().reduce(|x, y| cx.int(IntOp::Add, &[x, y])).unwrap();
            (vec![r], Some(cx.nonzero(&[r])))
        }
        "s_ff1_i32_b32" => (vec![cx.int(IntOp::TrailingZeros, &[a(0)])], None),
        "s_ff1_i32_b64" => {
            let (lo, hi) = (w[0][0], w[0][1]);
            let (low_set, low_index) = (cx.nonzero(&[lo]), cx.int(IntOp::TrailingZeros, &[lo]));
            let (high_set, high_index) = (cx.nonzero(&[hi]), cx.int(IntOp::TrailingZeros, &[hi]));
            let (thirty_two, none) = (cx.constant(32), cx.constant(u32::MAX));
            let high_index = cx.int(IntOp::Add, &[high_index, thirty_two]);
            let high = cx.select(high_set, high_index, none);
            (vec![cx.select(low_set, low_index, high)], None)
        }
        "s_flbit_i32_b32" => (vec![cx.int(IntOp::LeadingZeros, &[a(0)])], None),
        "s_flbit_i32" => (vec![cx.int(IntOp::LeadingSignBits, &[a(0)])], None),
        "s_sext_i32_i8" | "s_sext_i32_i16" => {
            let (zero, width) = (cx.constant(0), cx.constant(if name.ends_with("i8") { 8 } else { 16 }));
            (vec![cx.int(IntOp::BfeI, &[a(0), zero, width])], None)
        }
        "s_abs_i32" => {
            let zero = cx.constant(0);
            let negative = cx.compare(Test::Lt, Number::I32, &[a(0), zero]);
            let negated = cx.int(IntOp::Sub, &[zero, a(0)]);
            let r = cx.select(negative, negated, a(0));
            (vec![r], Some(cx.nonzero(&[r])))
        }
        "s_pack_ll_b32_b16" | "s_pack_lh_b32_b16" | "s_pack_hh_b32_b16" => (vec![pack(cx, &name[7..9], a(0), a(1))], None),
        _ if name.starts_with("s_lshl") && name.ends_with("_add_u32") => {
            let Some(n) = name[6..7].parse::<u32>().ok() else { return false };
            let amount = cx.constant(n);
            let shifted = cx.int(IntOp::Shl, &[a(0), amount]);
            let r = cx.int(IntOp::Add, &[shifted, a(1)]);
            let no = cx.boolean(false);
            let carry = cx.add(Op::Int(IntOp::CarryOut), Type::Bool, &[shifted, a(1), no]);
            let lost_amount = cx.constant(32 - n);
            let lost = cx.int(IntOp::ShrU, &[a(0), lost_amount]);
            let lost = cx.nonzero(&[lost]);
            (vec![r], Some(cx.logic(crate::ir::LogicOp::Or, &[carry, lost])))
        }
        _ => return false,
    };
    cx.put(dst, &result);
    if let Some(scc) = scc {
        cx.set(SCC, scc);
    }
    true
}

fn bitwise_words(cx: &mut Lifter, kind: &str, w: &[Vec<Value>]) -> Option<Vec<Value>> {
    let unary = kind == "not";
    if !unary && w.len() < 2 {
        return None;
    }
    if !matches!(kind, "and" | "or" | "xor" | "andn2" | "orn2" | "nand" | "nor" | "xnor" | "not") {
        return None;
    }
    Some((0..w[0].len()).map(|k| if unary { cx.int(IntOp::Not, &[w[0][k]]) } else { bitwise(cx, kind, w[0][k], w[1][k]) }).collect())
}

pub fn bitwise(cx: &mut Lifter, kind: &str, a: Value, b: Value) -> Value {
    let not = |cx: &mut Lifter, v| cx.int(IntOp::Not, &[v]);
    match kind {
        "and" => cx.int(IntOp::And, &[a, b]),
        "or" => cx.int(IntOp::Or, &[a, b]),
        "xor" => cx.int(IntOp::Xor, &[a, b]),
        "andn2" => {
            let nb = not(cx, b);
            cx.int(IntOp::And, &[a, nb])
        }
        "orn2" => {
            let nb = not(cx, b);
            cx.int(IntOp::Or, &[a, nb])
        }
        "andn1" => {
            let na = not(cx, a);
            cx.int(IntOp::And, &[na, b])
        }
        "orn1" => {
            let na = not(cx, a);
            cx.int(IntOp::Or, &[na, b])
        }
        "nand" => {
            let r = cx.int(IntOp::And, &[a, b]);
            not(cx, r)
        }
        "nor" => {
            let r = cx.int(IntOp::Or, &[a, b]);
            not(cx, r)
        }
        _ => {
            let r = cx.int(IntOp::Xor, &[a, b]);
            not(cx, r)
        }
    }
}

enum ExecUpdate {
    /// The destination receives the old `exec`.
    Save(&'static str),
    /// The destination receives the new `exec`.
    Write(&'static str),
}

fn exec_update(name: &str) -> Option<ExecUpdate> {
    const KINDS: [&str; 10] = ["and", "or", "xor", "andn1", "andn2", "orn1", "orn2", "nand", "nor", "xnor"];
    let rest = name.strip_prefix("s_")?;
    let rest = rest.strip_suffix("_b32").or_else(|| rest.strip_suffix("_b64"))?;
    let (kind, how) = rest.rsplit_once('_')?;
    let kind = KINDS.iter().copied().find(|k| *k == kind)?;
    match how {
        "saveexec" => Some(ExecUpdate::Save(kind)),
        "wrexec" => Some(ExecUpdate::Write(kind)),
        _ => None,
    }
}

fn lift_exec_update(cx: &mut Lifter, update: ExecUpdate, dst: Option<&Operand>, w: &[Vec<Value>]) -> bool {
    let dwords = w[0].len();
    let old: Vec<Value> = (0..dwords).map(|k| cx.get(EXEC as Var + k as Var)).collect();
    let kind = match update {
        ExecUpdate::Save(k) | ExecUpdate::Write(k) => k,
    };
    let new: Vec<Value> = (0..dwords).map(|k| bitwise(cx, kind, w[0][k], old[k])).collect();
    for (k, &v) in new.iter().enumerate() {
        cx.set(EXEC as Var + k as Var, v);
    }
    let scc = cx.nonzero(&new);
    cx.set(SCC, scc);
    match update {
        ExecUpdate::Save(_) => cx.put(dst, &old),
        ExecUpdate::Write(_) => cx.put(dst, &new),
    }
    true
}

fn compare(rest: &str) -> Option<(Test, Number)> {
    let (test, ty) = rest.split_once('_')?;
    let test = match test {
        "eq" => Test::Eq,
        "lg" => Test::Ne,
        "gt" => Test::Gt,
        "ge" => Test::Ge,
        "lt" => Test::Lt,
        "le" => Test::Le,
        _ => return None,
    };
    let ty = match ty {
        "i32" => Number::I32,
        "u32" => Number::U32,
        "u64" => Number::U64,
        _ => return None,
    };
    Some((test, ty))
}

fn compare_u64(cx: &mut Lifter, test: Test, args: &[Value]) -> Value {
    let low = cx.compare(Test::Eq, Number::U32, &[args[0], args[2]]);
    let high = cx.compare(Test::Eq, Number::U32, &[args[1], args[3]]);
    let equal = cx.logic(crate::ir::LogicOp::And, &[low, high]);
    match test {
        Test::Eq => equal,
        _ => cx.logic(crate::ir::LogicOp::Not, &[equal]),
    }
}

fn signed_overflow(cx: &mut Lifter, add: bool, a: Value, b: Value, r: Value) -> Value {
    let sign = cx.constant(0x8000_0000);
    let ab = cx.int(IntOp::Xor, &[a, b]);
    let operands_agree = if add { cx.int(IntOp::Not, &[ab]) } else { ab };
    let ar = cx.int(IntOp::Xor, &[a, r]);
    let both = cx.int(IntOp::And, &[operands_agree, ar]);
    let flag = cx.int(IntOp::And, &[both, sign]);
    cx.nonzero(&[flag])
}

fn pack(cx: &mut Lifter, halves: &str, a: Value, b: Value) -> Value {
    let (low_mask, high_mask, sixteen) = (cx.constant(0xffff), cx.constant(0xffff_0000), cx.constant(16));
    let low = match &halves[..1] {
        "l" => cx.int(IntOp::And, &[a, low_mask]),
        _ => cx.int(IntOp::ShrU, &[a, sixteen]),
    };
    let high = match &halves[1..] {
        "l" => cx.int(IntOp::Shl, &[b, sixteen]),
        _ => cx.int(IntOp::And, &[b, high_mask]),
    };
    cx.int(IntOp::Or, &[low, high])
}

/// The bit `index` names (low six bits for a pair) of a dword or a pair, as 0 or 1.
fn bit_of(cx: &mut Lifter, words: &[Value], index: Value) -> Value {
    let one = cx.constant(1);
    let word = match words {
        [lo, hi] => {
            let thirty_two = cx.constant(32);
            let sixty_three = cx.constant(63);
            let index = cx.int(IntOp::And, &[index, sixty_three]);
            let high = cx.compare(Test::Ge, Number::U32, &[index, thirty_two]);
            cx.select(high, *hi, *lo)
        }
        _ => words[0],
    };
    let shifted = cx.int(IntOp::ShrU, &[word, index]);
    cx.int(IntOp::And, &[shifted, one])
}

fn set_bit(cx: &mut Lifter, words: &[Value], index: Value, value: bool) -> Vec<Value> {
    let one = cx.constant(1);
    let thirty_two = cx.constant(32);
    let mask = cx.int(IntOp::Shl, &[one, index]);
    words
        .iter()
        .enumerate()
        .map(|(k, &w)| {
            let in_word = match words.len() {
                1 => cx.boolean(true),
                _ => {
                    let sixty_three = cx.constant(63);
                    let index = cx.int(IntOp::And, &[index, sixty_three]);
                    let high = cx.compare(Test::Ge, Number::U32, &[index, thirty_two]);
                    if k == 1 { high } else { cx.logic(crate::ir::LogicOp::Not, &[high]) }
                }
            };
            let changed = if value {
                cx.int(IntOp::Or, &[w, mask])
            } else {
                let inverse = cx.int(IntOp::Not, &[mask]);
                cx.int(IntOp::And, &[w, inverse])
            };
            cx.select(in_word, changed, w)
        })
        .collect()
}

/// Whole quad mode: a lane's bit is set if any lane of its quad has it, kept as a ballot.
fn whole_quads(cx: &mut Lifter, words: &[Value]) -> Vec<Value> {
    let lo = words[0];
    let hi = words.get(1).copied().unwrap_or_else(|| cx.constant(0));
    let bit = cx.add(Op::Wave(crate::ir::WaveOp::LaneBit), Type::Bool, &[lo, hi]);
    let quad = cx.add(Op::Wave(crate::ir::WaveOp::QuadAny), Type::Bool, &[bit]);
    let dwords = cx.ballot(quad);
    dwords[..words.len()].to_vec()
}

/// Each of the low 16 bits doubled into two adjacent bits.
fn replicate_bits(cx: &mut Lifter, word: Value) -> Value {
    let mut x = word;
    for (shift, mask) in [(8, 0x00ff_00ff), (4, 0x0f0f_0f0f), (2, 0x3333_3333), (1, 0x5555_5555)] {
        let (shift, mask) = (cx.constant(shift), cx.constant(mask));
        let moved = cx.int(IntOp::Shl, &[x, shift]);
        let spread = cx.int(IntOp::Or, &[x, moved]);
        x = cx.int(IntOp::And, &[spread, mask]);
    }
    let one = cx.constant(1);
    let doubled = cx.int(IntOp::Shl, &[x, one]);
    cx.int(IntOp::Or, &[x, doubled])
}
