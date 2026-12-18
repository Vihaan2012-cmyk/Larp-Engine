use super::{floats, ints, logic, masks};
use crate::ir::{Function, IntOp, LogicOp, Op, Type, Value};

const MAX_ARGS: usize = 8;

/// A node's arguments, copied out so rules can create nodes while reading them. Rules only look at
/// operations with a few arguments; longer lists are cut, and no rule matches those operations.
#[derive(Clone, Copy)]
pub struct Args {
    items: [Value; MAX_ARGS],
    len: u8,
}

impl std::ops::Deref for Args {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.items[..self.len as usize]
    }
}

/// One block being rewritten: rules read nodes through it and emit new ones in front of the node at hand.
pub struct Rewriter<'a> {
    pub f: &'a mut Function,
    block: u32,
    out: Vec<Value>,
}

impl Rewriter<'_> {
    pub fn emit(&mut self, op: Op, ty: Type, args: &[Value]) -> Value {
        let v = self.f.create(self.block, op, ty, args);
        self.out.push(v);
        v
    }

    pub fn int(&mut self, op: IntOp, args: &[Value]) -> Value {
        let ty = if matches!(op, IntOp::CarryOut | IntOp::BorrowOut) { Type::Bool } else { Type::Bits };
        self.emit(Op::Int(op), ty, args)
    }

    pub fn logic(&mut self, op: LogicOp, args: &[Value]) -> Value {
        self.emit(Op::Logic(op), Type::Bool, args)
    }

    pub fn constant(&mut self, value: u32) -> Value {
        self.f.constant(value)
    }

    pub fn boolean(&mut self, value: bool) -> Value {
        self.f.boolean(value)
    }

    pub fn op(&self, v: Value) -> Op {
        self.f.op(v)
    }

    pub fn ty(&self, v: Value) -> Type {
        self.f.ty(v)
    }

    pub fn args(&self, v: Value) -> Args {
        let source = self.f.args(v);
        let mut args = Args { items: [Value(0); MAX_ARGS], len: source.len().min(MAX_ARGS) as u8 };
        args.items[..args.len as usize].copy_from_slice(&source[..args.len as usize]);
        args
    }

    pub fn arg(&self, v: Value, i: usize) -> Value {
        self.f.args(v)[i]
    }

    pub fn as_const(&self, v: Value) -> Option<u32> {
        match self.f.op(v) {
            Op::Const(c) => Some(c),
            _ => None,
        }
    }

    pub fn as_bool(&self, v: Value) -> Option<bool> {
        match self.f.op(v) {
            Op::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn wave32(&self) -> bool {
        self.f.wave32
    }
}

/// Applies the rewrite rules to every block in dominance order; true if anything changed.
pub fn run(f: &mut Function, rpo: &[u32]) -> bool {
    let mut forward: Vec<Value> = (0..f.nodes.len() as u32).map(Value).collect();
    let mut changed = false;
    for &b in rpo {
        let body = std::mem::take(&mut f.blocks[b as usize].body);
        let mut rw = Rewriter { f, block: b, out: Vec::with_capacity(body.len()) };
        for v in body {
            for a in rw.f.args_mut(v) {
                *a = resolve(&forward, *a);
            }
            match rule(&mut rw, v) {
                Some(w) if w != v => {
                    forward[v.0 as usize] = w;
                    changed = true;
                }
                _ => rw.out.push(v),
            }
        }
        let out = rw.out;
        f.blocks[b as usize].body = out;
    }
    f.map_args(|a| resolve(&forward, a));
    changed
}

fn resolve(forward: &[Value], mut v: Value) -> Value {
    while let Some(&next) = forward.get(v.0 as usize) {
        if next == v {
            break;
        }
        v = next;
    }
    v
}

fn rule(rw: &mut Rewriter, v: Value) -> Option<Value> {
    match rw.op(v) {
        Op::Int(op) => ints::rule(rw, v, op).or_else(|| masks::int_rule(rw, v, op)),
        Op::Float(op) => floats::rule(rw, v, op),
        Op::Compare(c) => logic::compare(rw, v, c).or_else(|| masks::compare_rule(rw, v, c)),
        Op::Logic(op) => logic::logic(rw, v, op),
        Op::Select => logic::select(rw, v),
        Op::Wave(op) => masks::wave_rule(rw, v, op),
        Op::Extract(_) => masks::extract_rule(rw, v),
        _ => None,
    }
}
