//! Image operations: descriptors become PC heap views by the console address they were loaded from.

use crate::dxil::function::{BinOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Image, ImageAction, ImageFlags, Op, Value};

use super::abi;
use super::context::{Emitter, Lowered};
use super::Error;

const RESOURCE_DWORDS: usize = 8;
const SAMPLER_DWORDS: usize = 4;
const SAMPLER: u32 = 14;
const SAMPLER_COMPARE: u32 = 14 | 1 << 15;
const UAV: u32 = 1 << 12;
const FLOAT4: u32 = 9 | 4 << 8;

/// The console address a descriptor's first dword was loaded from (see `bind`).
fn source_address(e: &mut Emitter, words: &[Value]) -> Result<V, Error> {
    let f = e.f;
    if let Some(&a) = e.addresses.get(&words[0]) {
        return e.get(a);
    }
    Err(Error::unsupported(match f.op(words[0]) {
        Op::Const(_) => "literal descriptor".to_string(),
        op => format!("descriptor from {}", format!("{op:?}").split(['(', ' ', '{']).next().unwrap_or("")),
    }))
}

fn texture_kind(dim: u8) -> u32 {
    match dim {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 5,
        4 => 6,
        5 => 7,
        6 => 3,
        _ => 8,
    }
}

/// Coordinates per dimension (with array slice, cube face or sample index) and gradient components.
fn shape(dim: u8) -> (usize, usize) {
    match dim {
        0 => (1, 1),
        1 => (2, 2),
        2 => (3, 3),
        3 => (3, 2),
        4 => (2, 1),
        5 => (3, 2),
        6 => (3, 2),
        _ => (4, 2),
    }
}

