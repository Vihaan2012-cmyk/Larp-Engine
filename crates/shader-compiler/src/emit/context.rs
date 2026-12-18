use crate::dxil::function::{BinOp, Builder, CastOp, Inst, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops::{self, Op as DxOp};
use crate::dxil::types::TypeId;
use crate::ir::{Function, Value};

use super::{Error, Features, Target};

#[derive(Clone, Copy)]
pub struct Types {
    pub void: TypeId,
    pub i1: TypeId,
    pub i8: TypeId,
    pub i32: TypeId,
    pub i64: TypeId,
    pub f16: TypeId,
    pub f32: TypeId,
    pub f64: TypeId,
    pub handle: TypeId,
    pub props: TypeId,
    pub bind: TypeId,
    pub resret_i32: TypeId,
    pub resret_f32: TypeId,
    pub cbufret_i32: TypeId,
    pub four_i32: TypeId,
    pub split_double: TypeId,
}

impl Types {
    fn new(m: &mut crate::dxil::module::Module) -> Self {
        let t = &mut m.types;
        let (void, i1, i8, i32, i64) = (t.void(), t.i1(), t.i8(), t.i32(), t.i64());
        let (f16, f32, f64) = (t.f16(), t.f32(), t.f64());
        let i8p = t.pointer(i8, 0);
        Self {
            void,
            i1,
            i8,
            i32,
            i64,
            f16,
            f32,
            f64,
            handle: t.named("dx.types.Handle", vec![i8p]),
            props: t.named("dx.types.ResourceProperties", vec![i32, i32]),
            bind: t.named("dx.types.ResBind", vec![i32, i32, i32, i8]),
            resret_i32: t.named("dx.types.ResRet.i32", vec![i32, i32, i32, i32, i32]),
            resret_f32: t.named("dx.types.ResRet.f32", vec![f32, f32, f32, f32, i32]),
            cbufret_i32: t.named("dx.types.CBufRet.i32", vec![i32; 4]),
            four_i32: t.named("dx.types.fouri32", vec![i32; 4]),
            split_double: t.named("dx.types.splitdouble", vec![i32, i32]),
        }
    }
}

#[derive(Clone)]
pub enum Lowered {
    Missing,
    One(V),
    Many(Vec<V>),
}

pub struct Emitter<'a, 'm> {
    pub f: &'a Function,
    pub b: Builder<'m>,
    pub t: Types,
    pub target: &'a Target,
    pub uniform: Vec<bool>,
    pub values: Vec<Lowered>,
    pub blocks: Vec<u32>,
    pub features: Features,
    pub root: Option<V>,
    pub words: super::abi::Words,
    pub lane: Option<V>,
    pub half: Option<V>,
    pub flat_id: Option<V>,
    pub lds: Option<(u32, u32)>,
    pub format_table: Option<u32>,
    pub code_table: Option<u32>,
    pub chunks: std::collections::HashMap<(V, V, V, u32), V>,
    pub handles: std::collections::HashMap<(V, bool), V>,
    pub chunk_block: u32,
    pub io: Option<super::pixel::Io>,
    pub floats: Vec<bool>,
    pub addresses: std::collections::HashMap<Value, Value>,
    pub subroutines: std::collections::HashMap<&'static str, u32>,
    pub exchange: Option<super::exchange::Record>,
    /// Wave64 operations that must trade between halves (see `exchange::trading`).
    pub trading: std::collections::HashSet<crate::ir::Value>,
    /// Whether the group's threads share memory at all (shared memory, or writes another thread could read):
    /// without that, a barrier orders nothing.
    pub shares: bool,
    /// Console lanes each PC thread runs one after another (a mesh group of 32 threads looping over its halves).
    pub lanes: u32,
    /// First-lane reads the lower half's round passes to the upper half's (through group memory, per thread).
    pub carried: Vec<crate::ir::Value>,
    /// Whether a carried read sits in a loop (slots per run, see `carry`).
    pub carry_loops: bool,
    /// Whether the program never writes memory: equal reads see equal values.
    pub still: bool,
    pub lane_loop: Option<super::flow::LaneLoop>,
}

impl<'a, 'm> Emitter<'a, 'm> {
    pub fn new(f: &'a Function, module: &'m mut crate::dxil::module::Module, target: &'a Target, uniform: Vec<bool>) -> Self {
        let t = Types::new(module);
        let main = module.types.function(t.void, vec![]);
        Self {
            f,
            b: Builder::new(module, main),
            t,
            target,
            uniform,
            values: (0..f.nodes.len()).map(|_| Lowered::Missing).collect(),
            blocks: Vec::new(),
            features: Features::default(),
            root: None,
            words: Default::default(),
            lane: None,
            half: None,
            flat_id: None,
            lds: None,
            format_table: None,
            code_table: None,
            chunks: Default::default(),
            handles: Default::default(),
            chunk_block: u32::MAX,
            io: None,
            floats: Vec::new(),
            addresses: Default::default(),
            subroutines: Default::default(),
            exchange: None,
            trading: Default::default(),
            shares: true,
            lanes: 1,
            carried: Vec::new(),
            carry_loops: false,
            still: false,
            lane_loop: None,
        }
    }

    pub fn get(&self, v: Value) -> Result<V, Error> {
        match &self.values[v.0 as usize] {
            Lowered::One(x) => Ok(*x),
            Lowered::Many(_) => Err(Error::Internal(format!("{v:?} is a tuple"))),
            Lowered::Missing => Err(Error::Internal(format!("{v:?} used before it is defined"))),
        }
    }

    pub fn arg(&self, v: Value, i: usize) -> Result<V, Error> {
        self.get(self.f.args(v)[i])
    }

    pub fn args(&self, v: Value) -> Result<Vec<V>, Error> {
        self.f.args(v).iter().map(|&a| self.get(a)).collect()
    }

    pub fn is_uniform(&self, v: Value) -> bool {
        self.uniform[v.0 as usize]
    }

    pub fn u32(&mut self, x: u32) -> V {
        self.b.module.i32(x)
    }

    pub fn f32c(&mut self, x: f32) -> V {
        self.b.module.f32(x.to_bits())
    }

    pub fn bool(&mut self, x: bool) -> V {
        self.b.module.i1(x)
    }

    pub fn i8c(&mut self, x: u8) -> V {
        self.b.module.i8(x)
    }

    pub fn undef(&mut self, ty: TypeId) -> V {
        self.b.module.undef(ty)
    }

    pub fn constant_of(&self, v: V) -> Option<u64> {
        match v {
            V::Constant(c) => match self.b.module.constants[c as usize] {
                crate::dxil::module::Constant::Int(_, x) => Some(x),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn op(&mut self, op: DxOp, overload: Option<TypeId>, ret: TypeId, params: &[TypeId], args: &[V]) -> V {
        let function = ops::declare(self.b.module, op, overload, ret, params.to_vec());
        let code = self.u32(op.code);
        let mut all = Vec::with_capacity(args.len() + 1);
        all.push(code);
        all.extend_from_slice(args);
        self.b.call(function, all)
    }

    pub fn unary(&mut self, op: DxOp, ty: TypeId, x: V) -> V {
        self.op(op, Some(ty), ty, &[ty], &[x])
    }

    pub fn binary_op(&mut self, op: DxOp, ty: TypeId, a: V, b: V) -> V {
        self.op(op, Some(ty), ty, &[ty, ty], &[a, b])
    }

    pub fn tertiary(&mut self, op: DxOp, ty: TypeId, a: V, b: V, c: V) -> V {
        self.op(op, Some(ty), ty, &[ty, ty, ty], &[a, b, c])
    }

    pub fn bin(&mut self, op: BinOp, a: V, b: V) -> V {
        if let (Some(x), Some(y)) = (self.constant_of(a), self.constant_of(b))
            && self.b.type_of(a) == self.t.i32
        {
            let (x, y) = (x as u32, y as u32);
            let r = match op {
                BinOp::Add => Some(x.wrapping_add(y)),
                BinOp::Sub => Some(x.wrapping_sub(y)),
                BinOp::Mul => Some(x.wrapping_mul(y)),
                BinOp::And => Some(x & y),
                BinOp::Or => Some(x | y),
                BinOp::Xor => Some(x ^ y),
                BinOp::Shl if y < 32 => Some(x << y),
                BinOp::LShr if y < 32 => Some(x >> y),
                BinOp::AShr if y < 32 => Some(((x as i32) >> y) as u32),
                _ => None,
            };
            if let Some(r) = r {
                return self.u32(r);
            }
        }
        if self.b.type_of(a) == self.t.i32 {
            let (ca, cb) = (self.constant_of(a).map(|x| x as u32), self.constant_of(b).map(|x| x as u32));
            let identity = match (op, ca, cb) {
                (BinOp::Add | BinOp::Or | BinOp::Xor, Some(0), _) => Some(b),
                (BinOp::Add | BinOp::Sub | BinOp::Or | BinOp::Xor | BinOp::Shl | BinOp::LShr | BinOp::AShr, _, Some(0)) => Some(a),
                (BinOp::And, Some(u32::MAX), _) | (BinOp::Mul, Some(1), _) => Some(b),
                (BinOp::And, _, Some(u32::MAX)) | (BinOp::Mul, _, Some(1)) => Some(a),
                (BinOp::And | BinOp::Mul, Some(0), _) | (BinOp::And | BinOp::Mul, _, Some(0)) => Some(self.u32(0)),
                _ => None,
            };
            if let Some(r) = identity {
                return r;
            }
        }
        self.b.binary(op, a, b)
    }

    pub fn add(&mut self, a: V, b: V) -> V {
        self.bin(BinOp::Add, a, b)
    }

    pub fn and(&mut self, a: V, b: V) -> V {
        self.bin(BinOp::And, a, b)
    }

    pub fn or(&mut self, a: V, b: V) -> V {
        self.bin(BinOp::Or, a, b)
    }

    pub fn shl(&mut self, a: V, b: V) -> V {
        self.bin(BinOp::Shl, a, b)
    }

    pub fn lshr(&mut self, a: V, b: V) -> V {
        self.bin(BinOp::LShr, a, b)
    }

    pub fn and_c(&mut self, a: V, mask: u32) -> V {
        let m = self.u32(mask);
        self.and(a, m)
    }

    pub fn shl_c(&mut self, a: V, by: u32) -> V {
        let s = self.u32(by);
        self.shl(a, s)
    }

    pub fn lshr_c(&mut self, a: V, by: u32) -> V {
        let s = self.u32(by);
        self.lshr(a, s)
    }

    pub fn add_c(&mut self, a: V, x: u32) -> V {
        if x == 0 {
            return a;
        }
        let c = self.u32(x);
        self.add(a, c)
    }

    pub fn cast(&mut self, op: CastOp, v: V, to: TypeId) -> V {
        self.b.cast(op, v, to)
    }

    pub fn icmp(&mut self, pred: Pred, a: V, b: V) -> V {
        if let (Some(x), Some(y)) = (self.constant_of(a), self.constant_of(b))
            && self.b.type_of(a) == self.t.i32
        {
            let (x, y) = (x as u32, y as u32);
            let (sx, sy) = (x as i32, y as i32);
            let r = match pred {
                Pred::Eq => Some(x == y),
                Pred::Ne => Some(x != y),
                Pred::Ult => Some(x < y),
                Pred::Ule => Some(x <= y),
                Pred::Ugt => Some(x > y),
                Pred::Uge => Some(x >= y),
                Pred::Slt => Some(sx < sy),
                Pred::Sle => Some(sx <= sy),
                Pred::Sgt => Some(sx > sy),
                Pred::Sge => Some(sx >= sy),
                _ => None,
            };
            if let Some(r) = r {
                return self.bool(r);
            }
        }
        self.b.compare(pred, a, b)
    }

    pub fn select(&mut self, c: V, a: V, b: V) -> V {
        if let Some(x) = self.constant_of(c)
            && self.b.type_of(c) == self.t.i1
        {
            return if x != 0 { a } else { b };
        }
        if a == b {
            return a;
        }
        self.b.select(c, a, b)
    }

    pub fn not(&mut self, x: V) -> V {
        let ty = self.b.type_of(x);
        let ones = self.b.module.int(ty, u64::MAX);
        self.bin(BinOp::Xor, x, ones)
    }

    pub fn zext(&mut self, x: V, to: TypeId) -> V {
        self.cast(CastOp::ZExt, x, to)
    }

    pub fn to_float(&mut self, x: V) -> V {
        self.cast(CastOp::BitCast, x, self.t.f32)
    }

    /// `x` (an i32) as a float, without a new cast where it is itself the bits of a float or a constant.
    pub fn float_view(&mut self, x: V) -> V {
        match x {
            V::Constant(_) => match self.constant_of(x) {
                Some(bits) => self.f32c(f32::from_bits(bits as u32)),
                None => self.to_float(x),
            },
            V::Inst(id) => match *self.b.inst(id) {
                Inst::Cast { op: CastOp::BitCast, value, .. } if self.b.type_of(value) == self.t.f32 => value,
                _ => self.to_float(x),
            },
            _ => self.to_float(x),
        }
    }

    pub fn to_bits(&mut self, x: V) -> V {
        self.cast(CastOp::BitCast, x, self.t.i32)
    }

    pub fn extract(&mut self, aggregate: V, index: u32) -> V {
        self.b.extract(aggregate, index)
    }

    /// Runs `then` where `cond` holds and `otherwise` elsewhere; returns their values merged.
    pub fn branch(
        &mut self,
        cond: V,
        then: impl FnOnce(&mut Self) -> Result<Vec<V>, Error>,
        otherwise: impl FnOnce(&mut Self) -> Result<Vec<V>, Error>,
    ) -> Result<Vec<V>, Error> {
        let a = self.b.new_block();
        let b = self.b.new_block();
        let join = self.b.new_block();
        self.b.cond_br(cond, a, b);
        self.b.start(a);
        let x = then(self)?;
        let end_a = self.b.current().expect("in a block");
        self.b.br(join);
        self.b.start(b);
        let y = otherwise(self)?;
        let end_b = self.b.current().expect("in a block");
        self.b.br(join);
        self.b.start(join);
        let mut out = Vec::with_capacity(x.len());
        for (p, q) in x.into_iter().zip(y) {
            let ty = self.b.type_of(p);
            let phi = self.b.phi(ty);
            self.b.set_incoming(phi, vec![(p, end_a), (q, end_b)]);
            out.push(phi);
        }
        Ok(out)
    }

    /// Runs `body` only in lanes where `cond` holds; returns its values (undefined in the other lanes).
    pub fn when(&mut self, cond: V, body: impl FnOnce(&mut Self) -> Result<Vec<V>, Error>) -> Result<Vec<V>, Error> {
        if self.constant_of(cond) == Some(1) {
            return body(self);
        }
        let from = self.b.current().expect("inside a block");
        let then = self.b.new_block();
        let join = self.b.new_block();
        self.b.cond_br(cond, then, join);
        self.b.start(then);
        let values = body(self)?;
        let end = self.b.current().expect("body ends inside a block");
        self.b.br(join);
        self.b.start(join);
        let mut out = Vec::with_capacity(values.len());
        for v in values {
            let ty = self.b.type_of(v);
            let undef = self.undef(ty);
            let phi = self.b.phi(ty);
            self.b.set_incoming(phi, vec![(v, end), (undef, from)]);
            out.push(phi);
        }
        Ok(out)
    }

    /// Calls `name`, a pure function of `params` defined on first use by `body`, which must not reach any
    /// value of the calling function.
    pub fn call_pure(&mut self, name: &'static str, ret: TypeId, params: &[TypeId], args: &[V], body: impl FnOnce(&mut Self, &[V]) -> V) -> V {
        self.call_shared(name, ret, params, args, true, body)
    }

    /// As `call_pure`, for a function that reads and writes memory.
    pub fn call_effect(&mut self, name: &'static str, ret: TypeId, params: &[TypeId], args: &[V], body: impl FnOnce(&mut Self, &[V]) -> V) -> V {
        self.call_shared(name, ret, params, args, false, body)
    }

    fn call_shared(&mut self, name: &'static str, ret: TypeId, params: &[TypeId], args: &[V], pure: bool, body: impl FnOnce(&mut Self, &[V]) -> V) -> V {
        let function = match self.subroutines.get(name) {
            Some(&f) => f,
            None => {
                let ty = self.b.module.types.function(ret, params.to_vec());
                let frame = self.b.suspend(ty);
                let saved = (std::mem::take(&mut self.chunks), std::mem::take(&mut self.handles), self.chunk_block);
                self.chunk_block = u32::MAX;
                let entry = self.b.new_block();
                self.b.start(entry);
                let inputs: Vec<V> = (0..params.len() as u32).map(V::Arg).collect();
                let r = body(self, &inputs);
                self.b.ret(Some(r));
                (self.chunks, self.handles, self.chunk_block) = saved;
                let f = self.b.resume(frame, name);
                let attrs = crate::dxil::module::Attrs::NOUNWIND;
                self.b.module.set_attrs(f, if pure { attrs.with(crate::dxil::module::Attrs::READNONE) } else { attrs });
                self.subroutines.insert(name, f);
                f
            }
        };
        self.b.call(function, args.to_vec())
    }

    /// Forgets the per-block caches when emission has moved to another block.
    pub fn same_block(&mut self) {
        let block = self.b.current().unwrap_or(u32::MAX);
        if self.chunk_block != block {
            self.chunks.clear();
            self.handles.clear();
            self.chunk_block = block;
        }
    }

    pub fn push(&mut self, inst: Inst) -> V {
        self.b.push(inst)
    }
}
