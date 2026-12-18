//! Formatted buffer elements (GFX10 unified buffer formats), decoded and encoded by functions every
//! access shares.

use crate::dxil::function::{BinOp, CastOp, Inst, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;

use super::abi;
use super::context::Emitter;
use super::Error;

/// Per format: four 6-bit component widths (low component first), the kind in bits 24..26
/// (0 unorm, 1 snorm, 2 uscaled, 3 sscaled, 4 uint, 5 sint, 6 float).
pub const TABLE: [u32; 79] = [
    0x4000000, 0x0000008, 0x1000008, 0x2000008, 0x3000008, 0x4000008, 0x5000008, 0x0000010, 0x1000010, 0x2000010,
    0x3000010, 0x4000010, 0x5000010, 0x6000010, 0x0000208, 0x1000208, 0x2000208, 0x3000208, 0x4000208, 0x5000208,
    0x4000020, 0x5000020, 0x6000020, 0x0000410, 0x1000410, 0x2000410, 0x3000410, 0x4000410, 0x5000410, 0x6000410,
    0x000A2CB, 0x100A2CB, 0x200A2CB, 0x300A2CB, 0x400A2CB, 0x500A2CB, 0x600A2CB, 0x000B2CA, 0x100B2CA, 0x200B2CA,
    0x300B2CA, 0x400B2CA, 0x500B2CA, 0x600B2CA, 0x028A282, 0x128A282, 0x228A282, 0x328A282, 0x428A282, 0x528A282,
    0x008A28A, 0x108A28A, 0x208A28A, 0x308A28A, 0x408A28A, 0x508A28A, 0x0208208, 0x1208208, 0x2208208, 0x3208208,
    0x4208208, 0x5208208, 0x4000820, 0x5000820, 0x6000820, 0x0410410, 0x1410410, 0x2410410, 0x3410410, 0x4410410,
    0x5410410, 0x6410410, 0x4020820, 0x5020820, 0x6020820, 0x4820820, 0x5820820, 0x6820820, 0x4000000,
];

struct Layout {
    widths: [V; 4],
    kind: V,
    total: V,
}

fn info(e: &mut Emitter, format: V) -> V {
    match e.constant_of(format) {
        Some(f) => e.u32(TABLE[(f as usize).min(78)]),
        None => {
            let last = e.u32(78);
            let index = e.binary_op(ops::UMIN, e.t.i32, format, last);
            table_load(e, index)
        }
    }
}

fn layout(e: &mut Emitter, info: V) -> Layout {
    let widths = [0, 6, 12, 18].map(|s| {
        let x = e.lshr_c(info, s);
        e.and_c(x, 63)
    });
    let kind = e.lshr_c(info, 24);
    let total = {
        let a = e.add(widths[0], widths[1]);
        let b = e.add(widths[2], widths[3]);
        e.add(a, b)
    };
    Layout { widths, kind, total }
}

fn table_load(e: &mut Emitter, index: V) -> V {
    let array = e.b.module.types.array(TABLE.len() as u64, e.t.i32);
    let global = match e.format_table {
        Some(g) => g,
        None => {
            let elements: Vec<V> = TABLE.iter().map(|&x| e.u32(x)).collect();
            let init = match e.b.module.aggregate(array, &elements) {
                V::Constant(c) => c,
                _ => unreachable!(),
            };
            let g = e.b.module.variable("buffer_formats", array, 0, 4, Some(init));
            e.format_table = Some(g);
            g
        }
    };
    let zero = e.u32(0);
    let ptr = e.push(Inst::Gep { ty: array, ptr: V::Global(global), indices: vec![zero, index] });
    e.push(Inst::Load { ptr, ty: e.t.i32, align: 4 })
}

fn pick(e: &mut Emitter, index: V, options: [V; 4]) -> V {
    let mut r = options[3];
    for k in (0..3).rev() {
        let c = e.u32(k as u32);
        let is = e.icmp(Pred::Eq, index, c);
        r = e.select(is, options[k], r);
    }
    r
}

fn mask_of(e: &mut Emitter, bits: V) -> V {
    let one = e.u32(1);
    let b = e.and_c(bits, 31);
    let bit = e.shl(one, b);
    let narrow = e.add_c(bit, u32::MAX);
    let thirty_two = e.u32(32);
    let wide = e.icmp(Pred::Uge, bits, thirty_two);
    let all = e.u32(u32::MAX);
    e.select(wide, all, narrow)
}

/// One component: `bits` wide at the bottom of `v`, converted by `kind`. Small floats (10, 11 and 16 bits:
/// 5-bit exponent) go through the f16 conversion with their mantissa moved up.
fn component(e: &mut Emitter, v: V, bits: V, kind: V) -> V {
    let mask = mask_of(e, bits);
    let u = e.and(v, mask);
    let thirty_two = e.u32(32);
    let up = e.bin(BinOp::Sub, thirty_two, bits);
    let up = e.and_c(up, 31);
    let shifted = e.shl(u, up);
    let s = e.bin(BinOp::AShr, shifted, up);
    let f32 = e.t.f32;
    let (one, three, five) = (e.u32(1), e.u32(3), e.u32(5));
    let is1 = e.icmp(Pred::Eq, kind, one);
    let is3 = e.icmp(Pred::Eq, kind, three);
    let is5 = e.icmp(Pred::Eq, kind, five);
    let signed = e.or(is1, is3);
    let signed = e.or(signed, is5);
    let iv = e.select(signed, s, u);
    let fu = e.cast(CastOp::UiToFp, u, f32);
    let fs = e.cast(CastOp::SiToFp, s, f32);
    let fv = e.select(signed, fs, fu);
    let fm = e.cast(CastOp::UiToFp, mask, f32);
    let half_mask = e.lshr_c(mask, 1);
    let fh = e.cast(CastOp::UiToFp, half_mask, f32);
    let zero = e.u32(0);
    let unorm = e.icmp(Pred::Eq, kind, zero);
    let divisor = e.select(unorm, fm, fh);
    let norm = e.bin(BinOp::SDiv, fv, divisor);
    let lowest = e.f32c(-1.0);
    let norm = e.binary_op(ops::FMAX, f32, norm, lowest);
    let sixteen = e.u32(16);
    let is16 = e.icmp(Pred::Eq, bits, sixteen);
    let fifteen = e.u32(15);
    let lift = e.bin(BinOp::Sub, fifteen, bits);
    let lift = e.select(is16, zero, lift);
    let lift = e.and_c(lift, 31);
    let small = e.shl(u, lift);
    let small = e.op(ops::LEGACY_F16_TO_F32, None, f32, &[e.t.i32], &[small]);
    let small = e.to_bits(small);
    let is32 = e.icmp(Pred::Eq, bits, thirty_two);
    let float = e.select(is32, u, small);
    let (two, four, six) = (e.u32(2), e.u32(4), e.u32(6));
    let below2 = e.icmp(Pred::Ult, kind, two);
    let below4 = e.icmp(Pred::Ult, kind, four);
    let below6 = e.icmp(Pred::Ult, kind, six);
    let nbits = e.to_bits(norm);
    let fbits = e.to_bits(fv);
    let r = e.select(below6, iv, float);
    let r = e.select(below4, fbits, r);
    let r = e.select(below2, nbits, r);
    let none = e.icmp(Pred::Eq, bits, zero);
    e.select(none, zero, r)
}

fn encode(e: &mut Emitter, v: V, bits: V, kind: V) -> V {
    let f32 = e.t.f32;
    let mask = mask_of(e, bits);
    let f = e.to_float(v);
    let fm = e.cast(CastOp::UiToFp, mask, f32);
    let half_mask = e.lshr_c(mask, 1);
    let fh = e.cast(CastOp::UiToFp, half_mask, f32);
    let unorm = {
        let s = e.unary(ops::SATURATE, f32, f);
        let x = e.bin(BinOp::Mul, s, fm);
        let x = e.unary(ops::ROUND_NE, f32, x);
        e.cast(CastOp::FpToUi, x, e.t.i32)
    };
    let snorm = {
        let (lo, hi) = (e.f32c(-1.0), e.f32c(1.0));
        let c = e.binary_op(ops::FMAX, f32, f, lo);
        let c = e.binary_op(ops::FMIN, f32, c, hi);
        let x = e.bin(BinOp::Mul, c, fh);
        let x = e.unary(ops::ROUND_NE, f32, x);
        e.cast(CastOp::FpToSi, x, e.t.i32)
    };
    let uscaled = e.cast(CastOp::FpToUi, f, e.t.i32);
    let sscaled = e.cast(CastOp::FpToSi, f, e.t.i32);
    let h = super::float::half(e, f);
    let (sixteen, thirty_two) = (e.u32(16), e.u32(32));
    let is32 = e.icmp(Pred::Eq, bits, thirty_two);
    let is16 = e.icmp(Pred::Eq, bits, sixteen);
    let small = small_float(e, f, h, bits, mask);
    let float = e.select(is16, h, small);
    let float = e.select(is32, v, float);
    let kinds = [unorm, snorm, uscaled, sscaled, v, v, float];
    let mut r = float;
    for k in (0..6).rev() {
        let c = e.u32(k as u32);
        let is = e.icmp(Pred::Eq, kind, c);
        r = e.select(is, kinds[k], r);
    }
    e.and(r, mask)
}

/// An unsigned 10- or 11-bit float (5-bit exponent) from `f` and its f16 bits `h`: the f16 mantissa rounded to
/// nearest even, negatives 0, NaN all ones.
fn small_float(e: &mut Emitter, f: V, h: V, bits: V, mask: V) -> V {
    let fifteen = e.u32(15);
    let drop = e.bin(BinOp::Sub, fifteen, bits);
    let drop = e.and_c(drop, 15);
    let one = e.u32(1);
    let unit = e.shl(one, drop);
    let half = e.lshr_c(unit, 1);
    let halfway = e.add_c(half, u32::MAX);
    let lsb = e.lshr(h, drop);
    let lsb = e.and_c(lsb, 1);
    let r = e.add(h, halfway);
    let r = e.add(r, lsb);
    let low = e.add_c(unit, u32::MAX);
    let keep = e.not(low);
    let r = e.and(r, keep);
    let inf = e.u32(0x7C00);
    let r = e.binary_op(ops::UMIN, e.t.i32, r, inf);
    let r = e.lshr(r, drop);
    let zero_f = e.f32c(0.0);
    let positive = e.b.compare(Pred::FOgt, f, zero_f);
    let nan = e.b.compare(Pred::FUno, f, f);
    let zero = e.u32(0);
    let r = e.select(positive, r, zero);
    e.select(nan, mask, r)
}

/// Decodes up to `components` components of the element at `address`, through the descriptor's swizzle.
pub fn load(e: &mut Emitter, (lo, hi): (V, V), format: V, select: V, components: u32, half: bool, uniform: bool) -> Result<Vec<V>, Error> {
    let info = info(e, format);
    let aligned = e.and_c(lo, !3);
    let (handle, offset) = abi::window(e, aligned, hi, uniform);
    let undef = e.undef(e.t.i32);
    let (mask, align) = (e.i8c(15), e.u32(4));
    let r = e.op(ops::RAW_BUFFER_LOAD, Some(e.t.i32), e.t.resret_i32, &[e.t.handle, e.t.i32, e.t.i32, e.t.i8, e.t.i32], &[handle, offset, undef, mask, align]);
    let d: Vec<V> = (0..4).map(|k| e.extract(r, k)).collect();
    let i32 = e.t.i32;
    let mut out = Vec::with_capacity(components as usize);
    for i in 0..components {
        let s = e.lshr_c(select, 3 * i);
        let s = e.and_c(s, 7);
        out.push(e.call_pure("format_component", i32, &[i32; 7], &[d[0], d[1], d[2], d[3], lo, info, s], |e, a| decode(e, [a[0], a[1], a[2], a[3]], a[4], a[5], a[6])));
    }
    if half {
        let kind = e.lshr_c(info, 24);
        let four = e.u32(4);
        let float = e.icmp(Pred::Ult, kind, four);
        let six = e.u32(6);
        let is_float = e.icmp(Pred::Eq, kind, six);
        let float = e.or(float, is_float);
        out = pack_halves(e, &out, float);
    }
    Ok(out)
}

/// The component destination selector `s` picks from the element whose dwords are `d`.
fn decode(e: &mut Emitter, d: [V; 4], lo: V, info: V, s: V) -> V {
    let l = layout(e, info);
    let (eight, sixteen) = (e.u32(8), e.u32(16));
    let le8 = e.icmp(Pred::Ule, l.total, eight);
    let le16 = e.icmp(Pred::Ule, l.total, sixteen);
    let (three, two, zero) = (e.u32(3), e.u32(2), e.u32(0));
    let low = e.select(le16, two, zero);
    let low = e.select(le8, three, low);
    let byte = e.and(lo, low);
    let shift = e.shl_c(byte, 3);
    let first = e.lshr(d[0], shift);
    let raw = [first, d[1], d[2], d[3]];
    let (four, five) = (e.u32(4), e.u32(5));
    let is_uint = e.icmp(Pred::Eq, l.kind, four);
    let is_sint = e.icmp(Pred::Eq, l.kind, five);
    let int = e.or(is_uint, is_sint);
    let (one_i, one_f) = (e.u32(1), e.u32(0x3F80_0000));
    let one = e.select(int, one_i, one_f);
    let offsets = {
        let o1 = l.widths[0];
        let o2 = e.add(o1, l.widths[1]);
        let o3 = e.add(o2, l.widths[2]);
        [zero, o1, o2, o3]
    };
    let c = e.add_c(s, (-4i32) as u32);
    let c = e.and_c(c, 3);
    let bits = pick(e, c, l.widths);
    let off = pick(e, c, offsets);
    let word = e.lshr_c(off, 5);
    let source = pick(e, word, raw);
    let off5 = e.and_c(off, 31);
    let v = e.lshr(source, off5);
    let decoded = component(e, v, bits, l.kind);
    let is_w = e.icmp(Pred::Eq, c, three);
    let w_missing = e.icmp(Pred::Eq, l.widths[3], zero);
    let missing = e.and(is_w, w_missing);
    let comp = e.select(missing, one, decoded);
    let picks = e.icmp(Pred::Uge, s, four);
    let is_one = e.icmp(Pred::Eq, s, one_i);
    let constant = e.select(is_one, one, zero);
    e.select(picks, comp, constant)
}

/// Encodes `values` as one element at `address`.
pub fn store(e: &mut Emitter, (lo, hi): (V, V), format: V, values: &[V], half: bool, uniform: bool) -> Result<(), Error> {
    let info = info(e, format);
    let zero = e.u32(0);
    let mut v = [zero; 4];
    if half {
        let kind = e.lshr_c(info, 24);
        let (four, six) = (e.u32(4), e.u32(6));
        let below = e.icmp(Pred::Ult, kind, four);
        let is_float = e.icmp(Pred::Eq, kind, six);
        let float = e.or(below, is_float);
        for (k, &w) in values.iter().enumerate() {
            for part in 0..2 {
                if 2 * k + part < 4 {
                    let bits = e.lshr_c(w, 16 * part as u32);
                    let bits = e.and_c(bits, 0xFFFF);
                    let f = e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[bits]);
                    let f = e.to_bits(f);
                    v[2 * k + part] = e.select(float, f, bits);
                }
            }
        }
    } else {
        v[..values.len().min(4)].copy_from_slice(&values[..values.len().min(4)]);
    }
    let i32 = e.t.i32;
    let words: Vec<V> = (0..4)
        .map(|w| {
            let w = e.u32(w);
            e.call_pure("format_word", i32, &[i32; 6], &[v[0], v[1], v[2], v[3], info, w], |e, a| packed_word(e, [a[0], a[1], a[2], a[3]], a[4], a[5]))
        })
        .collect();
    let total = layout(e, info).total;
    let (handle, offset) = abi::window(e, lo, hi, uniform);
    let (sixteen, none) = (e.u32(16), e.u32(0));
    let small = e.icmp(Pred::Ule, total, sixteen);
    let big = e.not(small);
    let some = e.icmp(Pred::Ne, total, none);
    let small = e.and(small, some);
    e.when(small, |e| {
        let eight = e.u32(8);
        let le8 = e.icmp(Pred::Ule, total, eight);
        let (m8, m16) = (e.u32(0xFF), e.u32(0xFFFF));
        let mask = e.select(le8, m8, m16);
        let (three, two) = (e.u32(3), e.u32(2));
        let within = e.select(le8, three, two);
        let byte = e.and(offset, within);
        let s = e.shl_c(byte, 3);
        let field = e.shl(mask, s);
        let keep = e.not(field);
        let part = e.and(words[0], mask);
        let part = e.shl(part, s);
        let aligned = e.and_c(offset, !3);
        let i32 = e.t.i32;
        let undef = e.undef(i32);
        for (code, value) in [(1, keep), (2, part)] {
            let c = e.u32(code);
            e.op(ops::ATOMIC_BINOP, Some(i32), i32, &[e.t.handle, i32, i32, i32, i32, i32], &[handle, c, aligned, undef, undef, value]);
        }
        Ok(vec![])
    })?;
    e.when(big, |e| {
        let aligned = e.and_c(offset, !3);
        let i32 = e.t.i32;
        let undef = e.undef(i32);
        let align = e.u32(4);
        for k in 0..4u32 {
            let needed = e.u32(32 * k);
            let go = e.icmp(Pred::Ugt, total, needed);
            let word = words[k as usize];
            let at = e.add_c(aligned, 4 * k);
            e.when(go, |e| {
                let mask = e.i8c(1);
                e.op(ops::RAW_BUFFER_STORE, Some(i32), e.t.void, &[e.t.handle, i32, i32, i32, i32, i32, i32, e.t.i8, i32], &[handle, at, undef, word, undef, undef, undef, mask, align]);
                Ok(vec![])
            })?;
        }
        Ok(vec![])
    })?;
    Ok(())
}

