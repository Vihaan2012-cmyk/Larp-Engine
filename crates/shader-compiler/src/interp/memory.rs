//! Memory, images and hardware registers: one sparse map of dwords per space, made up where never written.

use crate::ir::{Action, AtomicOp, Element, HardwareField, Image, ImageAction, ImageFlags, Memory, Space, Value};

use super::format;
use super::world::{GLOBAL, IMAGE, REGISTER, SCRATCH, SHARED, World};
use super::{Cell, Key, Run, each};

/// What the high dword of the program's own address reads as.
pub const CODE_HIGH: u32 = 0xC0DE;

pub fn initial(world: &World, (space, address): Key) -> u32 {
    if space == GLOBAL && address >> 32 == CODE_HIGH as u64 {
        return world.code.get((address as u32 / 4) as usize).copied().unwrap_or(0);
    }
    world.word(&[16 + space as u64, address])
}

impl Run<'_> {
    /// Where an access lands on PC, if anywhere (see `world::Gpu`).
    fn place(&self, (space, address): Key) -> Option<Key> {
        let Some(gpu) = &self.world.gpu else { return Some((space, address)) };
        match space {
            GLOBAL if address >> 32 == CODE_HIGH as u64 => Some((space, address)),
            GLOBAL => {
                let window = ((address >> 32) as u32).min(gpu.windows - 1) as u64;
                ((address as u32) < gpu.window_bytes).then_some((space, window << 32 | (address & 0xFFFF_FFFF)))
            }
            SHARED => {
                let (index, dwords) = ((address >> 2) as u32, gpu.shared_dwords());
                let index = if dwords.is_power_of_two() { index & (dwords - 1) } else { index.min(dwords - 1) };
                Some((space, 4 * index as u64))
            }
            _ => Some((space, address)),
        }
    }

    fn load(&self, key: Key) -> Cell {
        let Some(key) = self.place(key) else { return Cell { value: 0, undefined: false } };
        let undefined = self.world.gpu.is_some() && key.0 == SHARED;
        self.memory.get(&key).copied().unwrap_or_else(|| Cell { value: initial(self.world, key), undefined })
    }

    /// A plain store: lanes of one instruction writing different values to one place leave it undefined
    /// (which lane wins is not defined).
    fn store_plain(&mut self, key: Key, mut cell: Cell) {
        if let Some(placed) = self.place(key) {
            match self.written.get(&placed) {
                Some(&first) if first != cell.value => cell.undefined = true,
                Some(_) => {}
                None => {
                    self.written.insert(placed, cell.value);
                }
            }
        }
        self.store(key, cell);
    }

    fn store(&mut self, key: Key, cell: Cell) {
        if let Some(key) = self.place(key) {
            if std::env::var("MEM_WATCH").is_ok_and(|w| u64::from_str_radix(w.trim_start_matches("0x"), 16) == Ok(key.1)) {
                eprintln!("w{} half {:?} v{} stores {:#x}", self.index, self.half, self.current.0, cell.value);
            }
            self.memory.insert(key, cell);
        }
    }
}

/// A dword-aligned byte address `offset` past (hi, lo), staying inside the 4 GiB window.
fn global(hi: u32, lo: u32, offset: u32) -> Key {
    (GLOBAL, (hi as u64) << 32 | (lo.wrapping_add(offset) & !3) as u64)
}

