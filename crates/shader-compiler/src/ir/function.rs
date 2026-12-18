use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use super::op::Op;
use super::hash::FxHasher;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Value(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Type {
    /// A 32-bit word; floats are bit patterns read by typed operations.
    Bits,
    /// One lane's boolean: a comparison result, or that lane's bit of a mask.
    Bool,
    Tuple(u8),
    Void,
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub op: Op,
    pub ty: Type,
    pub block: u32,
    first_arg: u32,
    arg_count: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Terminator {
    Jump(u32),
    Branch { condition: Value, taken: u32, fall: u32 },
    Exit,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub phis: Vec<Value>,
    pub body: Vec<Value>,
    pub terminator: Terminator,
}

/// One program in SSA form: every lane of the console wave is a thread.
#[derive(Clone)]
pub struct Function {
    pub wave32: bool,
    /// A pixel shader: some threads may be helper lanes, whose initial `exec` bit is clear.
    pub helpers: bool,
    pub nodes: Vec<Node>,
    pub blocks: Vec<Block>,
    /// What lanes hold before the program runs, and constants; defined outside every block.
    pub inputs: Vec<Value>,
    /// Registers the lifter read that the access prediction missed: any here may lack a phi.
    pub unpredicted_reads: u32,
    args: Vec<Value>,
    constants: HashMap<(u32, bool), Value, BuildHasherDefault<FxHasher>>,
    not_helper: Option<Value>,
}

pub const NO_BLOCK: u32 = u32::MAX;

impl Function {
    pub fn new(wave32: bool, helpers: bool, blocks: usize) -> Self {
        let block = Block { phis: Vec::new(), body: Vec::new(), terminator: Terminator::Exit };
        Self {
            wave32,
            helpers,
            nodes: Vec::new(),
            blocks: vec![block; blocks],
            inputs: Vec::new(),
            unpredicted_reads: 0,
            args: Vec::new(),
            constants: HashMap::default(),
            not_helper: None,
        }
    }

    pub fn add(&mut self, block: u32, op: Op, ty: Type, args: &[Value]) -> Value {
        let value = self.create(block, op, ty, args);
        self.blocks[block as usize].body.push(value);
        value
    }

    pub fn constant(&mut self, value: u32) -> Value {
        self.shared_constant(value, false)
    }

    pub fn boolean(&mut self, value: bool) -> Value {
        self.shared_constant(value as u32, true)
    }

    fn shared_constant(&mut self, value: u32, boolean: bool) -> Value {
        if let Some(&v) = self.constants.get(&(value, boolean)) {
            return v;
        }
        let v = if boolean { self.add_input(Op::Bool(value != 0), Type::Bool) } else { self.add_input(Op::Const(value), Type::Bits) };
        self.constants.insert((value, boolean), v);
        v
    }

    /// Whether this thread is not a helper lane: made once, outside every block.
    pub fn not_helper(&mut self) -> Value {
        if let Some(v) = self.not_helper {
            return v;
        }
        let helper = self.add_input(Op::Input(super::op::Input::Helper), Type::Bool);
        let not = self.create(NO_BLOCK, Op::Logic(super::op::LogicOp::Not), Type::Bool, &[helper]);
        self.inputs.push(not);
        self.not_helper = Some(not);
        not
    }

    /// Replaces the input list; cached constants that are no longer inputs are forgotten.
    pub fn set_inputs(&mut self, inputs: Vec<Value>) {
        let mut kept = vec![false; self.nodes.len()];
        inputs.iter().for_each(|v| kept[v.0 as usize] = true);
        self.constants.retain(|_, v| kept[v.0 as usize]);
        if self.not_helper.is_some_and(|v| !kept[v.0 as usize]) {
            self.not_helper = None;
        }
        self.inputs = inputs;
    }

    pub fn add_input(&mut self, op: Op, ty: Type) -> Value {
        let value = self.create(NO_BLOCK, op, ty, &[]);
        self.inputs.push(value);
        value
    }

    /// A phi with one operand slot per predecessor, filled in as the predecessors are lifted.
    pub fn add_phi(&mut self, block: u32, ty: Type, slots: usize) -> Value {
        let value = self.create(block, Op::Phi, ty, &vec![Value(u32::MAX); slots]);
        self.blocks[block as usize].phis.push(value);
        value
    }

    pub fn set_arg(&mut self, value: Value, slot: usize, arg: Value) {
        self.args_mut(value)[slot] = arg;
    }

    pub fn node(&self, value: Value) -> &Node {
        &self.nodes[value.0 as usize]
    }

    pub fn op(&self, value: Value) -> Op {
        self.nodes[value.0 as usize].op
    }

    pub fn ty(&self, value: Value) -> Type {
        self.nodes[value.0 as usize].ty
    }

    pub fn args(&self, value: Value) -> &[Value] {
        let node = &self.nodes[value.0 as usize];
        &self.args[node.first_arg as usize..node.first_arg as usize + node.arg_count as usize]
    }

    pub fn args_mut(&mut self, value: Value) -> &mut [Value] {
        let node = self.nodes[value.0 as usize];
        &mut self.args[node.first_arg as usize..node.first_arg as usize + node.arg_count as usize]
    }

    pub fn replace_op(&mut self, value: Value, op: Op) {
        self.nodes[value.0 as usize].op = op;
    }

    /// Rewrites every argument (and branch condition) through `map`.
    pub fn map_args(&mut self, map: impl Fn(Value) -> Value) {
        for a in &mut self.args {
            if a.0 != u32::MAX {
                *a = map(*a);
            }
        }
        for block in &mut self.blocks {
            if let Terminator::Branch { condition, .. } = &mut block.terminator {
                *condition = map(*condition);
            }
        }
    }

    /// A node in `block` that no block lists yet: its caller places it.
    pub fn create(&mut self, block: u32, op: Op, ty: Type, args: &[Value]) -> Value {
        let value = Value(self.nodes.len() as u32);
        let first_arg = self.args.len() as u32;
        self.args.extend_from_slice(args);
        self.nodes.push(Node { op, ty, block, first_arg, arg_count: args.len() as u16 });
        value
    }
}
