use crate::dxil::function::{BinOp, Inst, Pred, RmwOp};
use crate::dxil::module::Value as V;
use crate::dxil::ops;
use crate::ir::{Action, AtomicOp, Element, Memory, Space, Value};

use super::abi;
use super::context::{Emitter, Lowered};
use super::format;
use super::Error;

const LDS_LIMIT: u32 = 32 * 1024;

pub fn emit(e: &mut Emitter, v: Value, m: Memory) -> Result<Lowered, Error> {
    let a = e.args(v)?;
    let uniform = e.f.args(v).iter().all(|&x| e.is_uniform(x));
    match m.space {
        Space::Constant if code_high(e.f, e.f.args(v)[1]) => {
            let at = e.add(a[0], a[2]);
            let index = e.lshr_c(at, 2);
            Ok(Lowered::Many((0..m.dwords as u32).map(|k| {
                let i = e.add_c(index, k);
                code_word(e, i)
            }).collect()))
        }
        Space::Constant => {
            let handle = abi::window_handle(e, a[1], uniform);
            let base = abi::rebase(e, a[0], a[1]);
            let words = constant_dwords(e, handle, base, e.f.args(v)[2], a[2], m.dwords as u32);
            Ok(Lowered::Many(words))
        }
        Space::ConstantBuffer => {
            let words = &e.f.args(v)[0..4];
            let n = m.dwords as u32;
            let (dynamic, constant) = offset_parts(e, e.f.args(v)[4], a[4]);
            if dynamic.is_none()
                && constant.saturating_add(4 * n) <= super::views::CONSTANT_LIMIT
                && let Some(handle) = super::views::view(e, words, super::views::Kind::Constants)
            {
                return Ok(Lowered::Many(super::views::constants(e, handle, constant, n)));
            }
            if let Some(handle) = super::views::view(e, words, super::views::Kind::Raw) {
                let zero = e.u32(0);
                return Ok(Lowered::Many(constant_dwords(e, handle, zero, e.f.args(v)[4], a[4], n)));
            }
            let d = Descriptor::new(e, &a[0..4]);
            let handle = abi::window_handle(e, d.base.1, uniform);
            let base = abi::rebase(e, d.base.0, d.base.1);
            let words = constant_dwords(e, handle, base, e.f.args(v)[4], a[4], n);
            let mut out = Vec::with_capacity(words.len());
            for (k, w) in words.into_iter().enumerate() {
                let at = e.add_c(a[4], 4 * k as u32);
                let ok = e.icmp(Pred::Ult, at, d.records);
                let zero = e.u32(0);
                out.push(e.select(ok, w, zero));
            }
            Ok(Lowered::Many(out))
        }
        Space::Buffer => {
            let words: Vec<Value> = e.f.args(v)[0..4].to_vec();
            buffer(e, m, &a, &words, uniform)
        }
        Space::Global => {
            let address = (a[0], a[1]);
            let data = &a[2..a.len() - 1];
            let active = a[a.len() - 1];
            access(e, m, Place::Window(address.0, address.1, uniform), data, active)
        }
        Space::Shared if e.target.single_lane() => super::esgs::shared(e, v, m),
        Space::Shared => {
            if e.trading.contains(&v) {
                super::exchange::meet(e);
            }
            shared(e, m, &a)
        }
        Space::Scratch => Err(Error::unsupported("scratch memory")),
    }
}

/// `n` dwords of read-only memory at `base + offset` (`offset_ir` the IR offset): 16-byte loads, shared
/// by the accesses of a block that read the same 16 bytes.
fn constant_dwords(e: &mut Emitter, handle: V, base: V, offset_ir: Value, offset: V, n: u32) -> Vec<V> {
    let (dynamic, constant) = offset_parts(e, offset_ir, offset);
    let start = match dynamic {
        Some(d) => e.add(base, d),
        None => base,
    };
    e.same_block();
    let aligned = |e: &mut Emitter, c: u32| {
        let at = e.add_c(start, c);
        e.and_c(at, !3)
    };
    let mut out = Vec::with_capacity(n as usize);
    for k in 0..n {
        let byte = constant.wrapping_add(4 * k) & !3;
        let chunk = byte & !15;
        let key = (handle, base, dynamic.unwrap_or(base), chunk);
        let r = match e.chunks.get(&key) {
            Some(&r) => r,
            None => {
                let at = aligned(e, chunk);
                let (i32, i8) = (e.t.i32, e.t.i8);
                let undef = e.undef(i32);
                let (mask, align) = (e.i8c(15), e.u32(4));
                let r = e.op(ops::RAW_BUFFER_LOAD, Some(i32), e.t.resret_i32, &[e.t.handle, i32, i32, i8, i32], &[handle, at, undef, mask, align]);
                e.chunks.insert(key, r);
                r
            }
        };
        out.push(e.extract(r, (byte & 15) / 4));
    }
    out
}