pub fn access(r: &mut Run, v: Value, m: Memory, mask: u64) {
    let args = r.f.args(v).to_vec();
    if m.space == Space::Shared && matches!(m.action, Action::Atomic { op: AtomicOp::Append, .. }) {
        return append(r, v, &args, mask);
    }
    for l in each(mask) {
        let values: Vec<u32> = args.iter().map(|&x| r.get(x, 0, l)).collect();
        let a = |k: usize| values[k];
        let undefined_at = |r: &Run, k: &[usize]| k.iter().any(|&k| r.undefined(args[k], 0, l));
        match m.space {
            Space::Constant => {
                let unknown = undefined_at(r, &[0, 1, 2]);
                let (lo, hi, offset) = (a(0), a(1), a(2));
                for k in 0..m.dwords as usize {
                    let cell = r.load(global(hi, lo, offset.wrapping_add(4 * k as u32)));
                    r.set(v, k, l, cell.value, cell.undefined || unknown);
                }
            }
            Space::ConstantBuffer => {
                let unknown = undefined_at(r, &[0, 1, 2, 4]);
                let (lo, hi, records, offset) = (a(0), a(1) & 0xFFFF, a(2), a(4));
                for k in 0..m.dwords as usize {
                    let at = offset.wrapping_add(4 * k as u32);
                    let cell = if at < records { r.load(global(hi, lo, at)) } else { Cell { value: 0, undefined: false } };
                    r.set(v, k, l, cell.value, cell.undefined || unknown);
                }
            }
            Space::Buffer => buffer(r, v, m, &args, l),
            Space::Global => {
                let active = r.get(args[args.len() - 1], 0, l) != 0;
                let (lo, hi) = (a(0), a(1));
                lane_access(r, v, m, l, active, &args[2..args.len() - 1], &[0, 1], |offset| global(hi, lo, offset), lo);
            }
            Space::Scratch => {
                let active = r.get(args[args.len() - 1], 0, l) != 0;
                let base = a(0);
                lane_access(r, v, m, l, active, &args[1..args.len() - 1], &[0], |offset| (SCRATCH, (l as u64) << 32 | (base.wrapping_add(offset) & !3) as u64), base);
            }
            Space::Shared => {
                let active = r.get(args[args.len() - 1], 0, l) != 0;
                let base = a(0);
                lane_access(r, v, m, l, active, &args[1..args.len() - 1], &[0], |offset| (SHARED, (base.wrapping_add(offset) & !3) as u64), base);
            }
        }
    }
}

/// `buffer_*`: (descriptor ×4, index, offset, soffset, data…, active), with the descriptor's range check.
fn buffer(r: &mut Run, v: Value, m: Memory, args: &[Value], l: usize) {
    let a = |k: usize| r.get(args[k], 0, l);
    let (lo, hi, stride, records, word3) = (a(0), a(1) & 0xFFFF, (a(1) >> 16) & 0x3FFF, a(2), a(3));
    let (index, offset, soffset) = (a(4), a(5), a(6));
    let address = lo.wrapping_add(index.wrapping_mul(stride)).wrapping_add(offset).wrapping_add(soffset);
    let oob = (word3 >> 28) & 3;
    let structured = oob == 3 || stride == 0;
    let index_out = index >= records;
    let offset_out = stride != 0 && offset >= stride;
    let structured_ok = !match oob {
        1 => index_out,
        2 => false,
        _ => index_out || offset_out,
    };
    let ok = |extra: u32| if structured { offset.wrapping_add(extra) < records } else { structured_ok };
    let data = &args[7..args.len() - 1];
    let active = a(args.len() - 1) != 0;
    if let Element::Typed { format, components, half } = m.element {
        return formatted(r, v, m, args, l, (hi, address), ok(0) && active, ok(0), (format as u32, word3, components, half));
    }
    if let Element::DescriptorFormat { components, half } = m.element {
        return formatted(r, v, m, args, l, (hi, address), ok(0) && active, ok(0), ((word3 >> 12) & 0x7F, word3, components, half));
    }
    if m.action == Action::Load {
        let unknown = (0..7).any(|k| r.undefined(args[k], 0, l));
        let n = r.width(v);
        for k in 0..n {
            let (inside, at) = match m.element {
                Element::Small { .. } => (ok(0), 0),
                Element::Dword => (ok(4 * k as u32), 4 * k as u32),
                _ => (ok(0), 4 * k as u32),
            };
            let cell = if !inside {
                Cell { value: 0, undefined: false }
            } else {
                let c = r.load(global(hi, address, at));
                match m.element {
                    Element::Small { bytes, signed } => Cell { value: small(c.value, address, bytes, signed), ..c },
                    _ => c,
                }
            };
            r.set(v, k, l, cell.value, cell.undefined || unknown);
        }
        return;
    }
    lane_access(r, v, m, l, active && ok(0), data, &[], |o| global(hi, address, o), address);
    if (0..7).any(|k| r.undefined(args[k], 0, l)) && active {
        r.doubt("write to an undefined address");
    }
}

