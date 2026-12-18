use super::spec::{DataFormat, Field, OperandKind};

pub const VCC: u8 = 106;
pub const M0: u8 = 124;
pub const NULL: u8 = 125;
pub const EXEC: u8 = 126;
pub const SCC: u8 = 253;
pub const LITERAL: u32 = 255;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Value {
    Scalar(u8),
    Vector(u8),
    Int(i8),
    Float(u8),
    Literal(u32),
    Hardware(u8),
    Immediate(u32),
    Label(u32),
    Memory,
    Pc,
    Implied(OperandKind),
}

#[derive(Clone, Copy, Debug)]
pub struct Operand {
    pub value: Value,
    pub field: Option<Field>,
    pub dwords: u8,
    pub kind: OperandKind,
    pub format: DataFormat,
    pub output: bool,
    pub implicit: bool,
}

/// The operands of the instruction being decoded: the tail of the program's operand list.
pub struct Operands<'a> {
    list: &'a mut Vec<Operand>,
    start: usize,
}

impl<'a> Operands<'a> {
    pub fn new(list: &'a mut Vec<Operand>) -> Self {
        let start = list.len();
        Self { list, start }
    }

    pub fn push(&mut self, operand: Operand) {
        self.list.push(operand);
    }

    pub fn insert(&mut self, at: usize, operand: Operand) {
        self.list.insert(self.start + at, operand);
    }

    pub fn remove(&mut self, at: usize) {
        self.list.remove(self.start + at);
    }

    pub fn as_slice(&self) -> &[Operand] {
        &self.list[self.start..]
    }

    pub fn as_mut_slice(&mut self) -> &mut [Operand] {
        &mut self.list[self.start..]
    }
}

pub fn source(code: u32) -> Value {
    match code {
        0..=127 => Value::Scalar(code as u8),
        128..=192 => Value::Int((code - 128) as i8),
        193..=208 => Value::Int(-((code - 192) as i8)),
        240..=248 => Value::Float(code as u8),
        256..=511 => Value::Vector((code - 256) as u8),
        _ => Value::Hardware(code as u8),
    }
}

pub fn takes_source_code(kind: OperandKind) -> bool {
    use OperandKind::*;
    matches!(
        kind,
        Src | SrcNolds
            | SrcVgpr
            | Ssrc
            | SsrcNolds
            | SsrcLanesel
            | Sreg
            | SregNonull
            | SregM0Inl
            | Sdst
            | SdstExec
            | SdstM0
            | SmemOffset
            | VgprOrLds
    )
}

pub fn implied(kind: OperandKind) -> Value {
    use OperandKind::*;
    match kind {
        Vcc => Value::Scalar(VCC),
        Exec | SdstExec => Value::Scalar(EXEC),
        SdstM0 | SregM0Inl => Value::Scalar(M0),
        SsrcSpecialScc => Value::Hardware(SCC),
        Pc => Value::Pc,
        Gpumem | Dsmem => Value::Memory,
        _ => Value::Implied(kind),
    }
}