/// An offset as its run-time part (if any) and its constant part.
fn offset_parts(e: &Emitter, offset_ir: Value, offset: V) -> (Option<V>, u32) {
    let f = e.f;
    match f.op(offset_ir) {
        crate::ir::Op::Const(c) => (None, c),
        crate::ir::Op::Int(crate::ir::IntOp::Add) => match f.op(f.args(offset_ir)[1]) {
            crate::ir::Op::Const(c) => (Some(e.get(f.args(offset_ir)[0]).unwrap_or(offset)), c),
            _ => (Some(offset), 0),
        },
        _ => (Some(offset), 0),
    }
}

/// Loads `n` dwords at a dword-aligned console address.
pub fn load_dwords(e: &mut Emitter, lo: V, hi: V, n: u32, uniform: bool) -> Vec<V> {
    let (handle, offset) = abi::window(e, lo, hi, uniform);
    let mut out = Vec::with_capacity(n as usize);
    let mut k = 0;
    while k < n {
        let take = (n - k).min(4);
        let at = e.add_c(offset, 4 * k);
        let r = raw_load(e, handle, at, take);
        out.extend(r);
        k += take;
    }
    out
}

fn raw_load(e: &mut Emitter, handle: V, offset: V, n: u32) -> Vec<V> {
    let (i32, i8) = (e.t.i32, e.t.i8);
    let undef = e.undef(i32);
    let mask = e.i8c(((1u32 << n) - 1) as u8);
    let align = e.u32(4);
    let r = e.op(ops::RAW_BUFFER_LOAD, Some(i32), e.t.resret_i32, &[e.t.handle, i32, i32, i8, i32], &[handle, offset, undef, mask, align]);
    (0..n).map(|k| e.extract(r, k)).collect()
}

fn raw_store(e: &mut Emitter, handle: V, offset: V, values: &[V]) {
    let (i32, i8) = (e.t.i32, e.t.i8);
    let undef = e.undef(i32);
    let mut v = [undef; 4];
    v[..values.len()].copy_from_slice(values);
    let mask = e.i8c(((1u32 << values.len()) - 1) as u8);
    let align = e.u32(4);
    e.op(
        ops::RAW_BUFFER_STORE,
        Some(i32),
        e.t.void,
        &[e.t.handle, i32, i32, i32, i32, i32, i32, i8, i32],
        &[handle, offset, undef, v[0], v[1], v[2], v[3], mask, align],
    );
}

/// Where an access goes: a console address read through its memory window, or an offset into a buffer view.
#[derive(Clone, Copy)]
enum Place {
    Window(V, V, bool),
    View(V, V),
}

impl Place {
    /// The view and the byte offset in it.
    fn resolve(self, e: &mut Emitter) -> (V, V) {
        match self {
            Place::Window(lo, hi, uniform) => abi::window(e, lo, hi, uniform),
            Place::View(handle, offset) => (handle, offset),
        }
    }

    fn offset(self) -> V {
        match self {
            Place::Window(lo, ..) | Place::View(_, lo) => lo,
        }
    }
}

/// `n` dwords of a view at a dword-aligned offset.
fn view_dwords(e: &mut Emitter, handle: V, offset: V, n: u32) -> Vec<V> {
    let mut out = Vec::with_capacity(n as usize);
    let mut k = 0;
    while k < n {
        let take = (n - k).min(4);
        let at = e.add_c(offset, 4 * k);
        out.extend(raw_load(e, handle, at, take));
        k += take;
    }
    out
}