/// A formatted element at (hi, address): decoded through the descriptor's selects, or encoded and written.
#[allow(clippy::too_many_arguments)]
fn formatted(r: &mut Run, v: Value, m: Memory, args: &[Value], l: usize, (hi, address): (u32, u32), writes: bool, inside: bool, (format, word3, _, half): (u32, u32, u8, bool)) {
    let unknown = (0..7).any(|k| r.undefined(args[k], 0, l));
    if std::env::var("FORMAT_TRACE").is_ok() && m.action != Action::Load {
        let a: Vec<u32> = args[..7].iter().map(|&x| r.get(x, 0, l)).collect();
        eprintln!("seed {} lane {l} v{} access {:x?} format {format} hi {hi} address {address:#x} inside {inside} writes {writes}", r.world.seed, v.0, a);
    }
    let at = format::start(address, format);
    let bytes = format::bytes(format);
    let byte = |b: u32| (global(hi, at, b), 8 * (at.wrapping_add(b) & 3));
    match m.action {
        Action::Load => {
            let width = r.width(v);
            let (mut element, mut undefined) = (0u128, unknown);
            if inside {
                for b in 0..bytes {
                    let (key, shift) = byte(b);
                    let c = r.load(key);
                    element |= (((c.value >> shift) & 0xFF) as u128) << (8 * b);
                    undefined |= c.undefined;
                }
            }
            let values = if inside { format::read(element, format, word3 & 0xFFF, width * if half { 2 } else { 1 }, half) } else { vec![0; width] };
            for (k, &x) in values.iter().take(width).enumerate() {
                r.set(v, k, l, x, undefined);
            }
        }
        Action::Store if writes => {
            if unknown {
                r.doubt("write to an undefined address");
            }
            let data = &args[7..args.len() - 1];
            let values: Vec<u32> = data.iter().map(|&d| r.get(d, 0, l)).collect();
            let undefined = data.iter().any(|&d| r.undefined(d, 0, l));
            let element = format::write(&values, format, half);
            if std::env::var("FORMAT_TRACE").is_ok() {
                eprintln!("store format {format} at {hi}:{at:#x} bytes {bytes} values {values:x?} -> {element:#x}");
            }
            for b in 0..bytes {
                let (key, shift) = byte(b);
                let old = r.load(key);
                let value = old.value & !(0xFF << shift) | (((element >> (8 * b)) as u32 & 0xFF) << shift);
                r.store(key, Cell { value, undefined: old.undefined || undefined });
            }
        }
        _ => {}
    }
}

fn small(word: u32, address: u32, bytes: u8, signed: bool) -> u32 {
    let bits = 8 * bytes as u32;
    let moved = word >> (8 * (address & 3));
    if signed { ((moved << (32 - bits)) as i32 >> (32 - bits)) as u32 } else { moved & ((1u64 << bits) - 1) as u32 }
}

