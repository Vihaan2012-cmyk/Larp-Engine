use crate::decoder::spec::{DataFormat, Group};
use crate::decoder::{EXEC, Inst, Operand, Program, VCC, Value as Reg};
use crate::ir::{Compare, Function, Input, IntOp, Number, Op, Test, Type, Value, WaveOp};

use super::registers::{Registers, SCC, VECTOR_BASE, Var, VarSet, input, type_of};

const VCCZ: u8 = 251;
const EXECZ: u8 = 252;
const SCC_CODE: u8 = 253;

/// The lifter's view of one block: registers in, registers out, all through SSA.
pub struct Lifter<'a> {
    pub f: &'a mut Function,
    pub program: &'a Program,
    pub registers: &'a mut Registers,
    pub block: u32,
    /// Registers the access prediction says this block reads before writing; others must be written here first.
    pub predicted: VarSet,
    pub defined: VarSet,
    /// This lane's `exec` bit, until `exec` is written.
    pub exec_bit: Option<Value>,
}

impl Lifter<'_> {
    pub fn add(&mut self, op: Op, ty: Type, args: &[Value]) -> Value {
        self.f.add(self.block, op, ty, args)
    }

    pub fn constant(&mut self, value: u32) -> Value {
        self.f.constant(value)
    }

    pub fn int(&mut self, op: IntOp, args: &[Value]) -> Value {
        self.add(Op::Int(op), Type::Bits, args)
    }

    pub fn float(&mut self, op: crate::ir::FloatOp, args: &[Value]) -> Value {
        self.add(Op::Float(op), Type::Bits, args)
    }

    pub fn compare(&mut self, test: Test, ty: Number, args: &[Value]) -> Value {
        self.add(Op::Compare(Compare { test, ty }), Type::Bool, args)
    }

    pub fn logic(&mut self, op: crate::ir::LogicOp, args: &[Value]) -> Value {
        self.add(Op::Logic(op), Type::Bool, args)
    }

    pub fn select(&mut self, condition: Value, yes: Value, no: Value) -> Value {
        let ty = self.f.ty(yes);
        self.add(Op::Select, ty, &[condition, yes, no])
    }

    /// Whether any of the words is non-zero.
    pub fn nonzero(&mut self, words: &[Value]) -> Value {
        let mut any = words[0];
        for &w in &words[1..] {
            any = self.int(IntOp::Or, &[any, w]);
        }
        let zero = self.constant(0);
        self.compare(Test::Ne, Number::U32, &[any, zero])
    }

    /// Every dword of every source, or None if one cannot be read as data.
    pub fn sources(&mut self, sources: &[&Operand]) -> Option<Vec<Vec<Value>>> {
        sources.iter().map(|op| (0..op.dwords as usize).map(|k| self.read(op, k)).collect()).collect()
    }

    pub fn put(&mut self, op: Option<&Operand>, words: &[Value]) {
        if let Some(op) = op {
            for (k, &w) in words.iter().enumerate().take(op.dwords as usize) {
                self.write(op, k, w);
            }
        }
    }

    /// A boolean as the word 1 or 0.
    pub fn bits(&mut self, condition: Value) -> Value {
        let (one, zero) = (self.constant(1), self.constant(0));
        self.add(Op::Select, Type::Bits, &[condition, one, zero])
    }

    pub fn boolean(&mut self, value: bool) -> Value {
        self.f.boolean(value)
    }

    pub fn get(&mut self, var: Var) -> Value {
        if !self.defined.contains(var) && !self.predicted.contains(var) {
            self.f.unpredicted_reads += 1;
        }
        self.value_of(var)
    }

    /// A register's current value, outside the instruction semantics (phi operands, entry inputs).
    pub fn value_of(&mut self, var: Var) -> Value {
        if let Some(value) = self.registers.get(var) {
            return value;
        }
        let value = self.f.add_input(input(var, self.registers.vector_inputs), type_of(var));
        self.registers.set_input(var, value);
        value
    }

    pub fn set(&mut self, var: Var, value: Value) {
        if var == EXEC as Var || var == EXEC as Var + 1 {
            self.exec_bit = None;
        }
        self.defined.insert(var);
        self.registers.set(var, value);
    }

    pub fn wave_dwords(&self) -> usize {
        if self.f.wave32 { 1 } else { 2 }
    }

    /// Dword `k` of an operand, as data.
    pub fn read(&mut self, op: &Operand, k: usize) -> Option<Value> {
        Some(match op.value {
            Reg::Scalar(n) if n as usize + k <= 127 => self.get(n as Var + k as Var),
            Reg::Vector(n) if n as usize + k < 256 => self.get(VECTOR_BASE + n as Var + k as Var),
            Reg::Int(v) => self.constant(wide_int(v, op.format, k)),
            Reg::Float(code) => self.constant(inline_float(code, op.format, k)),
            Reg::Literal(v) | Reg::Immediate(v) => self.constant(literal_dword(v, op.format, k)),
            Reg::Hardware(SCC_CODE) => {
                let scc = self.get(SCC);
                self.bits(scc)
            }
            Reg::Hardware(VCCZ) => {
                let zero = self.is_zero(VCC as Var);
                self.bits(zero)
            }
            Reg::Hardware(EXECZ) => {
                let zero = self.is_zero(EXEC as Var);
                self.bits(zero)
            }
            Reg::Hardware(code) => self.f.add_input(Op::Input(Input::Hardware(code)), Type::Bits),
            _ => return None,
        })
    }

    pub fn write(&mut self, op: &Operand, k: usize, value: Value) {
        match op.value {
            Reg::Scalar(n) if n as usize + k <= 127 && n != crate::decoder::NULL => self.set(n as Var + k as Var, value),
            Reg::Vector(n) if n as usize + k < 256 => self.set(VECTOR_BASE + n as Var + k as Var, value),
            _ => {}
        }
    }

    /// A vector register write that only lanes with their `exec` bit set perform.
    pub fn write_active(&mut self, op: &Operand, k: usize, value: Value) {
        let Reg::Vector(n) = op.value else {
            return self.write(op, k, value);
        };
        if n as usize + k >= 256 {
            return;
        }
        let var = VECTOR_BASE + n as Var + k as Var;
        let active = self.exec();
        if self.f.op(active) == Op::Bool(true) {
            return self.set(var, value);
        }
        let old = self.get(var);
        let value = self.add(Op::Select, Type::Bits, &[active, value, old]);
        self.set(var, value);
    }

    /// This lane's bit of a mask held in scalar registers (or given as a constant).
    pub fn lane_bit(&mut self, op: &Operand) -> Option<Value> {
        let lo = self.read(op, 0)?;
        let hi = if self.f.wave32 { self.constant(0) } else { self.read(op, 1)? };
        Some(self.add(Op::Wave(WaveOp::LaneBit), Type::Bool, &[lo, hi]))
    }

    /// Whether a mask register (pair) is all zeros: the whole wave's test, not a lane's.
    pub fn is_zero(&mut self, var: Var) -> Value {
        let mut word = self.get(var);
        if !self.f.wave32 {
            let hi = self.get(var + 1);
            word = self.add(Op::Int(IntOp::Or), Type::Bits, &[word, hi]);
        }
        let zero = self.constant(0);
        self.add(Op::Compare(Compare { test: Test::Eq, ty: Number::U32 }), Type::Bool, &[word, zero])
    }

    pub fn exec(&mut self) -> Value {
        if let Some(bit) = self.exec_bit {
            return bit;
        }
        let lo = self.get(EXEC as Var);
        let hi = if self.f.wave32 { self.constant(0) } else { self.get(EXEC as Var + 1) };
        let initial = self.f.op(lo) == Op::Input(Input::Scalar(EXEC)) && (self.f.wave32 || self.f.op(hi) == Op::Input(Input::Scalar(EXEC + 1)));
        // A thread exists only for a lane that is live at dispatch, so its bit of the initial `exec` is
        // set, except for a pixel shader's helper lanes.
        let bit = match (initial, self.f.helpers) {
            (true, false) => self.boolean(true),
            (true, true) => self.f.not_helper(),
            _ => self.add(Op::Wave(WaveOp::LaneBit), Type::Bool, &[lo, hi]),
        };
        self.exec_bit = Some(bit);
        bit
    }

    /// Every lane's boolean gathered into a mask, as the dwords the registers hold.
    pub fn ballot(&mut self, bit: Value) -> [Value; 2] {
        let mask = self.add(Op::Wave(WaveOp::Ballot), Type::Tuple(2), &[bit]);
        [self.add(Op::Extract(0), Type::Bits, &[mask]), self.add(Op::Extract(1), Type::Bits, &[mask])]
    }

    pub fn write_mask(&mut self, op: &Operand, bit: Value) {
        let dwords = self.ballot(bit);
        for (k, d) in dwords.into_iter().enumerate().take(self.wave_dwords()) {
            self.write(op, k, d);
        }
    }

    /// Whether the instruction works per lane, so its vector writes and memory effects follow `exec`.
    pub fn per_lane(inst: &Inst) -> bool {
        matches!(inst.instruction().group, Group::Valu | Group::Vmem | Group::Export) && inst.name() != "v_writelane_b32"
    }
}