/// Loads, stores or atomics, for lanes where `active` holds.
fn access(e: &mut Emitter, m: Memory, place: Place, data: &[V], active: V) -> Result<Lowered, Error> {
    let at = place.offset();
    match m.action {
        Action::Load => match m.element {
            Element::Dword => {
                let (handle, offset) = place.resolve(e);
                let aligned = e.and_c(offset, !3);
                Ok(Lowered::Many(view_dwords(e, handle, aligned, m.dwords as u32)))
            }
            Element::Small { bytes, signed } => {
                let (handle, offset) = place.resolve(e);
                let aligned = e.and_c(offset, !3);
                let word = view_dwords(e, handle, aligned, 1)[0];
                Ok(Lowered::Many(vec![small(e, word, at, bytes, signed)]))
            }
            _ => Err(Error::unsupported("formatted global load")),
        },
        Action::Store => {
            let data = data.to_vec();
            e.when(active, |e| {
                let (handle, offset) = place.resolve(e);
                match m.element {
                    Element::Dword => {
                        let aligned = e.and_c(offset, !3);
                        for (k, chunk) in data.chunks(4).enumerate() {
                            let at = e.add_c(aligned, 16 * k as u32);
                            raw_store(e, handle, at, chunk);
                        }
                    }
                    Element::Small { bytes, .. } => store_small(e, Target::Buffer(handle), offset, data[0], bytes),
                    _ => return Err(Error::unsupported("formatted global store")),
                }
                Ok(vec![])
            })?;
            Ok(Lowered::Missing)
        }
        Action::Atomic { op, returns } => {
            if m.dwords != 1 {
                return Err(Error::unsupported("64-bit atomic"));
            }
            let data = data.to_vec();
            let r = e.when(active, |e| {
                let (handle, offset) = place.resolve(e);
                let offset = e.and_c(offset, !3);
                Ok(vec![atomic(e, Target::Buffer(handle), offset, op, &data)?])
            })?;
            Ok(if returns { Lowered::Many(r) } else { Lowered::Missing })
        }
    }
}

/// A byte or short read out of its dword.
fn small(e: &mut Emitter, word: V, address: V, bytes: u8, signed: bool) -> V {
    let byte = e.and_c(address, 3);
    let shift = e.shl_c(byte, 3);
    let moved = e.lshr(word, shift);
    let bits = 8 * bytes as u32;
    if signed {
        let up = e.shl_c(moved, 32 - bits);
        let k = e.u32(32 - bits);
        e.bin(BinOp::AShr, up, k)
    } else {
        e.and_c(moved, (1u32 << bits) - 1)
    }
}

#[derive(Clone, Copy)]
enum Target {
    Buffer(V),
    Shared,
}

/// Writes a byte or short into its dword with two atomics, leaving the other bytes alone.
fn store_small(e: &mut Emitter, target: Target, address: V, value: V, bytes: u8) {
    let byte = e.and_c(address, 3);
    let shift = e.shl_c(byte, 3);
    let mask = e.u32((1u32 << (8 * bytes as u32)) - 1);
    let field = e.shl(mask, shift);
    let keep = e.not(field);
    let part = e.and(value, mask);
    let part = e.shl(part, shift);
    let aligned = e.and_c(address, !3);
    let _ = atomic(e, target, aligned, AtomicOp::And, &[keep]);
    let _ = atomic(e, target, aligned, AtomicOp::Or, &[part]);
}