/// One lane's load, store or atomic at `key(offset)`; `address_args` index `data`'s siblings that form the address.
#[allow(clippy::too_many_arguments)]
fn lane_access(r: &mut Run, v: Value, m: Memory, l: usize, active: bool, data: &[Value], address_args: &[usize], key: impl Fn(u32) -> Key, address: u32) {
    let all = r.f.args(v);
    let undefined_address = address_args.iter().any(|&k| r.undefined(all[k], 0, l));
    let values: Vec<(u32, bool)> = data.iter().map(|&x| (r.get(x, 0, l), r.undefined(x, 0, l))).collect();
    let d = |k: usize| values[k].0;
    let du = |k: usize| values[k].1;
    match m.action {
        Action::Load => match m.element {
            Element::Small { bytes, signed } => {
                let c = r.load(key(0));
                r.set(v, 0, l, small(c.value, address, bytes, signed), c.undefined || undefined_address);
            }
            _ => {
                for k in 0..r.width(v) {
                    let c = r.load(key(4 * k as u32));
                    r.set(v, k, l, c.value, c.undefined || undefined_address);
                }
            }
        }
        Action::Store if active => {
            if undefined_address {
                r.doubt("write to an undefined address");
            }
            match m.element {
                Element::Small { bytes, .. } => {
                    let old = r.load(key(0));
                    let shift = 8 * (address & 3);
                    let field = (((1u64 << (8 * bytes)) - 1) as u32) << shift;
                    let value = old.value & !field | (d(0) << shift) & field;
                    r.store(key(0), Cell { value, undefined: old.undefined || du(0) });
                }
                _ => {
                    for k in 0..data.len() {
                        r.store_plain(key(4 * k as u32), Cell { value: d(k), undefined: du(k) });
                    }
                }
            }
        }
        Action::Store => {}
        Action::Atomic { op, .. } => {
            if !active {
                return;
            }
            if undefined_address {
                r.doubt("atomic at an undefined address");
            }
            let undefined = (0..data.len()).any(du);
            let words = if m.dwords == 2 { 2 } else { 1 };
            let old: Vec<Cell> = (0..words).map(|k| r.load(key(4 * k as u32))).collect();
            let old_value = old.iter().rev().fold(0u64, |acc, c| acc << 32 | c.value as u64);
            let operand = |k: usize| if words == 2 { (d(2 * k + 1) as u64) << 32 | d(2 * k) as u64 } else { d(k) as u64 };
            let new = atomic(op, old_value, operand(0), (data.len() > words).then(|| operand(1)), words == 2);
            let was_undefined = old.iter().any(|c| c.undefined);
            for k in 0..words {
                r.store(key(4 * k as u32), Cell { value: (new >> (32 * k)) as u32, undefined: was_undefined || undefined });
            }
            for k in 0..r.width(v).min(words) {
                r.set(v, k, l, (old_value >> (32 * k)) as u32, was_undefined);
            }
        }
    }
}

fn atomic(op: AtomicOp, old: u64, x: u64, compare: Option<u64>, wide: bool) -> u64 {
    let (si, sx) = if wide { (old as i64, x as i64) } else { (old as u32 as i32 as i64, x as u32 as i32 as i64) };
    let f = |b: u64| f32::from_bits(b as u32);
    match op {
        AtomicOp::Swap => x,
        AtomicOp::CompareSwap => if Some(old) == compare { x } else { old },
        AtomicOp::Add | AtomicOp::Append => old.wrapping_add(x),
        AtomicOp::Sub => old.wrapping_sub(x),
        AtomicOp::MinI => si.min(sx) as u64,
        AtomicOp::MaxI => si.max(sx) as u64,
        AtomicOp::MinU => old.min(x),
        AtomicOp::MaxU => old.max(x),
        AtomicOp::And => old & x,
        AtomicOp::Or => old | x,
        AtomicOp::Xor => old ^ x,
        AtomicOp::Inc => if old >= x { 0 } else { old + 1 },
        AtomicOp::Dec => if old == 0 || old > x { x } else { old - 1 },
        AtomicOp::MinF => f(old).min(f(x)).to_bits() as u64,
        AtomicOp::MaxF => f(old).max(f(x)).to_bits() as u64,
        AtomicOp::AddF => (f(old) + f(x)).to_bits() as u64,
    }
}

