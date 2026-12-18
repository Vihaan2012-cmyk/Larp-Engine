include!(concat!(env!("OUT_DIR"), "/spec.rs"));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Field {
    at: u8,
    len: u8,
    at2: u8,
    len2: u8,
}

impl Field {
    pub const fn one(at: u32, len: u32) -> Self {
        Self { at: at as u8, len: len as u8, at2: 0, len2: 0 }
    }

    pub const fn two(at: u32, len: u32, at2: u32, len2: u32) -> Self {
        Self { at: at as u8, len: len as u8, at2: at2 as u8, len2: len2 as u8 }
    }

    pub const fn offset(self) -> u32 {
        self.at as u32
    }

    pub const fn width(self) -> u32 {
        (self.len + self.len2) as u32
    }

    pub fn get(self, words: &[u32]) -> u32 {
        bits(words, self.at, self.len) | bits(words, self.at2, self.len2) << self.len
    }
}

fn bits(words: &[u32], at: u8, len: u8) -> u32 {
    if len == 0 {
        return 0;
    }
    let word = |i: usize| words.get(i).copied().unwrap_or(0) as u64;
    let i = at as usize / 32;
    let joined = word(i) | word(i + 1) << 32;
    ((joined >> (at % 32)) & ((1u64 << len) - 1)) as u32
}

pub mod flags {
    pub const BRANCH: u8 = 1;
    pub const CONDITIONAL: u8 = 1 << 1;
    pub const INDIRECT: u8 = 1 << 2;
    pub const END: u8 = 1 << 3;
    pub const IMMEDIATE: u8 = 1 << 4;
    pub const LEGACY: u8 = 1 << 5;
}

pub struct Instruction {
    pub name: &'static str,
    pub group: Group,
    pub flags: u8,
}

impl Instruction {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

pub struct Row {
    pub instruction: u16,
    pub dwords: u8,
    pub control: Control,
    pub operands: &'static [OperandSpec],
}

/// What an instruction does to control flow, and to the scalar values that resolve indirect jumps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Plain,
    GetPc,
    Move,
    Add,
    Sub,
    SetPc,
    SwapPc,
    Call,
    Branch,
    Jump,
    End,
}

impl Row {
    pub fn instruction(&self) -> &'static Instruction {
        &INSTRUCTIONS[self.instruction as usize]
    }
}

pub struct OperandSpec {
    pub field: Option<Field>,
    pub kind: OperandKind,
    pub format: DataFormat,
    pub bits: u16,
    pub output: bool,
    pub implicit: bool,
    pub scale: u8,
}