/// An atomic on one dword; returns the old value.
fn atomic(e: &mut Emitter, target: Target, offset: V, op: AtomicOp, data: &[V]) -> Result<V, Error> {
    let direct = match op {
        AtomicOp::Add => Some((0, RmwOp::Add)),
        AtomicOp::And => Some((1, RmwOp::And)),
        AtomicOp::Or => Some((2, RmwOp::Or)),
        AtomicOp::Xor => Some((3, RmwOp::Xor)),
        AtomicOp::MinI => Some((4, RmwOp::Min)),
        AtomicOp::MaxI => Some((5, RmwOp::Max)),
        AtomicOp::MinU => Some((6, RmwOp::UMin)),
        AtomicOp::MaxU => Some((7, RmwOp::UMax)),
        AtomicOp::Swap => Some((8, RmwOp::Xchg)),
        AtomicOp::Sub => {
            let zero = e.u32(0);
            let negated = e.bin(BinOp::Sub, zero, data[0]);
            return atomic(e, target, offset, AtomicOp::Add, &[negated]);
        }
        _ => None,
    };
    if let Some((code, rmw)) = direct {
        return Ok(match target {
            Target::Buffer(handle) => {
                let i32 = e.t.i32;
                let (c, undef) = (e.u32(code), e.undef(i32));
                e.op(ops::ATOMIC_BINOP, Some(i32), i32, &[e.t.handle, i32, i32, i32, i32, i32], &[handle, c, offset, undef, undef, data[0]])
            }
            Target::Shared => {
                let ptr = lds_pointer(e, offset)?;
                e.push(Inst::AtomicRmw { op: rmw, ptr, value: data[0] })
            }
        });
    }
    if op == AtomicOp::CompareSwap {
        return Ok(compare_swap(e, target, offset, data[1], data[0])?.0);
    }
    if op == AtomicOp::Append {
        return Err(Error::Internal("append outside shared memory".into()));
    }
    swap_loop(e, target, offset, op, data[0])
}

/// (old value, whether it matched)
fn compare_swap(e: &mut Emitter, target: Target, offset: V, compare: V, new: V) -> Result<(V, V), Error> {
    let old = match target {
        Target::Buffer(handle) => {
            let i32 = e.t.i32;
            let undef = e.undef(i32);
            e.op(ops::ATOMIC_COMPARE_EXCHANGE, Some(i32), i32, &[e.t.handle, i32, i32, i32, i32, i32], &[handle, offset, undef, undef, compare, new])
        }
        Target::Shared => {
            let ptr = lds_pointer(e, offset)?;
            let pair = e.push(Inst::CmpXchg { ptr, compare, new });
            e.extract(pair, 0)
        }
    };
    let matched = e.icmp(Pred::Eq, old, compare);
    Ok((old, matched))
}

/// Atomics D3D lacks (wrapping increment and decrement, float min, max and add), as a compare-swap loop.
fn swap_loop(e: &mut Emitter, target: Target, offset: V, op: AtomicOp, value: V) -> Result<V, Error> {
    let first = match target {
        Target::Buffer(handle) => raw_load(e, handle, offset, 1)[0],
        Target::Shared => {
            let ptr = lds_pointer(e, offset)?;
            e.push(Inst::Load { ptr, ty: e.t.i32, align: 4 })
        }
    };
    let entry = e.b.current().expect("in a block");
    let body = e.b.new_block();
    let exit = e.b.new_block();
    e.b.br(body);
    e.b.start(body);
    let old = e.b.phi(e.t.i32);
    let new = match op {
        AtomicOp::Inc => {
            let next = e.add_c(old, 1);
            let wrap = e.icmp(Pred::Uge, old, value);
            let zero = e.u32(0);
            e.select(wrap, zero, next)
        }
        AtomicOp::Dec => {
            let next = e.add_c(old, u32::MAX);
            let zero = e.u32(0);
            let is_zero = e.icmp(Pred::Eq, old, zero);
            let above = e.icmp(Pred::Ugt, old, value);
            let wrap = e.or(is_zero, above);
            e.select(wrap, value, next)
        }
        AtomicOp::MinF | AtomicOp::MaxF | AtomicOp::AddF => {
            let (x, y) = (e.to_float(old), e.to_float(value));
            let f32 = e.t.f32;
            let r = match op {
                AtomicOp::MinF => e.binary_op(ops::FMIN, f32, x, y),
                AtomicOp::MaxF => e.binary_op(ops::FMAX, f32, x, y),
                _ => e.bin(BinOp::Add, x, y),
            };
            e.to_bits(r)
        }
        other => return Err(Error::unsupported(format!("atomic {other:?}"))),
    };
    let (seen, matched) = compare_swap(e, target, offset, old, new)?;
    let end = e.b.current().expect("in a block");
    e.b.set_incoming(old, vec![(first, entry), (seen, end)]);
    e.b.cond_br(matched, exit, body);
    e.b.start(exit);
    Ok(old)
}