pub fn emit(e: &mut Emitter, v: Value, image: Image) -> Result<Lowered, Error> {
    let flags = image.flags;
    let samples_with_coords = matches!(image.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod);
    if flags.has(ImageFlags::UNNORMALIZED) && samples_with_coords {
        return Err(Error::unsupported("unnormalized image coordinates"));
    }
    let f = e.f;
    let ir = f.args(v).to_vec();
    let samples = matches!(image.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod);
    if image.action == ImageAction::Intersect {
        let a = e.args(v)?;
        let words = &a[..4];
        let rest = &a[4..a.len() - 1];
        let wide = flags.has(ImageFlags::WIDE_NODES);
        let node = (rest[0], wide.then(|| rest[1]));
        let skip = if wide { 2 } else { 1 };
        let out = super::bvh::intersect(e, words, node, &rest[skip..], flags.has(ImageFlags::HALF_ADDRESS))?;
        return Ok(Lowered::Many(out));
    }
    let uniform_res = e.is_uniform(ir[0]);
    let resource_words = &ir[..RESOURCE_DWORDS];
    let address = source_address(e, resource_words)?;
    let storing = matches!(image.action, ImageAction::Store | ImageAction::Atomic { .. });
    let kind = texture_kind(image.dim) | if storing { UAV } else { 0 };
    let a = e.args(v)?;
    let active = a[a.len() - 1];
    let mut at = RESOURCE_DWORDS;
    let sampler = if samples {
        let words = &ir[at..at + SAMPLER_DWORDS];
        at += SAMPLER_DWORDS;
        let compare = flags.has(ImageFlags::COMPARE);
        let props = if compare { SAMPLER_COMPARE } else { SAMPLER };
        let literal: Option<Vec<u32>> = literal_word(f, words[0]).map(|first| std::iter::once(first).chain(words[1..].iter().map(|&w| literal_word(f, w).unwrap_or(0))).collect());
        Some(match literal {
            Some(words) => abi::literal_sampler(e, [words[0], words[1], words[2], words[3]], props),
            None => {
                let addr = source_address(e, words)?;
                abi::heap_view(e, addr, true, e.is_uniform(words[0]), props, 0)
            }
        })
    } else {
        None
    };
    let texture = abi::heap_view(e, address, false, uniform_res, kind, FLOAT4);
    let (coords, grads) = shape(image.dim);
    let widened = widen(e, image, &a[at..a.len() - 1], coords, grads);
    let rest = &widened[..];
    match image.action {
        ImageAction::Sample | ImageAction::Gather => sample(e, image, texture, sampler.unwrap(), rest, coords, grads),
        ImageAction::Lod => {
            let c = floats(e, &rest[..lod_coords(image.dim).min(rest.len())]);
            let f32 = e.t.f32;
            let undef = e.undef(f32);
            let mut cc = [undef; 3];
            cc[..c.len().min(3)].copy_from_slice(&c[..c.len().min(3)]);
            let mut out = Vec::new();
            for clamped in [true, false] {
                let flag = e.bool(clamped);
                let lod = e.op(ops::CALCULATE_LOD, Some(f32), f32, &[e.t.handle, e.t.handle, f32, f32, f32, e.t.i1], &[texture, sampler.unwrap(), cc[0], cc[1], cc[2], flag]);
                out.push(e.to_bits(lod));
            }
            Ok(Lowered::Many(select_mask(e, image.dmask, &out)))
        }
        ImageAction::Load => {
            let (c, mip) = load_coords(e, rest, image.dim, coords, flags);
            let i32 = e.t.i32;
            let undef = e.undef(i32);
            let r = e.op(ops::TEXTURE_LOAD, Some(e.t.f32), e.t.resret_f32, &[e.t.handle, i32, i32, i32, i32, i32, i32, i32], &[texture, mip, c[0], c[1], c[2], undef, undef, undef]);
            Ok(Lowered::Many(results(e, r, image)))
        }
        ImageAction::Store => {
            let (c, _) = load_coords(e, rest, image.dim, coords, flags);
            let n = image.dmask.count_ones() as usize;
            let data_at = rest.len() - data_dwords(image, n);
            let values = unpack(e, &rest[data_at..], image, n);
            e.when(active, |e| {
                let f32 = e.t.f32;
                let zero = e.f32c(0.0);
                let mut d = [zero; 4];
                let mut k = 0;
                for (bit, slot) in d.iter_mut().enumerate() {
                    if image.dmask >> bit & 1 == 1 {
                        *slot = e.to_float(values[k]);
                        k += 1;
                    }
                }
                let mask = e.i8c(15);
                let i32 = e.t.i32;
                e.op(ops::TEXTURE_STORE, Some(f32), e.t.void, &[e.t.handle, i32, i32, i32, f32, f32, f32, f32, e.t.i8], &[texture, c[0], c[1], c[2], d[0], d[1], d[2], d[3], mask]);
                Ok(vec![])
            })?;
            Ok(Lowered::Missing)
        }
        ImageAction::Atomic { op, returns } => {
            let wide = image.dmask.count_ones() == 2 || (op == crate::ir::AtomicOp::CompareSwap && image.dmask.count_ones() == 4);
            let per = if wide { 2 } else { 1 };
            let n = if op == crate::ir::AtomicOp::CompareSwap { 2 * per } else { per };
            let (c, _) = load_coords(e, &rest[..rest.len() - n], image.dim, coords, flags);
            let data = rest[rest.len() - n..].to_vec();
            let code = match op {
                crate::ir::AtomicOp::Add => 0,
                crate::ir::AtomicOp::And => 1,
                crate::ir::AtomicOp::Or => 2,
                crate::ir::AtomicOp::Xor => 3,
                crate::ir::AtomicOp::MinI => 4,
                crate::ir::AtomicOp::MaxI => 5,
                crate::ir::AtomicOp::MinU => 6,
                crate::ir::AtomicOp::MaxU => 7,
                crate::ir::AtomicOp::Swap => 8,
                crate::ir::AtomicOp::CompareSwap => 100,
                other => return Err(Error::unsupported(format!("image atomic {other:?}"))),
            };
            let element = if wide { 7 | 1 << 8 } else { 5 | 1 << 8 };
            let texture = abi::heap_view(e, address, false, uniform_res, kind, element);
            let values: Vec<V> = if wide {
                e.features.int64 = true;
                e.features.typed_atomic64 = true;
                data.chunks(2).map(|p| super::compare::long(e, p[0], p[1])).collect()
            } else {
                data
            };
            let r = e.when(active, |e| {
                let ty = if wide { e.t.i64 } else { e.t.i32 };
                let i32 = e.t.i32;
                Ok(vec![if code == 100 {
                    e.op(ops::ATOMIC_COMPARE_EXCHANGE, Some(ty), ty, &[e.t.handle, i32, i32, i32, ty, ty], &[texture, c[0], c[1], c[2], values[1], values[0]])
                } else {
                    let k = e.u32(code);
                    e.op(ops::ATOMIC_BINOP, Some(ty), ty, &[e.t.handle, i32, i32, i32, i32, ty], &[texture, k, c[0], c[1], c[2], values[0]])
                }])
            })?;
            if !returns {
                return Ok(Lowered::Missing);
            }
            let mut out = if wide {
                let k = e.b.module.int(e.t.i64, 32);
                let lo = e.cast(crate::dxil::function::CastOp::Trunc, r[0], e.t.i32);
                let hi = e.bin(BinOp::LShr, r[0], k);
                let hi = e.cast(crate::dxil::function::CastOp::Trunc, hi, e.t.i32);
                vec![lo, hi]
            } else {
                r
            };
            if let crate::ir::Type::Tuple(n) = f.ty(v) {
                let zero = e.u32(0);
                out.resize(out.len().max(n as usize), zero);
            }
            Ok(Lowered::Many(out))
        }
        ImageAction::Size => {
            let mip = rest.first().copied().unwrap_or_else(|| e.u32(0));
            let dims = e.b.module.types.named("dx.types.Dimensions", vec![e.t.i32; 4]);
            let r = e.op(ops::GET_DIMENSIONS, None, dims, &[e.t.handle, e.t.i32], &[texture, mip]);
            let defined: [bool; 4] = match image.dim {
                0 => [true, false, false, true],
                1 | 3 | 4 | 6 => [true, true, false, true],
                _ => [true; 4],
            };
            let missing = e.u32(if image.dim == 3 { 6 } else { 1 });
            let parts: Vec<V> = (0..4).map(|k| if defined[k] { e.extract(r, k as u32) } else { missing }).collect();
            Ok(Lowered::Many(select_mask(e, image.dmask, &parts)))
        }
        ImageAction::Intersect => unreachable!(),
    }
}