/// `ds_append`: one add of the active lanes' count; each lane gets the old value plus the active lanes below it.
fn append(r: &mut Run, v: Value, args: &[Value], mask: u64) {
    let active = each(mask).filter(|&l| r.get(args[args.len() - 1], 0, l) != 0).fold(0u64, |m, l| m | 1 << l);
    if active == 0 {
        return;
    }
    let first = active.trailing_zeros() as usize;
    let key = (SHARED, (r.get(args[0], 0, first) & !3) as u64);
    let old = r.load(key);
    r.store(key, Cell { value: old.value.wrapping_add(active.count_ones()), ..old });
    for l in each(active) {
        let below = (active & ((1u64 << l) - 1)).count_ones();
        r.set(v, 0, l, old.value.wrapping_add(below), old.undefined);
    }
}

/// Images: reads are made up from every argument, except loads of what the program stored.
/// Console image operations against the PC views the harness builds (GPU mode): loads, stores, atomics and
/// size queries of 1D, 2D, 3D and 2D-array textures.
fn view_image(r: &mut Run, v: Value, image: Image, mask: u64) {
    use super::texture::{self, Format};
    let gpu = r.world.gpu.as_ref().expect("GPU mode");
    let args = r.f.args(v).to_vec();
    let Some(&address) = gpu.descriptors.get(&args[0]) else {
        r.doubt("image descriptor of unknown origin");
        return;
    };
    let (base, shift, slots) = gpu.slots;
    if !texture::supported(image.dim) || matches!(image.action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod | ImageAction::Intersect) {
        r.doubt("image operation the harness does not build");
        return;
    }
    let a16 = image.flags.has(ImageFlags::HALF_ADDRESS);
    let coords = match image.dim {
        0 => 1,
        1 => 2,
        _ => 3,
    };
    let rest = &args[8..args.len() - 1];
    let n = image.dmask.count_ones() as usize;
    let half = image.flags.has(ImageFlags::HALF_DATA);
    let data = match image.action {
        ImageAction::Store => if half { n.div_ceil(2) } else { n },
        ImageAction::Atomic { op, .. } => if op == crate::ir::AtomicOp::CompareSwap { 2 } else { 1 },
        _ => 0,
    };
    let wide = matches!(image.action, ImageAction::Atomic { .. }) && (image.dmask.count_ones() == 2 || image.dmask.count_ones() == 4);
    if wide {
        r.doubt("64-bit image atomic");
        return;
    }
    for l in each(mask) {
        let active = r.get(args[args.len() - 1], 0, l) != 0;
        let lane_address = r.get(address, 0, l);
        let slot = lane_address.wrapping_sub(base) >> shift;
        if slot >= slots || r.undefined(address, 0, l) {
            if active || image.action != ImageAction::Store {
                r.doubt("image descriptor outside the heap");
            }
            continue;
        }
        let used = texture::Use {
            dim: Some(image.dim),
            reads: matches!(image.action, ImageAction::Load),
            writes: image.action == ImageAction::Store,
            atomics: matches!(image.action, ImageAction::Atomic { .. }),
            samples: false,
        };
        texture::merge(&mut r.textures, slot, used);
        let format = gpu.formats.as_ref().and_then(|m| m.get(&slot).copied()).unwrap_or(texture::format(slot, used));
        let word = |r: &Run, k: usize| -> (u32, bool) {
            let i = if a16 { k / 2 } else { k };
            let Some(&x) = rest.get(i) else { return (0, false) };
            let w = r.get(x, 0, l);
            (if a16 { (w >> (16 * (k % 2))) & 0xFFFF } else { w }, r.undefined(x, 0, l))
        };
        let mut c = [0u32; 3];
        let mut unknown = false;
        for (k, slot_c) in c.iter_mut().enumerate().take(coords) {
            let (x, u) = word(r, k);
            *slot_c = x;
            unknown |= u;
        }
        let mip = if image.flags.has(ImageFlags::MIP) { word(r, coords).0 } else { 0 };
        let key = |index: u32, comp: u32| (IMAGE, (slot as u64) << 32 | (index as u64) << 2 | comp as u64);
        let initial = |index: u32, comp: u32| Cell { value: texture::stored(r.world, slot, format, index, comp), undefined: false };
        match image.action {
            ImageAction::Size => {
                let m = word(r, 0).0;
                if m != 0 {
                    r.doubt("size of a missing mip level");
                }
                let [w, h, d] = texture::size(image.dim);
                let parts = match image.dim {
                    0 => [w, 1, 1, 1],
                    1 => [w, h, 1, 1],
                    _ => [w, h, d, 1],
                };
                let picked: Vec<u32> = (0..4).filter(|b| image.dmask >> b & 1 == 1).map(|b| parts[b]).collect();
                for (k, &x) in picked.iter().enumerate().take(r.width(v)) {
                    r.set(v, k, l, x, false);
                }
            }
            ImageAction::Load => {
                let index = if mip == 0 { texture::texel(image.dim, c) } else { None };
                let mut comps = [0u32; 4];
                let mut u = unknown;
                if let Some(index) = index {
                    for (k, comp) in comps.iter_mut().enumerate() {
                        let stored = if (k as u32) < format.components() {
                            let cell = r.memory.get(&key(index, k as u32)).copied().unwrap_or_else(|| initial(index, k as u32));
                            u |= cell.undefined;
                            texture::read(format, cell.value)
                        } else if k == 3 {
                            1f32.to_bits()
                        } else {
                            0
                        };
                        *comp = stored;
                    }
                }
                let picked: Vec<u32> = (0..4).filter(|b| image.dmask >> b & 1 == 1).map(|b| comps[b]).collect();
                if std::env::var("IMAGE_TRACE").is_ok() && l < 4 {
                    eprintln!("load v{} slot {slot} {format:?} dim {} coords {c:?} mip {mip} lane {l} -> {picked:x?}", v.0, image.dim);
                }
                let out: Vec<u32> = if half {
                    picked.chunks(2).map(|p| super::lanes::to_f16(f32::from_bits(p[0]), false) | p.get(1).map_or(0, |&h| super::lanes::to_f16(f32::from_bits(h), false) << 16)).collect()
                } else {
                    picked
                };
                for (k, &x) in out.iter().enumerate().take(r.width(v)) {
                    r.set(v, k, l, x, u);
                }
            }
            ImageAction::Store if active => {
                let Some(index) = texture::texel(image.dim, c).filter(|_| mip == 0) else { continue };
                if unknown {
                    r.doubt("image write at an undefined location");
                }
                let first = rest.len().saturating_sub(data);
                let words: Vec<(u32, bool)> = rest[first..first + data].iter().map(|&x| (r.get(x, 0, l), r.undefined(x, 0, l))).collect();
                let values: Vec<(u32, bool)> = if half {
                    (0..n).map(|k| (super::lanes::from_f16((words[k / 2].0 >> (16 * (k % 2))) & 0xFFFF).to_bits(), words[k / 2].1)).collect()
                } else {
                    words
                };
                let mut it = values.into_iter();
                for comp in 0..format.components() {
                    let (x, u) = if image.dmask >> comp & 1 == 1 { it.next().unwrap_or((0, false)) } else { (0, false) };
                    r.store_plain(key(index, comp), Cell { value: texture::write(format, x), undefined: u });
                }
            }
            ImageAction::Atomic { op, .. } if active => {
                let Some(index) = texture::texel(image.dim, c) else { continue };
                if format != Format::R32Uint {
                    r.doubt("image atomic on a slot also used otherwise");
                    continue;
                }
                let first = rest.len().saturating_sub(data);
                let operands: Vec<(u32, bool)> = rest[first..first + data].iter().map(|&x| (r.get(x, 0, l), r.undefined(x, 0, l))).collect();
                let old = r.memory.get(&key(index, 0)).copied().unwrap_or_else(|| initial(index, 0));
                let compare = operands.get(1).map(|o| o.0 as u64);
                let new = atomic(op, old.value as u64, operands[0].0 as u64, compare, false) as u32;
                let u = old.undefined || operands.iter().any(|o| o.1) || unknown;
                r.store(key(index, 0), Cell { value: new, undefined: u });
                if r.width(v) > 0 {
                    r.set(v, 0, l, old.value, old.undefined);
                }
            }
            _ => {}
        }
    }
}