/// A buffer descriptor's fields (V#).
struct Descriptor {
    base: (V, V),
    stride: V,
    records: V,
    word3: V,
}

impl Descriptor {
    fn new(e: &mut Emitter, d: &[V]) -> Self {
        let hi = e.and_c(d[1], 0xFFFF);
        let stride = e.lshr_c(d[1], 16);
        let stride = e.and_c(stride, 0x3FFF);
        Self { base: (d[0], hi), stride, records: d[2], word3: d[3] }
    }

    fn at(&self, e: &mut Emitter, offset: V) -> (V, V) {
        add_unsigned(e, self.base, offset)
    }
}

fn add_unsigned(e: &mut Emitter, (lo, hi): (V, V), offset: V) -> (V, V) {
    (e.add(lo, offset), hi)
}

/// `buffer_*`/`tbuffer_*`: (descriptor ×4, index, offset, soffset, data…, active).
fn buffer(e: &mut Emitter, m: Memory, a: &[V], words: &[Value], uniform: bool) -> Result<Lowered, Error> {
    let d = Descriptor::new(e, &a[0..4]);
    let (index, offset, soffset) = (a[4], a[5], a[6]);
    let data = &a[7..a.len() - 1];
    let active = a[a.len() - 1];
    let scaled = e.bin(BinOp::Mul, index, d.stride);
    let rel = e.add(scaled, offset);
    let rel = e.add(rel, soffset);
    let address = d.at(e, rel);

    let oob = e.lshr_c(d.word3, 28);
    let oob = e.and_c(oob, 3);
    let zero = e.u32(0);
    let index_out = e.icmp(Pred::Uge, index, d.records);
    let strided = e.icmp(Pred::Ne, d.stride, zero);
    let offset_out = {
        let past = e.icmp(Pred::Uge, offset, d.stride);
        e.and(strided, past)
    };
    let structured = {
        let three = e.u32(3);
        let raw_mode = e.icmp(Pred::Eq, oob, three);
        let no_stride = e.not(strided);
        e.or(raw_mode, no_stride)
    };
    let structured_ok = {
        let (one_mode, two_mode) = (e.u32(1), e.u32(2));
        let with_offset = e.or(index_out, offset_out);
        let m1 = e.icmp(Pred::Eq, oob, one_mode);
        let m2 = e.icmp(Pred::Eq, oob, two_mode);
        let no = e.bool(false);
        let out = e.select(m2, no, with_offset);
        let out = e.select(m1, index_out, out);
        e.not(out)
    };
    let check = |e: &mut Emitter, extra: u32| -> V {
        let at = e.add_c(offset, extra);
        let raw_ok = e.icmp(Pred::Ult, at, d.records);
        e.select(structured, raw_ok, structured_ok)
    };

    match (m.action, m.element) {
        (_, Element::Typed { .. } | Element::DescriptorFormat { .. }) => {
            let (format, components, half) = match m.element {
                Element::Typed { format, components, half } => (e.u32(format as u32), components, half),
                Element::DescriptorFormat { components, half } => {
                    let f = e.lshr_c(d.word3, 12);
                    (e.and_c(f, 0x7F), components, half)
                }
                _ => unreachable!(),
            };
            let ok = check(e, 0);
            let select = e.and_c(d.word3, 0xFFF);
            match m.action {
                Action::Load => {
                    let values = format::load(e, address, format, select, components as u32, half, uniform)?;
                    let zero = e.u32(0);
                    Ok(Lowered::Many(values.into_iter().map(|x| e.select(ok, x, zero)).collect()))
                }
                Action::Store => {
                    let go = e.and(ok, active);
                    let data = data.to_vec();
                    e.when(go, |e| {
                        format::store(e, address, format, &data, half, uniform)?;
                        Ok(vec![])
                    })?;
                    Ok(Lowered::Missing)
                }
                Action::Atomic { .. } => Err(Error::unsupported("formatted buffer atomic")),
            }
        }
        (Action::Load, Element::Dword) => {
            let words = match super::views::view(e, words, super::views::Kind::Raw) {
                Some(handle) => {
                    let aligned = e.and_c(rel, !3);
                    view_dwords(e, handle, aligned, m.dwords as u32)
                }
                None => {
                    let aligned = e.and_c(address.0, !3);
                    load_dwords(e, aligned, address.1, m.dwords as u32, uniform)
                }
            };
            let mut out = Vec::with_capacity(words.len());
            for (k, w) in words.into_iter().enumerate() {
                let ok = check(e, 4 * k as u32);
                let zero = e.u32(0);
                out.push(e.select(ok, w, zero));
            }
            Ok(Lowered::Many(out))
        }
        (Action::Load, Element::Small { bytes, signed }) => {
            let ok = check(e, 0);
            let word = match super::views::view(e, words, super::views::Kind::Raw) {
                Some(handle) => {
                    let aligned = e.and_c(rel, !3);
                    view_dwords(e, handle, aligned, 1)[0]
                }
                None => {
                    let aligned = e.and_c(address.0, !3);
                    load_dwords(e, aligned, address.1, 1, uniform)[0]
                }
            };
            let x = small(e, word, rel, bytes, signed);
            let zero = e.u32(0);
            Ok(Lowered::Many(vec![e.select(ok, x, zero)]))
        }
        (Action::Store | Action::Atomic { .. }, _) => {
            let ok = check(e, 0);
            let go = e.and(ok, active);
            match super::views::view(e, words, super::views::Kind::Raw) {
                Some(handle) => access(e, m, Place::View(handle, rel), data, go),
                None => access(e, m, Place::Window(address.0, address.1, uniform), data, go),
            }
        }
    }
}

