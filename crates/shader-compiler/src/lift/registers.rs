use crate::ir::{Input, Op, Type, Value};

/// A machine register: scalar 0-127, vector 128-383, then SCC.
/// Every register holds a data word except SCC, a boolean; masks are data, read per lane with `LaneBit`.
pub type Var = u16;

pub const VECTOR_BASE: Var = 128;
pub const SCC: Var = 384;
pub const VARS: usize = SCC as usize + 1;

pub fn type_of(var: Var) -> Type {
    if var == SCC { Type::Bool } else { Type::Bits }
}

/// What a register holds before the program runs: a hardware input, or nothing defined.
pub fn input(var: Var, vector_inputs: u8) -> Op {
    match var {
        SCC => Op::Input(Input::Scc),
        v if v >= VECTOR_BASE + vector_inputs as Var => Op::Undef,
        v if v >= VECTOR_BASE => Op::Input(Input::Vector((v - VECTOR_BASE) as u8)),
        v => Op::Input(Input::Scalar(v as u8)),
    }
}

/// The value each register holds at the point being lifted, while walking the dominator tree:
/// definitions are undone when the walk leaves the block that made them.
pub struct Registers {
    values: Vec<Option<Value>>,
    inputs: Vec<Option<Value>>,
    undo: Vec<(Var, Option<Value>)>,
    pub vector_inputs: u8,
}

impl Registers {
    pub fn new(vector_inputs: u8) -> Self {
        Self { values: vec![None; VARS], inputs: vec![None; VARS], undo: Vec::new(), vector_inputs }
    }

    pub fn get(&self, var: Var) -> Option<Value> {
        self.values[var as usize].or(self.inputs[var as usize])
    }

    pub fn set(&mut self, var: Var, value: Value) {
        let old = self.values[var as usize].replace(value);
        self.undo.push((var, old));
    }

    pub fn set_input(&mut self, var: Var, value: Value) {
        self.inputs[var as usize] = Some(value);
    }

    pub fn mark(&self) -> usize {
        self.undo.len()
    }

    pub fn restore(&mut self, mark: usize) {
        while self.undo.len() > mark {
            let (var, old) = self.undo.pop().unwrap();
            self.values[var as usize] = old;
        }
    }
}

/// A set of registers, one bit each.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct VarSet([u64; VARS.div_ceil(64)]);

impl VarSet {
    pub fn insert(&mut self, var: Var) {
        self.0[var as usize / 64] |= 1 << (var % 64);
    }

    pub fn contains(&self, var: Var) -> bool {
        self.0[var as usize / 64] >> (var % 64) & 1 != 0
    }

    pub fn union(&mut self, other: &VarSet) {
        self.0.iter_mut().zip(other.0).for_each(|(a, b)| *a |= b);
    }

    /// `used ∪ (through − defined)`
    pub fn flow(used: &VarSet, through: &VarSet, defined: &VarSet) -> VarSet {
        let mut out = VarSet::default();
        for i in 0..out.0.len() {
            out.0[i] = used.0[i] | (through.0[i] & !defined.0[i]);
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = Var> + '_ {
        (0..VARS as Var).filter(|&v| self.contains(v))
    }
}
