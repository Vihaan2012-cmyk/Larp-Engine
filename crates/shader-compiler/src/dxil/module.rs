use std::collections::HashMap;

use super::types::{Type, TypeId, Types};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Value {
    Global(u32),
    Constant(u32),
    Arg(u32),
    Inst(u32),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Constant {
    Int(TypeId, u64),
    Float(TypeId, u64),
    Undef(TypeId),
    Null(TypeId),
    Aggregate(TypeId, Vec<u32>),
}

impl Constant {
    pub fn ty(&self) -> TypeId {
        match self {
            Constant::Int(t, _) | Constant::Float(t, _) | Constant::Undef(t) | Constant::Null(t) | Constant::Aggregate(t, _) => *t,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Attrs(pub u8);

impl Attrs {
    pub const NOUNWIND: Attrs = Attrs(1);
    pub const READNONE: Attrs = Attrs(2);
    pub const READONLY: Attrs = Attrs(4);
    pub const NODUPLICATE: Attrs = Attrs(8);

    pub const fn with(self, other: Attrs) -> Attrs {
        Attrs(self.0 | other.0)
    }
}

pub struct Global {
    pub name: String,
    pub kind: GlobalKind,
}

pub enum GlobalKind {
    Function { ty: TypeId, attrs: Attrs, body: Option<usize> },
    Variable { ty: TypeId, space: u32, align: u32, init: Option<u32> },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Md(pub u32);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Metadata {
    String(String),
    Value(TypeId, Value),
    Node(Vec<Option<Md>>),
}

pub struct Module {
    pub types: Types,
    pub globals: Vec<Global>,
    pub constants: Vec<Constant>,
    pub metadata: Vec<Metadata>,
    pub named: Vec<(String, Vec<Md>)>,
    pub bodies: Vec<super::function::Body>,
    constant_ids: HashMap<Constant, u32>,
    metadata_ids: HashMap<Metadata, Md>,
    global_ids: HashMap<String, u32>,
}

impl Module {
    pub fn new() -> Self {
        Self {
            types: Types::default(),
            globals: Vec::new(),
            constants: Vec::new(),
            metadata: Vec::new(),
            named: Vec::new(),
            bodies: Vec::new(),
            constant_ids: HashMap::new(),
            metadata_ids: HashMap::new(),
            global_ids: HashMap::new(),
        }
    }

    pub fn constant(&mut self, c: Constant) -> Value {
        if let Some(&id) = self.constant_ids.get(&c) {
            return Value::Constant(id);
        }
        let id = self.constants.len() as u32;
        self.constants.push(c.clone());
        self.constant_ids.insert(c, id);
        Value::Constant(id)
    }

    pub fn int(&mut self, ty: TypeId, value: u64) -> Value {
        let bits = self.types.bits(ty);
        let value = if bits == 64 { value } else { value & ((1u64 << bits) - 1) };
        self.constant(Constant::Int(ty, value))
    }

    pub fn i1(&mut self, value: bool) -> Value {
        let t = self.types.i1();
        self.int(t, value as u64)
    }

    pub fn i8(&mut self, value: u8) -> Value {
        let t = self.types.i8();
        self.int(t, value as u64)
    }

    pub fn i32(&mut self, value: u32) -> Value {
        let t = self.types.i32();
        self.int(t, value as u64)
    }

    pub fn f32(&mut self, bits: u32) -> Value {
        let t = self.types.f32();
        self.constant(Constant::Float(t, bits as u64))
    }

    pub fn undef(&mut self, ty: TypeId) -> Value {
        self.constant(Constant::Undef(ty))
    }

    pub fn aggregate(&mut self, ty: TypeId, elements: &[Value]) -> Value {
        let ids = elements
            .iter()
            .map(|v| match v {
                Value::Constant(id) => *id,
                other => panic!("aggregate element {other:?} is not a constant"),
            })
            .collect();
        self.constant(Constant::Aggregate(ty, ids))
    }

    pub fn constant_type(&self, id: u32) -> TypeId {
        self.constants[id as usize].ty()
    }

    pub fn declare(&mut self, name: &str, ret: TypeId, params: Vec<TypeId>, attrs: Attrs) -> u32 {
        if let Some(&id) = self.global_ids.get(name) {
            return id;
        }
        let ty = self.types.function(ret, params);
        self.add_global(name, GlobalKind::Function { ty, attrs, body: None })
    }

    pub fn define(&mut self, name: &str, ty: TypeId, body: super::function::Body) -> u32 {
        let index = self.bodies.len();
        self.bodies.push(body);
        self.types.pointer(ty, 0);
        self.add_global(name, GlobalKind::Function { ty, attrs: Attrs::default(), body: Some(index) })
    }

    pub fn set_attrs(&mut self, function: u32, to: Attrs) {
        if let GlobalKind::Function { attrs, .. } = &mut self.globals[function as usize].kind {
            *attrs = to;
        }
    }

    pub fn variable(&mut self, name: &str, ty: TypeId, space: u32, align: u32, init: Option<u32>) -> u32 {
        self.types.pointer(ty, space);
        self.add_global(name, GlobalKind::Variable { ty, space, align, init })
    }

    fn add_global(&mut self, name: &str, kind: GlobalKind) -> u32 {
        let id = self.globals.len() as u32;
        self.globals.push(Global { name: name.to_string(), kind });
        self.global_ids.insert(name.to_string(), id);
        id
    }

    pub fn global_type(&self, id: u32) -> TypeId {
        let (ty, space) = match self.globals[id as usize].kind {
            GlobalKind::Function { ty, .. } => (ty, 0),
            GlobalKind::Variable { ty, space, .. } => (ty, space),
        };
        self.types.find(&Type::Pointer(ty, space)).expect("global pointer type")
    }

    pub fn function_type(&self, id: u32) -> TypeId {
        match self.globals[id as usize].kind {
            GlobalKind::Function { ty, .. } => ty,
            GlobalKind::Variable { .. } => panic!("global {id} is not a function"),
        }
    }

    pub fn md(&mut self, m: Metadata) -> Md {
        if let Some(&id) = self.metadata_ids.get(&m) {
            return id;
        }
        let id = Md(self.metadata.len() as u32);
        self.metadata.push(m.clone());
        self.metadata_ids.insert(m, id);
        id
    }

    pub fn md_string(&mut self, s: &str) -> Md {
        self.md(Metadata::String(s.to_string()))
    }

    pub fn md_value(&mut self, v: Value) -> Md {
        let ty = match v {
            Value::Constant(id) => self.constant_type(id),
            Value::Global(id) => self.global_type(id),
            other => panic!("metadata value {other:?} must be global"),
        };
        self.md(Metadata::Value(ty, v))
    }

    pub fn md_i32(&mut self, value: u32) -> Md {
        let v = self.i32(value);
        self.md_value(v)
    }

    pub fn md_i1(&mut self, value: bool) -> Md {
        let v = self.i1(value);
        self.md_value(v)
    }

    pub fn md_i64(&mut self, value: u64) -> Md {
        let t = self.types.i64();
        let v = self.int(t, value);
        self.md_value(v)
    }

    pub fn md_node(&mut self, items: Vec<Option<Md>>) -> Md {
        self.md(Metadata::Node(items))
    }

    pub fn name(&mut self, name: &str, nodes: Vec<Md>) {
        self.named.push((name.to_string(), nodes));
    }
}

impl Default for Module {
    fn default() -> Self {
        Self::new()
    }
}