/// The address with 16-bit components (`a16`, `g16`) spread to one dword each, as the 32-bit forms take it.
fn widen(e: &mut Emitter, image: Image, rest: &[V], coords: usize, grads: usize) -> Vec<V> {
    let flags = image.flags;
    let a16 = flags.has(ImageFlags::HALF_ADDRESS);
    let g16 = a16 || flags.has(ImageFlags::HALF_GRADIENTS);
    if !a16 && !g16 {
        return rest.to_vec();
    }
    let samples = matches!(image.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod);
    let mut out = Vec::new();
    let mut i = 0;
    let half = |e: &mut Emitter, word: V, k: usize, float: bool| {
        let x = e.lshr_c(word, 16 * (k as u32 % 2));
        let x = e.and_c(x, 0xFFFF);
        if float {
            let f = e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[x]);
            e.to_bits(f)
        } else {
            x
        }
    };
    let take = |e: &mut Emitter, out: &mut Vec<V>, i: &mut usize, n: usize, packed: bool, float: bool| {
        if !packed {
            out.extend_from_slice(&rest[*i..(*i + n).min(rest.len())]);
            *i += n;
            return;
        }
        for k in 0..n {
            let w = rest.get(*i + k / 2).copied().unwrap_or_else(|| e.u32(0));
            out.push(half(e, w, k, float));
        }
        *i += n.div_ceil(2);
    };
    if samples {
        let singles = [ImageFlags::OFFSET, ImageFlags::BIAS, ImageFlags::COMPARE].iter().filter(|&&f| flags.has(f)).count();
        take(e, &mut out, &mut i, singles, false, false);
        if flags.has(ImageFlags::DERIVATIVES) {
            take(e, &mut out, &mut i, grads, g16, true);
            take(e, &mut out, &mut i, grads, g16, true);
        }
        let n = coords + (flags.has(ImageFlags::LOD) || flags.has(ImageFlags::CLAMP)) as usize;
        take(e, &mut out, &mut i, n, a16, true);
    } else {
        let n = match image.action {
            ImageAction::Size => 1,
            _ => coords + flags.has(ImageFlags::MIP) as usize,
        };
        take(e, &mut out, &mut i, n, a16, false);
    }
    out.extend_from_slice(&rest[i.min(rest.len())..]);
    out
}