/// A 32-bit literal is a double's high dword; for anything else it is the low one.
fn literal_dword(v: u32, format: DataFormat, k: usize) -> u32 {
    match (format == DataFormat::NumF64, k) {
        (true, 0) | (false, 1..) => 0,
        _ => v,
    }
}

fn wide_int(v: i8, format: DataFormat, k: usize) -> u32 {
    let wide = matches!(format, DataFormat::NumF64 | DataFormat::NumI64 | DataFormat::NumU64 | DataFormat::NumB64);
    match (wide, k) {
        (true, 1) => if v < 0 { u32::MAX } else { 0 },
        (true, _) if format == DataFormat::NumF64 => 0,
        _ => v as i32 as u32,
    }
}

/// Inline float constants take the operand's width: 16-bit halves, 32-bit floats, or a double's dwords.
fn inline_float(code: u8, format: DataFormat, k: usize) -> u32 {
    const F32: [u32; 9] = [0x3f00_0000, 0xbf00_0000, 0x3f80_0000, 0xbf80_0000, 0x4000_0000, 0xc000_0000, 0x4080_0000, 0xc080_0000, 0x3e22_f983];
    const F16: [u32; 9] = [0x3800, 0xb800, 0x3c00, 0xbc00, 0x4000, 0xc000, 0x4400, 0xc400, 0x3118];
    const F64: [u64; 9] = [
        0x3fe0_0000_0000_0000,
        0xbfe0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0xc000_0000_0000_0000,
        0x4010_0000_0000_0000,
        0xc010_0000_0000_0000,
        0x3fc4_5f30_6dc9_c882,
    ];
    let i = (code - 240) as usize;
    match format {
        DataFormat::NumF64 => (F64[i] >> (32 * k)) as u32,
        DataFormat::NumF16 | DataFormat::NumPk2F16 => F16[i],
        _ if k == 0 => F32[i],
        _ => 0,
    }
}