/// `ds_*`: (byte address, data…, active).
fn shared(e: &mut Emitter, m: Memory, a: &[V]) -> Result<Lowered, Error> {
    let address = a[0];
    let data = a[1..a.len() - 1].to_vec();
    let active = a[a.len() - 1];
    match m.action {
        Action::Load => {
            let out = match m.element {
                Element::Dword => {
                    let mut out = Vec::with_capacity(m.dwords as usize);
                    for k in 0..m.dwords as u32 {
                        let at = e.add_c(address, 4 * k);
                        let ptr = lds_pointer(e, at)?;
                        out.push(e.push(Inst::Load { ptr, ty: e.t.i32, align: 4 }));
                    }
                    out
                }
                Element::Small { bytes, signed } => {
                    let ptr = lds_pointer(e, address)?;
                    let word = e.push(Inst::Load { ptr, ty: e.t.i32, align: 4 });
                    vec![small(e, word, address, bytes, signed)]
                }
                _ => return Err(Error::unsupported("formatted shared load")),
            };
            Ok(Lowered::Many(out))
        }
        Action::Store => {
            e.when(active, |e| {
                match m.element {
                    Element::Dword => {
                        for (k, &x) in data.iter().enumerate() {
                            let at = e.add_c(address, 4 * k as u32);
                            let ptr = lds_pointer(e, at)?;
                            e.push(Inst::Store { ptr, value: x, align: 4 });
                        }
                    }
                    Element::Small { bytes, .. } => store_small(e, Target::Shared, address, data[0], bytes),
                    _ => return Err(Error::unsupported("formatted shared store")),
                }
                Ok(vec![])
            })?;
            Ok(Lowered::Missing)
        }
        Action::Atomic { op: AtomicOp::Append, .. } => {
            let r = e.when(active, |e| Ok(vec![append(e, address)?]))?;
            Ok(Lowered::Many(r))
        }
        Action::Atomic { op, returns } => {
            if m.dwords != 1 {
                return Err(Error::unsupported("64-bit shared atomic"));
            }
            let r = e.when(active, |e| Ok(vec![atomic(e, Target::Shared, address, op, &data)?]))?;
            Ok(if returns { Lowered::Many(r) } else { Lowered::Missing })
        }
    }
}

