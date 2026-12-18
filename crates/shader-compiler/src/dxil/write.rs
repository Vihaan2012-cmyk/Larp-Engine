use super::bitstream::{signed, Abbrev, AbbrevOp, BitWriter};
use super::function::{Body, Inst};
use super::module::{Attrs, Constant, GlobalKind, Metadata, Module, Value};
use super::types::{Type, TypeId};

const MODULE: u32 = 8;
const PARAMATTR: u32 = 9;
const PARAMATTR_GROUP: u32 = 10;
const CONSTANTS: u32 = 11;
const FUNCTION: u32 = 12;
const VALUE_SYMTAB: u32 = 14;
const METADATA: u32 = 15;
const TYPES: u32 = 17;

const TRIPLE: &str = "dxil-ms-dx";
const DATALAYOUT: &str = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64";


/// Nanoseconds spent optimizing and writing modules.
pub static WRITE_TIMES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub fn bitcode(module: &mut Module) -> Vec<u8> {
    let started = std::time::Instant::now();
    super::optimize::optimize(module);
    WRITE_TIMES[0].fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let out = bitcode_unoptimized(module);
    WRITE_TIMES[1].fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    out
}

fn bitcode_unoptimized(module: &mut Module) -> Vec<u8> {
    module.types.get(Type::Label);
    module.types.get(Type::Metadata);
    let order = global_order(module);
    map_types(module, &order);
    let mut w = BitWriter::new();
    for b in [b'B', b'C'] {
        w.fixed(b as u64, 8);
    }
    for nibble in [0x0, 0xC, 0xE, 0xD] {
        w.fixed(nibble, 4);
    }
    w.enter(MODULE, 3);
    w.record(1, &[1]);
    let abbrevs = function_abbrevs(module);
    w.blockinfo(FUNCTION, &abbrevs);
    let attr_lists = attributes(&mut w, module, &order);
    types(&mut w, module);
    w.record(2, &chars(TRIPLE));
    w.record(3, &chars(DATALAYOUT));
    globals(&mut w, module, &order, &attr_lists);
    let ids = Ids { global: order.ids.clone(), constants: order.constant_ids.clone(), count: order.constants.len() as u32 + order.functions.len() as u32 + order.variables.len() as u32 };
    constants(&mut w, module, &ids, &order.constants);
    metadata(&mut w, module, &ids);
    symbols(&mut w, module, &ids);
    for &g in &order.functions {
        if let GlobalKind::Function { body: Some(b), .. } = module.globals[g as usize].kind {
            function(&mut w, module, &module.bodies[b], &ids, &abbrevs);
        }
    }
    w.exit();
    w.finish()
}

struct Order {
    ids: Vec<u32>,
    functions: Vec<u32>,
    variables: Vec<u32>,
    constant_ids: Vec<u32>,
    constants: Vec<u32>,
}

/// The globals and constants something uses, and their value ids (variables, then functions, then constants).
fn global_order(module: &Module) -> Order {
    let (globals, constants) = used(module);
    let mut ids = vec![u32::MAX; module.globals.len()];
    let mut next = 0;
    let mut functions = Vec::new();
    let mut variables = Vec::new();
    for pass in 0..2 {
        for (i, g) in module.globals.iter().enumerate() {
            let variable = matches!(g.kind, GlobalKind::Variable { .. });
            if globals[i] && variable == (pass == 0) {
                ids[i] = next;
                next += 1;
                if variable { variables.push(i as u32) } else { functions.push(i as u32) }
            }
        }
    }
    let mut constant_ids = vec![u32::MAX; module.constants.len()];
    let mut kept = Vec::new();
    for (c, &on) in constants.iter().enumerate() {
        if on {
            constant_ids[c] = next + kept.len() as u32;
            kept.push(c as u32);
        }
    }
    Order { ids, functions, variables, constant_ids, constants: kept }
}