fn floats(e: &mut Emitter, words: &[V]) -> Vec<V> {
    words.iter().map(|&w| e.to_float(w)).collect()
}

fn data_dwords(image: Image, n: usize) -> usize {
    if image.flags.has(ImageFlags::HALF_DATA) { n.div_ceil(2) } else { n }
}

fn unpack(e: &mut Emitter, words: &[V], image: Image, n: usize) -> Vec<V> {
    if !image.flags.has(ImageFlags::HALF_DATA) {
        return words.to_vec();
    }
    (0..n)
        .map(|k| {
            let w = e.lshr_c(words[k / 2], 16 * (k as u32 % 2));
            let h = e.and_c(w, 0xFFFF);
            let f = e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[h]);
            e.to_bits(f)
        })
        .collect()
}

/// Integer coordinates, then the mip level (0 when absent).
fn load_coords(e: &mut Emitter, rest: &[V], dim: u8, coords: usize, flags: ImageFlags) -> ([V; 3], V) {
    let undef = e.undef(e.t.i32);
    let zero = e.u32(0);
    let get = |k: usize| rest.get(k).copied().unwrap_or(zero);
    let mut c = [undef; 3];
    let spatial = if matches!(dim, 6 | 7) { coords - 1 } else { coords };
    for (k, slot) in c.iter_mut().enumerate().take(spatial.min(3)) {
        *slot = get(k);
    }
    let mip = if matches!(dim, 6 | 7) {
        get(spatial)
    } else if flags.has(ImageFlags::MIP) {
        get(coords)
    } else {
        zero
    };
    (c, mip)
}

fn select_mask(e: &mut Emitter, dmask: u8, parts: &[V]) -> Vec<V> {
    let _ = e;
    (0..4).filter(|b| dmask >> b & 1 == 1).filter_map(|b| parts.get(b).copied()).collect()
}

fn results(e: &mut Emitter, r: V, image: Image) -> Vec<V> {
    let parts: Vec<V> = (0..4).map(|k| e.extract(r, k)).collect();
    let bits: Vec<V> = parts.into_iter().map(|p| e.to_bits(p)).collect();
    let picked = if image.action == ImageAction::Gather { bits } else { select_mask(e, image.dmask, &bits) };
    if !image.flags.has(ImageFlags::HALF_DATA) {
        return picked;
    }
    let halves: Vec<V> = picked
        .iter()
        .map(|&b| {
            let f = e.to_float(b);
            super::float::half(e, f)
        })
        .collect();
    halves
        .chunks(2)
        .map(|p| match p {
            [a, b] => {
                let hi = e.shl_c(*b, 16);
                e.or(*a, hi)
            }
            [a] => *a,
            _ => unreachable!(),
        })
        .collect()
}

/// A cube face's (s, t) in [1, 2] and face index back to a direction.
fn cube_direction(e: &mut Emitter, s: V, t: V, face: V) -> [V; 3] {
    let f32 = e.t.f32;
    let (k15, two) = (e.f32c(1.5), e.f32c(2.0));
    let u = e.bin(BinOp::Sub, s, k15);
    let u = e.bin(BinOp::Mul, u, two);
    let w = e.bin(BinOp::Sub, t, k15);
    let w = e.bin(BinOp::Mul, w, two);
    let neg = |e: &mut Emitter, x: V| {
        let m = e.f32c(-0.0);
        e.bin(BinOp::Sub, m, x)
    };
    let (nu, nw) = (neg(e, u), neg(e, w));
    let (one, minus) = (e.f32c(1.0), e.f32c(-1.0));
    let id = e.cast(crate::dxil::function::CastOp::FpToUi, face, e.t.i32);
    let table: [[V; 3]; 6] = [[one, nw, nu], [minus, nw, u], [u, one, w], [u, minus, nw], [u, nw, one], [nu, nw, minus]];
    let _ = f32;
    let mut out = table[5];
    for k in (0..5).rev() {
        let c = e.u32(k as u32);
        let is = e.icmp(Pred::Eq, id, c);
        for (axis, slot) in out.iter_mut().enumerate() {
            *slot = e.select(is, table[k][axis], *slot);
        }
    }
    out
}