/// Word `w` of the element encoding `v` in the format `info` describes.
fn packed_word(e: &mut Emitter, v: [V; 4], info: V, w: V) -> V {
    let l = layout(e, info);
    let zero = e.u32(0);
    let o1 = l.widths[0];
    let o2 = e.add(o1, l.widths[1]);
    let o3 = e.add(o2, l.widths[2]);
    let offsets = [zero, o1, o2, o3];
    let mut word = zero;
    for i in 0..4 {
        let encoded = encode(e, v[i], l.widths[i], l.kind);
        let which = e.lshr_c(offsets[i], 5);
        let here = e.icmp(Pred::Eq, which, w);
        let s = e.and_c(offsets[i], 31);
        let placed = e.shl(encoded, s);
        let placed = e.select(here, placed, zero);
        word = e.or(word, placed);
    }
    word
}

/// Two 16-bit components per dword: floats as f16, integers as their low 16 bits.
pub fn pack_halves(e: &mut Emitter, values: &[V], float: V) -> Vec<V> {
    let halves: Vec<V> = values
        .iter()
        .map(|&v| {
            let f = e.to_float(v);
            let h = super::float::half(e, f);
            let i = e.and_c(v, 0xFFFF);
            e.select(float, h, i)
        })
        .collect();
    halves
        .chunks(2)
        .map(|pair| match pair {
            [a, b] => {
                let hi = e.shl_c(*b, 16);
                e.or(*a, hi)
            }
            [a] => *a,
            _ => unreachable!(),
        })
        .collect()
}