fn used(module: &Module) -> (Vec<bool>, Vec<bool>) {
    let mut globals = vec![false; module.globals.len()];
    let mut constants = vec![false; module.constants.len()];
    let mark = |v: Value, globals: &mut Vec<bool>, constants: &mut Vec<bool>| match v {
        Value::Global(g) => globals[g as usize] = true,
        Value::Constant(c) => constants[c as usize] = true,
        _ => {}
    };
    for (i, g) in module.globals.iter().enumerate() {
        if let GlobalKind::Function { body: Some(_), .. } = g.kind {
            globals[i] = true;
        }
    }
    for body in &module.bodies {
        for &i in body.blocks.iter().flatten() {
            let mut inst = body.insts[i as usize].clone();
            if let Inst::Call { function, .. } = inst {
                globals[function as usize] = true;
            }
            for v in super::optimize::operands_of(&mut inst) {
                mark(*v, &mut globals, &mut constants);
            }
        }
    }
    for md in &module.metadata {
        if let Metadata::Value(_, v) = md {
            mark(*v, &mut globals, &mut constants);
        }
    }
    for (i, g) in module.globals.iter().enumerate() {
        if let GlobalKind::Variable { init: Some(c), .. } = g.kind
            && globals[i]
        {
            constants[c as usize] = true;
        }
    }
    for c in (0..module.constants.len()).rev() {
        if constants[c]
            && let Constant::Aggregate(_, elements) = &module.constants[c]
        {
            elements.iter().for_each(|&x| constants[x as usize] = true);
        }
    }
    (globals, constants)
}

struct Ids {
    global: Vec<u32>,
    constants: Vec<u32>,
    count: u32,
}

impl Ids {
    fn module(&self, v: Value) -> u32 {
        match v {
            Value::Global(g) => self.global[g as usize],
            Value::Constant(c) => self.constants[c as usize],
            other => panic!("{other:?} is not a module value"),
        }
    }
}

fn chars(s: &str) -> Vec<u64> {
    s.bytes().map(u64::from).collect()
}

fn attributes(w: &mut BitWriter, module: &Module, order: &Order) -> Vec<Attrs> {
    let mut lists: Vec<Attrs> = Vec::new();
    for g in module.globals.iter().enumerate().filter(|(i, _)| order.ids[*i] != u32::MAX).map(|(_, g)| g) {
        if let GlobalKind::Function { attrs, .. } = g.kind {
            if attrs.0 != 0 && !lists.contains(&attrs) {
                lists.push(attrs);
            }
        }
    }
    if lists.is_empty() {
        return lists;
    }
    w.enter(PARAMATTR_GROUP, 3);
    for (i, a) in lists.iter().enumerate() {
        let mut ops = vec![i as u64 + 1, 0xFFFF_FFFF];
        for (flag, kind) in [(Attrs::NODUPLICATE, 12), (Attrs::NOUNWIND, 18), (Attrs::READNONE, 20), (Attrs::READONLY, 21)] {
            if a.0 & flag.0 != 0 {
                ops.extend([0, kind]);
            }
        }
        w.record(3, &ops);
    }
    w.exit();
    w.enter(PARAMATTR, 3);
    for i in 0..lists.len() {
        w.record(2, &[i as u64 + 1]);
    }
    w.exit();
    lists
}

fn types(w: &mut BitWriter, module: &Module) {
    let all = module.types.all();
    let kept = TYPE_MAP.with(|m| m.borrow().iter().filter(|&&x| x != u64::MAX).count());
    w.enter(TYPES, 4);
    w.record(1, &[kept as u64]);
    let id = |t: &TypeId| tid(*t);
    for (k, ty) in all.iter().enumerate() {
        if TYPE_MAP.with(|m| m.borrow()[k]) == u64::MAX {
            continue;
        }
        match ty {
            Type::Void => w.record(2, &[]),
            Type::Float => w.record(3, &[]),
            Type::Double => w.record(4, &[]),
            Type::Label => w.record(5, &[]),
            Type::Int(bits) => w.record(7, &[*bits as u64]),
            Type::Pointer(to, space) => w.record(8, &[id(to), *space as u64]),
            Type::Half => w.record(10, &[]),
            Type::Array(n, of) => w.record(11, &[*n, id(of)]),
            Type::Vector(n, of) => w.record(12, &[*n as u64, id(of)]),
            Type::Metadata => w.record(16, &[]),
            Type::Struct { name: None, fields } => {
                let ops: Vec<u64> = std::iter::once(0).chain(fields.iter().map(id)).collect();
                w.record(18, &ops);
            }
            Type::Struct { name: Some(name), fields } => {
                w.record(19, &chars(name));
                let ops: Vec<u64> = std::iter::once(0).chain(fields.iter().map(id)).collect();
                w.record(20, &ops);
            }
            Type::Function { ret, params } => {
                let ops: Vec<u64> = [0, id(ret)].into_iter().chain(params.iter().map(id)).collect();
                w.record(21, &ops);
            }
        }
    }
    w.exit();
}

