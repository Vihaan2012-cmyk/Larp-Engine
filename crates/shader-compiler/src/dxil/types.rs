use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TypeId(pub u32);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    Void,
    Label,
    Metadata,
    Int(u32),
    Half,
    Float,
    Double,
    Pointer(TypeId, u32),
    Array(u64, TypeId),
    Vector(u32, TypeId),
    Struct { name: Option<String>, fields: Vec<TypeId> },
    Function { ret: TypeId, params: Vec<TypeId> },
}

#[derive(Default)]
pub struct Types {
    list: Vec<Type>,
    map: HashMap<Type, TypeId>,
}

impl Types {
    pub fn get(&mut self, ty: Type) -> TypeId {
        if let Some(&id) = self.map.get(&ty) {
            return id;
        }
        let id = TypeId(self.list.len() as u32);
        self.list.push(ty.clone());
        self.map.insert(ty, id);
        id
    }

    pub fn find(&self, ty: &Type) -> Option<TypeId> {
        self.map.get(ty).copied()
    }

    pub fn of(&self, id: TypeId) -> &Type {
        &self.list[id.0 as usize]
    }

    pub fn all(&self) -> &[Type] {
        &self.list
    }

    pub fn void(&mut self) -> TypeId {
        self.get(Type::Void)
    }

    pub fn int(&mut self, bits: u32) -> TypeId {
        self.get(Type::Int(bits))
    }

    pub fn i1(&mut self) -> TypeId {
        self.int(1)
    }

    pub fn i8(&mut self) -> TypeId {
        self.int(8)
    }

    pub fn i32(&mut self) -> TypeId {
        self.int(32)
    }

    pub fn i64(&mut self) -> TypeId {
        self.int(64)
    }

    pub fn f16(&mut self) -> TypeId {
        self.get(Type::Half)
    }

    pub fn f32(&mut self) -> TypeId {
        self.get(Type::Float)
    }

    pub fn f64(&mut self) -> TypeId {
        self.get(Type::Double)
    }

    pub fn pointer(&mut self, to: TypeId, space: u32) -> TypeId {
        self.get(Type::Pointer(to, space))
    }

    pub fn array(&mut self, count: u64, of: TypeId) -> TypeId {
        self.get(Type::Array(count, of))
    }

    pub fn named(&mut self, name: &str, fields: Vec<TypeId>) -> TypeId {
        self.get(Type::Struct { name: Some(name.to_string()), fields })
    }

    pub fn function(&mut self, ret: TypeId, params: Vec<TypeId>) -> TypeId {
        let f = self.get(Type::Function { ret, params });
        self.pointer(f, 0);
        f
    }

    pub fn returns(&self, function: TypeId) -> TypeId {
        match self.of(function) {
            Type::Function { ret, .. } => *ret,
            other => panic!("{other:?} is not a function type"),
        }
    }

    pub fn pointee(&self, pointer: TypeId) -> TypeId {
        match self.of(pointer) {
            Type::Pointer(to, _) => *to,
            other => panic!("{other:?} is not a pointer type"),
        }
    }

    pub fn field(&self, aggregate: TypeId, index: u32) -> TypeId {
        match self.of(aggregate) {
            Type::Struct { fields, .. } => fields[index as usize],
            Type::Array(_, of) | Type::Vector(_, of) => *of,
            other => panic!("{other:?} is not an aggregate"),
        }
    }

    pub fn bits(&self, id: TypeId) -> u32 {
        match self.of(id) {
            Type::Int(bits) => *bits,
            Type::Half => 16,
            Type::Float => 32,
            Type::Double => 64,
            other => panic!("{other:?} has no scalar width"),
        }
    }

    pub fn is_float(&self, id: TypeId) -> bool {
        matches!(self.of(id), Type::Half | Type::Float | Type::Double)
    }
}