fn sample(e: &mut Emitter, image: Image, texture: V, sampler: V, rest: &[V], coords: usize, grads: usize) -> Result<Lowered, Error> {
    let flags = image.flags;
    let mut i = 0;
    let mut next = |n: usize| {
        let s = &rest[i..i + n];
        i += n;
        s.to_vec()
    };
    let offset = flags.has(ImageFlags::OFFSET).then(|| next(1)[0]);
    let bias = flags.has(ImageFlags::BIAS).then(|| next(1)[0]);
    let compare = flags.has(ImageFlags::COMPARE).then(|| next(1)[0]);
    let derivatives = flags.has(ImageFlags::DERIVATIVES).then(|| next(2 * grads));
    let c = next(coords);
    let lod = (flags.has(ImageFlags::LOD) || flags.has(ImageFlags::CLAMP)).then(|| next(1)[0]);

    let f32 = e.t.f32;
    let i32 = e.t.i32;
    let undef_f = e.undef(f32);
    let undef_i = e.undef(i32);
    let mut cf = floats(e, &c);
    if image.dim == 3 {
        let d = cube_direction(e, cf[0], cf[1], cf[2]);
        cf = d.to_vec();
    }
    let mut cc = [undef_f; 4];
    let used = sample_coords(image.dim).min(cf.len());
    cc[..used].copy_from_slice(&cf[..used]);
    let axes = offset_axes(image.dim);
    let offset = match offset {
        Some(o) if e.constant_of(o).is_none() && image.action != ImageAction::Gather => {
            let dims = e.b.module.types.named("dx.types.Dimensions", vec![e.t.i32; 4]);
            let zero = e.u32(0);
            let size = e.op(ops::GET_DIMENSIONS, None, dims, &[e.t.handle, e.t.i32], &[texture, zero]);
            for (k, slot) in cc.iter_mut().enumerate().take(axes) {
                let shifted = e.shl_c(o, 26 - 8 * k as u32);
                let k26 = e.u32(26);
                let texels = e.bin(BinOp::AShr, shifted, k26);
                let texels = e.cast(crate::dxil::function::CastOp::SiToFp, texels, f32);
                let extent = e.extract(size, k as u32);
                let extent = e.cast(crate::dxil::function::CastOp::UiToFp, extent, f32);
                let step = e.bin(BinOp::SDiv, texels, extent);
                *slot = e.bin(BinOp::Add, *slot, step);
            }
            None
        }
        other => other,
    };
    let offsets = match offset {
        None => [undef_i; 3],
        Some(o) => match e.constant_of(o) {
            Some(x) => {
                let x = x as u32;
                [0, 8, 16].map(|s| {
                    let v = ((((x >> s) & 63) << 26) as i32) >> 26;
                    e.u32(v as u32)
                })
            }
            None if image.action == ImageAction::Gather => [0, 8, 16].map(|s| {
                let v = e.shl_c(o, 26 - s);
                let k = e.u32(26);
                e.bin(BinOp::AShr, v, k)
            }),
            None => return Err(Error::unsupported("sample offsets computed at run time")),
        },
    };
    let mut offsets = offsets;
    for slot in offsets.iter_mut().skip(axes) {
        *slot = undef_i;
    }
    let lod_f = lod.map(|l| e.to_float(l));
    let clamp = if flags.has(ImageFlags::CLAMP) {
        e.features.tiled = true;
        lod_f.unwrap_or(undef_f)
    } else {
        undef_f
    };
    let h = e.t.handle;
    let r = if image.action == ImageAction::Gather {
        let channel = e.u32(image.dmask.trailing_zeros().min(3));
        match compare {
            None => e.op(ops::TEXTURE_GATHER, Some(f32), e.t.resret_f32, &[h, h, f32, f32, f32, f32, i32, i32, i32], &[texture, sampler, cc[0], cc[1], cc[2], cc[3], offsets[0], offsets[1], channel]),
            Some(z) => {
                let z = e.to_float(z);
                e.op(ops::TEXTURE_GATHER_CMP, Some(f32), e.t.resret_f32, &[h, h, f32, f32, f32, f32, i32, i32, i32, f32], &[texture, sampler, cc[0], cc[1], cc[2], cc[3], offsets[0], offsets[1], channel, z])
            }
        }
    } else {
        let base = [texture, sampler, cc[0], cc[1], cc[2], cc[3], offsets[0], offsets[1], offsets[2]];
        let types = [h, h, f32, f32, f32, f32, i32, i32, i32];
        let call = |e: &mut Emitter, op: ops::Op, extra: &[V]| {
            let mut args = base.to_vec();
            args.extend_from_slice(extra);
            let mut params = types.to_vec();
            params.extend(std::iter::repeat_n(f32, extra.len()));
            e.op(op, Some(f32), e.t.resret_f32, &params, &args)
        };
        let level = if flags.has(ImageFlags::LOD_ZERO) { Some(e.f32c(0.0)) } else if flags.has(ImageFlags::LOD) { lod_f } else { None };
        match (compare, derivatives, bias, level) {
            (None, None, None, Some(l)) => call(e, ops::SAMPLE_LEVEL, &[l]),
            (None, None, Some(b), None) => {
                let b = e.to_float(b);
                call(e, ops::SAMPLE_BIAS, &[b, clamp])
            }
            (None, Some(d), None, None) => {
                let d = floats(e, &d);
                let mut dx = [undef_f; 3];
                let mut dy = [undef_f; 3];
                dx[..grads].copy_from_slice(&d[..grads]);
                dy[..grads].copy_from_slice(&d[grads..2 * grads]);
                call(e, ops::SAMPLE_GRAD, &[dx[0], dx[1], dx[2], dy[0], dy[1], dy[2], clamp])
            }
            (None, None, None, None) => call(e, ops::SAMPLE, &[clamp]),
            (Some(z), None, None, Some(_)) if flags.has(ImageFlags::LOD_ZERO) => {
                let z = e.to_float(z);
                call(e, ops::SAMPLE_CMP_LEVEL_ZERO, &[z])
            }
            (Some(z), None, None, None) => {
                let z = e.to_float(z);
                call(e, ops::SAMPLE_CMP, &[z, clamp])
            }
            _ => return Err(Error::unsupported("sample form")),
        }
    };
    Ok(Lowered::Many(results(e, r, image)))
}

/// A sampler word built from a constant, also where a phi keeps it on the paths that sample (register reuse).
fn literal_word(f: &crate::ir::Function, w: Value) -> Option<u32> {
    match f.op(w) {
        Op::Const(c) => Some(c),
        Op::Phi => {
            let mut found = None;
            for &a in f.args(w) {
                if let Op::Const(c) = f.op(a)
                    && c != 0
                {
                    if found.is_some_and(|x| x != c) {
                        return None;
                    }
                    found = Some(c);
                }
            }
            found
        }
        _ => None,
    }
}

/// Coordinates a sample takes (with the array slice; a cube's direction).
fn sample_coords(dim: u8) -> usize {
    match dim {
        0 => 1,
        1 | 4 => 2,
        _ => 3,
    }
}

/// Coordinates a level-of-detail query takes (no array slice).
fn lod_coords(dim: u8) -> usize {
    match dim {
        0 | 4 => 1,
        1 | 5 => 2,
        _ => 3,
    }
}

/// Axes a texel offset moves along.
fn offset_axes(dim: u8) -> usize {
    match dim {
        0 | 4 => 1,
        2 => 3,
        3 => 0,
        _ => 2,
    }
}