fn globals(w: &mut BitWriter, module: &Module, order: &Order, attr_lists: &[Attrs]) {
    for &v in &order.variables {
        if let GlobalKind::Variable { ty, space, align, init } = module.globals[v as usize].kind {
            let constant = init.is_some() as u64;
            let linkage = if init.is_some() { 3 } else { 0 };
            let init = init.map_or(0, |c| order.constant_ids[c as usize] as u64 + 1);
            let align = if align == 0 { 0 } else { align.trailing_zeros() as u64 + 1 };
            w.record(7, &[tid(ty), (space as u64) << 2 | 2 | constant, init, linkage, align, 0, 0, 0, constant, 0, 0, 0]);
        }
    }
    for &f in &order.functions {
        if let GlobalKind::Function { ty, attrs, body } = module.globals[f as usize].kind {
            let list = attr_lists.iter().position(|a| *a == attrs).map_or(0, |i| i as u64 + 1);
            let proto = body.is_none() as u64;
            let linkage = if body.is_some() && module.globals[f as usize].name != "main" { 3 } else { 0 };
            w.record(8, &[tid(ty), 0, proto, linkage, list, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
    }
}

fn constants(w: &mut BitWriter, module: &Module, ids: &Ids, kept: &[u32]) {
    if kept.is_empty() {
        return;
    }
    w.enter(CONSTANTS, 4);
    let t = type_bits();
    let abbrevs = [
        Abbrev(vec![AbbrevOp::Literal(1), AbbrevOp::Fixed(t)]),
        Abbrev(vec![AbbrevOp::Literal(4), AbbrevOp::Vbr(8)]),
        Abbrev(vec![AbbrevOp::Literal(6), AbbrevOp::Fixed(32)]),
        Abbrev(vec![AbbrevOp::Literal(3)]),
        Abbrev(vec![AbbrevOp::Literal(7), AbbrevOp::Array(Box::new(AbbrevOp::Vbr(6)))]),
    ];
    w.define_all(&abbrevs);
    let mut current = None;
    for c in kept.iter().map(|&k| &module.constants[k as usize]) {
        let ty = c.ty();
        if current != Some(ty) {
            w.emit(&abbrevs, 1, &[tid(ty)]);
            current = Some(ty);
        }
        match c {
            Constant::Null(_) => w.record(2, &[]),
            Constant::Undef(_) => w.emit(&abbrevs, 3, &[]),
            Constant::Int(t, v) => {
                let bits = module.types.bits(*t);
                let value = if bits == 64 { *v as i64 } else { ((*v << (64 - bits)) as i64) >> (64 - bits) };
                w.emit(&abbrevs, 4, &[signed(value)]);
            }
            Constant::Float(_, bits) => w.emit(&abbrevs, 6, &[*bits]),
            Constant::Aggregate(_, elements) => {
                let ops: Vec<u64> = elements.iter().map(|&e| ids.constants[e as usize] as u64).collect();
                w.emit(&abbrevs, 7, &ops);
            }
        }
    }
    w.exit();
}

fn metadata(w: &mut BitWriter, module: &Module, ids: &Ids) {
    if module.metadata.is_empty() && module.named.is_empty() {
        return;
    }
    w.enter(METADATA, 4);
    let byte = || AbbrevOp::Array(Box::new(AbbrevOp::Fixed(8)));
    let list = || AbbrevOp::Array(Box::new(AbbrevOp::Vbr(6)));
    let abbrevs = [
        Abbrev(vec![AbbrevOp::Literal(1), byte()]),
        Abbrev(vec![AbbrevOp::Literal(2), AbbrevOp::Fixed(type_bits()), AbbrevOp::Vbr(6)]),
        Abbrev(vec![AbbrevOp::Literal(3), list()]),
        Abbrev(vec![AbbrevOp::Literal(4), byte()]),
        Abbrev(vec![AbbrevOp::Literal(10), list()]),
    ];
    w.define_all(&abbrevs);
    for m in &module.metadata {
        match m {
            Metadata::String(s) => w.emit(&abbrevs, 1, &chars(s)),
            Metadata::Value(ty, v) => w.emit(&abbrevs, 2, &[tid(*ty), ids.module(*v) as u64]),
            Metadata::Node(items) => {
                let ops: Vec<u64> = items.iter().map(|m| m.map_or(0, |m| m.0 as u64 + 1)).collect();
                w.emit(&abbrevs, 3, &ops);
            }
        }
    }
    for (name, nodes) in &module.named {
        w.emit(&abbrevs, 4, &chars(name));
        let ops: Vec<u64> = nodes.iter().map(|m| m.0 as u64).collect();
        w.emit(&abbrevs, 10, &ops);
    }
    w.exit();
}

fn symbols(w: &mut BitWriter, module: &Module, ids: &Ids) {
    w.enter(VALUE_SYMTAB, 4);
    let abbrevs = [Abbrev(vec![AbbrevOp::Literal(1), AbbrevOp::Vbr(8), AbbrevOp::Array(Box::new(AbbrevOp::Char6))])];
    w.define_all(&abbrevs);
    for (i, g) in module.globals.iter().enumerate().filter(|(i, _)| ids.global[*i] != u32::MAX) {
        let mut ops = vec![ids.global[i] as u64];
        ops.extend(chars(&g.name));
        w.emit(&abbrevs, 1, &ops);
    }
    w.exit();
}

struct Numbering<'a> {
    module: &'a Module,
    ids: &'a Ids,
    args: u32,
    first: u32,
    inst_ids: Vec<u32>,
    types: &'a [Option<TypeId>],
}

impl Numbering<'_> {
    fn id(&self, v: Value) -> u32 {
        match v {
            Value::Global(_) | Value::Constant(_) => self.ids.module(v),
            Value::Arg(a) => self.first - self.args + a,
            Value::Inst(i) => self.inst_ids[i as usize],
        }
    }

    fn ty(&self, v: Value, body: &Body) -> TypeId {
        match v {
            Value::Global(g) => self.module.global_type(g),
            Value::Constant(c) => self.module.constant_type(c),
            Value::Inst(i) => self.types[i as usize].expect("valueless operand"),
            Value::Arg(a) => match self.module.types.of(body.ty) {
                Type::Function { params, .. } => params[a as usize],
                _ => unreachable!(),
            },
        }
    }
}

/// Abbreviations for the instructions programs are made of (ids 4 on in every function block).
fn function_abbrevs(_module: &Module) -> Vec<Abbrev> {
    use AbbrevOp::*;
    let kept = TYPE_MAP.with(|m| m.borrow().iter().filter(|&&x| x != u64::MAX).count());
    let t = (usize::BITS - kept.leading_zeros()).max(1);
    let arr = |e: AbbrevOp| Array(Box::new(e));
    vec![
        Abbrev(vec![Literal(2), Vbr(6), Vbr(6), Fixed(4)]),
        Abbrev(vec![Literal(2), Vbr(6), Vbr(6), Fixed(4), Fixed(7)]),
        Abbrev(vec![Literal(3), Vbr(6), Fixed(t), Fixed(4)]),
        Abbrev(vec![Literal(28), Vbr(6), Vbr(6), Fixed(6)]),
        Abbrev(vec![Literal(29), Vbr(6), Vbr(6), Vbr(6)]),
        Abbrev(vec![Literal(26), Vbr(6), Vbr(4)]),
        Abbrev(vec![Literal(34), Literal(0), Literal(1 << 15), Fixed(t), arr(Vbr(6))]),
        Abbrev(vec![Literal(11), Vbr(6)]),
        Abbrev(vec![Literal(11), Vbr(6), Vbr(6), Vbr(6)]),
        Abbrev(vec![Literal(10)]),
        Abbrev(vec![Literal(16), Fixed(t), arr(Vbr(6))]),
        Abbrev(vec![Literal(20), Vbr(6), Fixed(t), Vbr(4), Fixed(1)]),
        Abbrev(vec![Literal(44), Vbr(6), Vbr(6), Vbr(4), Fixed(1)]),
        Abbrev(vec![Literal(43), Fixed(1), Fixed(t), arr(Vbr(6))]),
    ]
}

const FUNCTION_WIDTH: u32 = 5;

/// When set, instructions written and their bits, by the tag of what produced them.
pub static SIZES: std::sync::Mutex<Option<std::collections::HashMap<u16, (u64, u64)>>> = std::sync::Mutex::new(None);

fn function(w: &mut BitWriter, module: &Module, body: &Body, ids: &Ids, abbrevs: &[Abbrev]) {
    let args = match module.types.of(body.ty) {
        Type::Function { params, .. } => params.len() as u32,
        _ => unreachable!(),
    };
    let first = ids.count + args;
    let mut inst_ids = vec![0; body.insts.len()];
    let mut next = first;
    for &i in body.blocks.iter().flatten() {
        inst_ids[i as usize] = next;
        if body.types[i as usize].is_some() {
            next += 1;
        }
    }
    let n = Numbering { module, ids, args, first, inst_ids, types: &body.types };
    w.enter(FUNCTION, FUNCTION_WIDTH);
    let mut record: Vec<u64> = Vec::with_capacity(16);
    w.record(1, &[body.blocks.len() as u64]);
    let mut ops: Vec<u64> = Vec::with_capacity(16);
    let plain = std::env::var("DXIL_PLAIN").is_ok();
    let mut profile = SIZES.lock().unwrap().is_some().then(std::collections::HashMap::<u16, (u64, u64)>::new);
    for &i in body.blocks.iter().flatten() {
        let start = w.bits();
        let inst = &body.insts[i as usize];
        let here = n.inst_ids[i as usize];
        ops.clear();
        let rel = |v: Value| here.wrapping_sub(n.id(v)) as u64;
        let typed = |ops: &mut Vec<u64>, v: Value| {
            let id = n.id(v);
            assert!(id < here, "forward reference outside a phi");
            ops.push(here.wrapping_sub(id) as u64);
        };
        let code = match inst {
            Inst::Binary { op, lhs, rhs, flags } => {
                typed(&mut ops, *lhs);
                ops.extend([rel(*rhs), *op as u64]);
                if *flags != 0 {
                    ops.push(*flags as u64);
                }
                2
            }
            Inst::Cast { op, value, to } => {
                typed(&mut ops, *value);
                ops.extend([tid(*to), *op as u64]);
                3
            }
            Inst::Compare { pred, lhs, rhs } => {
                typed(&mut ops, *lhs);
                ops.extend([rel(*rhs), *pred as u64]);
                28
            }
            Inst::Select { cond, then, otherwise } => {
                typed(&mut ops, *then);
                ops.push(rel(*otherwise));
                typed(&mut ops, *cond);
                29
            }
            Inst::ExtractValue { aggregate, index } => {
                typed(&mut ops, *aggregate);
                ops.push(*index as u64);
                26
            }
            Inst::Call { function, args } => {
                let fty = module.function_type(*function);
                ops.extend([0, 1 << 15, tid(fty)]);
                typed(&mut ops, Value::Global(*function));
                for a in args {
                    assert!(n.id(*a) < here, "forward reference outside a phi");
                    ops.push(rel(*a));
                }
                34
            }
            Inst::Phi { ty, incoming } => {
                ops.push(tid(*ty));
                for (v, b) in incoming {
                    ops.extend([signed(here as i64 - n.id(*v) as i64), *b as u64]);
                }
                16
            }
            Inst::Load { ptr, ty, align } => {
                typed(&mut ops, *ptr);
                ops.extend([tid(*ty), log_align(*align), 0]);
                20
            }
            Inst::Store { ptr, value, align } => {
                typed(&mut ops, *ptr);
                typed(&mut ops, *value);
                ops.extend([log_align(*align), 0]);
                44
            }
            Inst::Gep { ty, ptr, indices } => {
                ops.extend([1, tid(*ty)]);
                typed(&mut ops, *ptr);
                for v in indices {
                    typed(&mut ops, *v);
                }
                43
            }
            Inst::AtomicRmw { op, ptr, value } => {
                typed(&mut ops, *ptr);
                ops.extend([rel(*value), *op as u64, 0, 6, 1]);
                38
            }
            Inst::CmpXchg { ptr, compare, new } => {
                typed(&mut ops, *ptr);
                typed(&mut ops, *compare);
                ops.extend([rel(*new), 0, 6, 1, 6, 0]);
                46
            }
            Inst::Br { target } => {
                ops.push(*target as u64);
                11
            }
            Inst::CondBr { cond, then, otherwise } => {
                ops.extend([*then as u64, *otherwise as u64, rel(*cond)]);
                11
            }
            Inst::Switch { value, default, cases } => {
                ops.extend([tid(n.ty(*value, body)), rel(*value), *default as u64]);
                for (c, b) in cases {
                    ops.extend([n.id(*c) as u64, *b as u64]);
                }
                12
            }
            Inst::Ret { value } => {
                if let Some(v) = value {
                    typed(&mut ops, *v);
                }
                10
            }
            Inst::Unreachable => 15,
        };
        record.clear();
        record.push(code as u64);
        record.extend_from_slice(&ops);
        match abbrevs.iter().position(|a| !plain && a.fits(&record)) {
            Some(k) => w.abbreviated(4 + k as u32, &abbrevs[k], &record),
            None => w.record(code, &ops),
        }
        if let Some(p) = &mut profile {
            let tag = match (body.tags.get(i as usize).copied().unwrap_or(0), inst) {
                (0, Inst::Phi { .. }) => u16::MAX,
                (0, Inst::Br { .. } | Inst::CondBr { .. } | Inst::Switch { .. }) => u16::MAX - 1,
                (0, Inst::Call { .. }) => u16::MAX - 2,
                (0, Inst::Cast { .. }) => u16::MAX - 3,
                (t, _) => t,
            };
            let entry = p.entry(tag).or_default();
            entry.0 += 1;
            entry.1 += w.bits() - start;
        }
    }
    w.exit();
    if let Some(p) = profile
        && let Some(all) = SIZES.lock().unwrap().as_mut()
    {
        for (tag, (n, bits)) in p {
            let entry = all.entry(tag).or_default();
            entry.0 += n;
            entry.1 += bits;
        }
    }
}

fn log_align(align: u32) -> u64 {
    if align == 0 { 0 } else { align.trailing_zeros() as u64 + 1 }
}

thread_local! {
    static TYPE_MAP: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The written id of a type (only types something uses are written).
fn tid(t: TypeId) -> u64 {
    TYPE_MAP.with(|m| {
        let id = m.borrow()[t.0 as usize];
        debug_assert!(id != u64::MAX, "type {t:?} not kept");
        id
    })
}

fn map_types(module: &Module, order: &Order) {
    let all = module.types.all();
    let mut used = vec![false; all.len()];
    fn mark(t: TypeId, all: &[Type], used: &mut [bool]) {
        if std::mem::replace(&mut used[t.0 as usize], true) {
            return;
        }
        match &all[t.0 as usize] {
            Type::Pointer(to, _) | Type::Array(_, to) | Type::Vector(_, to) => mark(*to, all, used),
            Type::Struct { fields, .. } => fields.iter().for_each(|f| mark(*f, all, used)),
            Type::Function { ret, params } => {
                mark(*ret, all, used);
                params.iter().for_each(|p| mark(*p, all, used));
            }
            _ => {}
        }
    }
    for (i, g) in module.globals.iter().enumerate() {
        if order.ids[i] == u32::MAX {
            continue;
        }
        let ty = match g.kind {
            GlobalKind::Function { ty, .. } => ty,
            GlobalKind::Variable { ty, .. } => ty,
        };
        mark(ty, all, &mut used);
        mark(module.global_type(i as u32), all, &mut used);
    }
    for &c in &order.constants {
        mark(module.constants[c as usize].ty(), all, &mut used);
    }
    for m in &module.metadata {
        if let Metadata::Value(t, _) = m {
            mark(*t, all, &mut used);
        }
    }
    for body in &module.bodies {
        mark(body.ty, all, &mut used);
        for &i in body.blocks.iter().flatten() {
            if let Some(t) = body.types[i as usize] {
                mark(t, all, &mut used);
            }
            match &body.insts[i as usize] {
                Inst::Cast { to, .. } => mark(*to, all, &mut used),
                Inst::Phi { ty, .. } | Inst::Load { ty, .. } | Inst::Gep { ty, .. } => mark(*ty, all, &mut used),
                _ => {}
            }
        }
    }
    let mut next = 0u64;
    let map: Vec<u64> = used
        .iter()
        .map(|&u| {
            if u {
                next += 1;
                next - 1
            } else {
                u64::MAX
            }
        })
        .collect();
    TYPE_MAP.with(|m| *m.borrow_mut() = map);
}

fn type_bits() -> u32 {
    let kept = TYPE_MAP.with(|m| m.borrow().iter().filter(|&&x| x != u64::MAX).count());
    (usize::BITS - kept.leading_zeros()).max(1)
}