/// `ds_append`: one add of the active lanes' count; each lane gets the old value plus the lanes below it.
fn append(e: &mut Emitter, address: V) -> Result<V, Error> {
    e.features.wave_ops = true;
    let yes = e.bool(true);
    let count = e.op(ops::WAVE_ALL_BIT_COUNT, None, e.t.i32, &[e.t.i1], &[yes]);
    let below = e.op(ops::WAVE_PREFIX_BIT_COUNT, None, e.t.i32, &[e.t.i1], &[yes]);
    let first = e.op(ops::WAVE_IS_FIRST_LANE, None, e.t.i1, &[], &[]);
    let old = e.when(first, |e| Ok(vec![atomic(e, Target::Shared, address, AtomicOp::Add, &[count])?]))?[0];
    let i32 = e.t.i32;
    let base = e.op(ops::WAVE_READ_LANE_FIRST, Some(i32), i32, &[i32], &[old]);
    Ok(e.add(base, below))
}

fn lds_pointer(e: &mut Emitter, address: V) -> Result<V, Error> {
    let (global, dwords) = match e.lds {
        Some(x) => x,
        None => {
            let bytes = e.target.compute.map_or(0, |c| c.lds_bytes());
            let bytes = if e.target.mesh.is_some() { super::mesh::lds_limit() } else if bytes == 0 { LDS_LIMIT } else { bytes };
            if bytes > LDS_LIMIT {
                return Err(Error::unsupported("more than 32 KiB of shared memory"));
            }
            let dwords = bytes / 4;
            let array = e.b.module.types.array(dwords as u64, e.t.i32);
            let g = e.b.module.variable("lds", array, 3, 4, None);
            e.lds = Some((g, dwords));
            (g, dwords)
        }
    };
    let index = e.lshr_c(address, 2);
    let index = if dwords.is_power_of_two() {
        e.and_c(index, dwords - 1)
    } else {
        let last = e.u32(dwords - 1);
        e.binary_op(ops::UMIN, e.t.i32, index, last)
    };
    let array = e.b.module.types.array(dwords as u64, e.t.i32);
    let zero = e.u32(0);
    Ok(e.push(Inst::Gep { ty: array, ptr: V::Global(global), indices: vec![zero, index] }))
}

pub fn barrier(e: &mut Emitter) -> Result<(), Error> {
    if !e.shares || e.target.single_lane() || matches!(e.target.stage, crate::dxil::container::Stage::Vertex | crate::dxil::container::Stage::Pixel) {
        return Ok(());
    }
    let mode = e.u32(1 | 4 | 8);
    e.op(ops::BARRIER_OP, None, e.t.void, &[e.t.i32], &[mode]);
    Ok(())
}

/// Whether a high address dword is the program's own (`s_getpc`, plus a small offset that cannot carry).
fn code_high(f: &crate::ir::Function, v: Value) -> bool {
    use crate::ir::{Input, IntOp, Op};
    match f.op(v) {
        Op::Input(Input::CodeBaseHigh) => true,
        Op::Int(IntOp::AddCarry | IntOp::Add) => {
            let a = f.args(v);
            code_high(f, a[0]) && f.op(a[1]) == Op::Const(0)
        }
        _ => false,
    }
}

/// Word `index` of the program itself (0 past its end).
fn code_word(e: &mut Emitter, index: V) -> V {
    let words = e.target.code.len().max(1) as u32;
    let array = e.b.module.types.array(words as u64, e.t.i32);
    let global = match e.code_table {
        Some(g) => g,
        None => {
            let elements: Vec<V> = (0..words as usize).map(|i| e.u32(e.target.code.get(i).copied().unwrap_or(0))).collect();
            let init = match e.b.module.aggregate(array, &elements) {
                V::Constant(c) => c,
                _ => unreachable!(),
            };
            let g = e.b.module.variable("program", array, 0, 4, Some(init));
            e.code_table = Some(g);
            g
        }
    };
    let last = e.u32(words - 1);
    let inside = e.icmp(Pred::Ule, index, last);
    let clamped = e.binary_op(ops::UMIN, e.t.i32, index, last);
    let zero = e.u32(0);
    let ptr = e.push(Inst::Gep { ty: array, ptr: V::Global(global), indices: vec![zero, clamped] });
    let word = e.push(Inst::Load { ptr, ty: e.t.i32, align: 4 });
    e.select(inside, word, zero)
}