pub fn image(r: &mut Run, v: Value, image: Image, mask: u64) {
    if r.world.gpu.as_ref().is_some_and(|g| !g.descriptors.is_empty()) {
        return view_image(r, v, image, mask);
    }
    let args = r.f.args(v).to_vec();
    let inputs = &args[..args.len() - 1];
    let data = match image.action {
        ImageAction::Store | ImageAction::Atomic { .. } => {
            let n = image.dmask.count_ones() as usize;
            if image.flags.has(ImageFlags::HALF_DATA) { n.div_ceil(2) } else { n }
        }
        _ => 0,
    }
    .min(inputs.len().saturating_sub(8));
    let location = &inputs[..inputs.len() - data];
    match image.action {
        ImageAction::Load | ImageAction::Store | ImageAction::Atomic { .. } => {
            for l in each(mask) {
                let active = r.get(args[args.len() - 1], 0, l) != 0;
                let unknown = location.iter().any(|&a| r.undefined(a, 0, l));
                if unknown && active && image.action != ImageAction::Load {
                    r.doubt("image write at an undefined location");
                }
                let place = location.iter().fold(0x1AA6E, |h, &a| super::world::mix(h ^ r.get(a, 0, l) as u64));
                let key = |k: usize| (IMAGE, super::world::mix(place ^ k as u64));
                match image.action {
                    ImageAction::Load => {
                        for k in 0..r.width(v) {
                            let c = r.load(key(k));
                            r.set(v, k, l, c.value, c.undefined || unknown);
                        }
                    }
                    ImageAction::Store if active => {
                        for (k, &d) in inputs[inputs.len() - data..].iter().enumerate() {
                            let cell = Cell { value: r.get(d, 0, l), undefined: r.undefined(d, 0, l) };
                            r.store(key(k), cell);
                        }
                    }
                    ImageAction::Atomic { op, .. } if active => {
                        let operands = &inputs[inputs.len() - data..];
                        let old = r.load(key(0));
                        let x = operands.first().map_or(0, |&d| r.get(d, 0, l)) as u64;
                        let compare = operands.get(1).map(|&d| r.get(d, 0, l) as u64);
                        let new = atomic(op, old.value as u64, x, compare, false) as u32;
                        let undefined = old.undefined || operands.iter().any(|&d| r.undefined(d, 0, l));
                        r.store(key(0), Cell { value: new, undefined });
                        if r.width(v) > 0 {
                            r.set(v, 0, l, old.value, old.undefined);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {
            let action = match image.action {
                ImageAction::Sample => 0,
                ImageAction::Gather => 1,
                ImageAction::Lod => 2,
                ImageAction::Size => 3,
                _ => 4,
            };
            let parts = [9, image.dim as u64, image.dmask as u64, image.flags.0 as u64, action];
            r.made_up(v, mask, &parts, inputs);
        }
    }
}

pub fn set_register(r: &mut Run, field: HardwareField, value: Value, mask: u64) {
    let Some(l) = each(mask).next() else { return };
    let key = (REGISTER, field.register as u64);
    let old = r.load(key);
    let bits = if field.size >= 32 { u32::MAX } else { (1u32 << field.size) - 1 } << field.offset;
    let x = (r.get(value, 0, l) << field.offset) & bits;
    r.store(key, Cell { value: old.value & !bits | x, undefined: old.undefined || r.undefined(value, 0, l) });
}

pub fn get_register(r: &mut Run, v: Value, field: HardwareField, mask: u64) {
    let c = r.load((REGISTER, field.register as u64));
    let bits = if field.size >= 32 { u32::MAX } else { (1u32 << field.size) - 1 };
    for l in each(mask) {
        r.set(v, 0, l, (c.value >> field.offset) & bits, c.undefined);
    }
}
