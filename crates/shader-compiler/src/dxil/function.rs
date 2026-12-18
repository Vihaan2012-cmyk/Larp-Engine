use super::module::{Module, Value};
use super::types::{Type, TypeId};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    Add = 0,
    Sub = 1,
    Mul = 2,
    UDiv = 3,
    SDiv = 4,
    URem = 5,
    SRem = 6,
    Shl = 7,
    LShr = 8,
    AShr = 9,
    And = 10,
    Or = 11,
    Xor = 12,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CastOp {
    Trunc = 0,
    ZExt = 1,
    SExt = 2,
    FpToUi = 3,
    FpToSi = 4,
    UiToFp = 5,
    SiToFp = 6,
    FpTrunc = 7,
    FpExt = 8,
    PtrToInt = 9,
    IntToPtr = 10,
    BitCast = 11,
    AddrSpaceCast = 12,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pred {
    FFalse = 0,
    FOeq = 1,
    FOgt = 2,
    FOge = 3,
    FOlt = 4,
    FOle = 5,
    FOne = 6,
    FOrd = 7,
    FUno = 8,
    FUeq = 9,
    FUgt = 10,
    FUge = 11,
    FUlt = 12,
    FUle = 13,
    FUne = 14,
    FTrue = 15,
    Eq = 32,
    Ne = 33,
    Ugt = 34,
    Uge = 35,
    Ult = 36,
    Ule = 37,
    Sgt = 38,
    Sge = 39,
    Slt = 40,
    Sle = 41,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RmwOp {
    Xchg = 0,
    Add = 1,
    Sub = 2,
    And = 3,
    Nand = 4,
    Or = 5,
    Xor = 6,
    Max = 7,
    Min = 8,
    UMax = 9,
    UMin = 10,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Inst {
    Binary { op: BinOp, lhs: Value, rhs: Value, flags: u8 },
    Cast { op: CastOp, value: Value, to: TypeId },
    Compare { pred: Pred, lhs: Value, rhs: Value },
    Select { cond: Value, then: Value, otherwise: Value },
    ExtractValue { aggregate: Value, index: u32 },
    Call { function: u32, args: Vec<Value> },
    Phi { ty: TypeId, incoming: Vec<(Value, u32)> },
    Load { ptr: Value, ty: TypeId, align: u32 },
    Store { ptr: Value, value: Value, align: u32 },
    Gep { ty: TypeId, ptr: Value, indices: Vec<Value> },
    AtomicRmw { op: RmwOp, ptr: Value, value: Value },
    CmpXchg { ptr: Value, compare: Value, new: Value },
    Br { target: u32 },
    CondBr { cond: Value, then: u32, otherwise: u32 },
    Switch { value: Value, default: u32, cases: Vec<(Value, u32)> },
    Ret { value: Option<Value> },
    Unreachable,
}

impl Inst {
    pub fn terminates(&self) -> bool {
        matches!(self, Inst::Br { .. } | Inst::CondBr { .. } | Inst::Switch { .. } | Inst::Ret { .. } | Inst::Unreachable)
    }
}

pub struct Body {
    pub ty: TypeId,
    pub insts: Vec<Inst>,
    pub types: Vec<Option<TypeId>>,
    /// Each block's instructions, blocks in layout order; branches name layout positions.
    pub blocks: Vec<Vec<u32>>,
    /// Per instruction: what produced it (for size profiles).
    pub tags: Vec<u16>,
}

pub struct Frame {
    ty: TypeId,
    insts: Vec<Inst>,
    types: Vec<Option<TypeId>>,
    blocks: Vec<Vec<u32>>,
    layout: Vec<u32>,
    current: Option<u32>,
    tags: Vec<u16>,
}

pub struct Builder<'m> {
    pub module: &'m mut Module,
    ty: TypeId,
    insts: Vec<Inst>,
    types: Vec<Option<TypeId>>,
    blocks: Vec<Vec<u32>>,
    layout: Vec<u32>,
    current: Option<u32>,
    tags: Vec<u16>,
    pub tag: u16,
}

impl<'m> Builder<'m> {
    pub fn new(module: &'m mut Module, ty: TypeId) -> Self {
        Self { module, ty, insts: Vec::new(), types: Vec::new(), blocks: Vec::new(), layout: Vec::new(), current: None, tags: Vec::new(), tag: 0 }
    }

    pub fn new_block(&mut self) -> u32 {
        self.blocks.push(Vec::new());
        self.blocks.len() as u32 - 1
    }

    /// Continues in `block`; blocks are laid out in the order they are first started.
    pub fn start(&mut self, block: u32) {
        assert!(self.current.is_none(), "block {:?} is not terminated", self.current);
        if !self.layout.contains(&block) {
            self.layout.push(block);
        }
        self.current = Some(block);
    }

    pub fn inst(&self, id: u32) -> &Inst {
        &self.insts[id as usize]
    }

    pub fn current(&self) -> Option<u32> {
        self.current
    }

    pub fn finish(mut self, name: &str) -> u32 {
        self.complete(name)
    }

    /// Puts the function being built aside and starts one of type `ty`.
    pub fn suspend(&mut self, ty: TypeId) -> Frame {
        let frame = Frame {
            ty: self.ty,
            insts: std::mem::take(&mut self.insts),
            types: std::mem::take(&mut self.types),
            blocks: std::mem::take(&mut self.blocks),
            layout: std::mem::take(&mut self.layout),
            current: self.current.take(),
            tags: std::mem::take(&mut self.tags),
        };
        self.ty = ty;
        frame
    }

    /// Defines the function started by `suspend` as `name` and goes back to the one put aside.
    pub fn resume(&mut self, frame: Frame, name: &str) -> u32 {
        let id = self.complete(name);
        self.ty = frame.ty;
        self.insts = frame.insts;
        self.types = frame.types;
        self.blocks = frame.blocks;
        self.layout = frame.layout;
        self.current = frame.current;
        self.tags = frame.tags;
        id
    }

    fn complete(&mut self, name: &str) -> u32 {
        assert!(self.current.is_none(), "{name}: last block not terminated");
        assert_eq!(self.layout.len(), self.blocks.len(), "{name}: blocks never started");
        let mut position = vec![0u32; self.blocks.len()];
        for (at, &b) in self.layout.iter().enumerate() {
            position[b as usize] = at as u32;
        }
        for inst in &mut self.insts {
            match inst {
                Inst::Br { target } => *target = position[*target as usize],
                Inst::CondBr { then, otherwise, .. } => {
                    *then = position[*then as usize];
                    *otherwise = position[*otherwise as usize];
                }
                Inst::Switch { default, cases, .. } => {
                    *default = position[*default as usize];
                    cases.iter_mut().for_each(|(_, b)| *b = position[*b as usize]);
                }
                Inst::Phi { incoming, .. } => incoming.iter_mut().for_each(|(_, b)| *b = position[*b as usize]),
                _ => {}
            }
        }
        let blocks = self.layout.iter().map(|&b| std::mem::take(&mut self.blocks[b as usize])).collect();
        let body = Body { ty: self.ty, insts: std::mem::take(&mut self.insts), types: std::mem::take(&mut self.types), blocks, tags: std::mem::take(&mut self.tags) };
        self.blocks.clear();
        self.layout.clear();
        self.module.define(name, body.ty, body)
    }

    pub fn len(&self) -> usize {
        self.insts.len()
    }

    pub fn type_of(&self, v: Value) -> TypeId {
        match v {
            Value::Global(id) => self.module.global_type(id),
            Value::Constant(id) => self.module.constant_type(id),
            Value::Inst(id) => self.types[id as usize].expect("instruction has no value"),
            Value::Arg(i) => match self.module.types.of(self.ty) {
                Type::Function { params, .. } => params[i as usize],
                _ => unreachable!(),
            },
        }
    }

    pub fn push(&mut self, inst: Inst) -> Value {
        let block = self.current.expect("instruction outside a block");
        let ty = self.result_type(&inst);
        if inst.terminates() {
            self.current = None;
        }
        let id = self.insts.len() as u32;
        self.insts.push(inst);
        self.types.push(ty);
        self.tags.push(self.tag);
        self.blocks[block as usize].push(id);
        Value::Inst(id)
    }

    fn result_type(&mut self, inst: &Inst) -> Option<TypeId> {
        let types = &mut self.module.types;
        Some(match inst {
            Inst::Binary { lhs, .. } => self.type_of(*lhs),
            Inst::Cast { to, .. } => *to,
            Inst::Compare { .. } => types.i1(),
            Inst::Select { then, .. } => self.type_of(*then),
            Inst::ExtractValue { aggregate, index } => {
                let agg = self.type_of(*aggregate);
                self.module.types.field(agg, *index)
            }
            Inst::Call { function, .. } => {
                let fty = self.module.function_type(*function);
                let ret = self.module.types.returns(fty);
                if matches!(self.module.types.of(ret), Type::Void) {
                    return None;
                }
                ret
            }
            Inst::Phi { ty, .. } | Inst::Load { ty, .. } => *ty,
            Inst::Gep { ty, ptr, indices } => {
                let space = match self.module.types.of(self.type_of(*ptr)) {
                    Type::Pointer(_, space) => *space,
                    _ => panic!("gep base is not a pointer"),
                };
                let mut elem = *ty;
                for i in indices.iter().skip(1) {
                    let index = match i {
                        Value::Constant(c) => match self.module.constants[*c as usize] {
                            super::module::Constant::Int(_, v) => v as u32,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    elem = self.module.types.field(elem, index);
                }
                self.module.types.pointer(elem, space)
            }
            Inst::AtomicRmw { value, .. } => self.type_of(*value),
            Inst::CmpXchg { new, .. } => {
                let t = self.type_of(*new);
                let b = self.module.types.i1();
                self.module.types.get(Type::Struct { name: None, fields: vec![t, b] })
            }
            Inst::Store { .. } | Inst::Br { .. } | Inst::CondBr { .. } | Inst::Switch { .. } | Inst::Ret { .. } | Inst::Unreachable => {
                return None;
            }
        })
    }

    pub fn binary(&mut self, op: BinOp, lhs: Value, rhs: Value) -> Value {
        self.push(Inst::Binary { op, lhs, rhs, flags: 0 })
    }

    pub fn cast(&mut self, op: CastOp, value: Value, to: TypeId) -> Value {
        self.push(Inst::Cast { op, value, to })
    }

    pub fn compare(&mut self, pred: Pred, lhs: Value, rhs: Value) -> Value {
        self.push(Inst::Compare { pred, lhs, rhs })
    }

    pub fn select(&mut self, cond: Value, then: Value, otherwise: Value) -> Value {
        self.push(Inst::Select { cond, then, otherwise })
    }

    pub fn extract(&mut self, aggregate: Value, index: u32) -> Value {
        self.push(Inst::ExtractValue { aggregate, index })
    }

    pub fn call(&mut self, function: u32, args: Vec<Value>) -> Value {
        self.push(Inst::Call { function, args })
    }

    pub fn phi(&mut self, ty: TypeId) -> Value {
        self.push(Inst::Phi { ty, incoming: Vec::new() })
    }

    pub fn set_incoming(&mut self, phi: Value, incoming: Vec<(Value, u32)>) {
        let Value::Inst(id) = phi else { panic!("{phi:?} is not a phi") };
        match &mut self.insts[id as usize] {
            Inst::Phi { incoming: slot, .. } => *slot = incoming,
            other => panic!("{other:?} is not a phi"),
        }
    }

    pub fn br(&mut self, target: u32) {
        self.push(Inst::Br { target });
    }

    pub fn cond_br(&mut self, cond: Value, then: u32, otherwise: u32) {
        self.push(Inst::CondBr { cond, then, otherwise });
    }

    pub fn ret(&mut self, value: Option<Value>) {
        self.push(Inst::Ret { value });
    }
}
