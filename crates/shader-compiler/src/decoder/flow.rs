use super::decode::Inst;
use super::operand::{Operand, Value};
use super::spec::Control;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Next,
    Branch(u32),
    Jump(u32),
    Call(Option<u32>),
    Exit,
}

pub fn flow(inst: &Inst, operands: &[Operand], scalars: &Scalars) -> Flow {
    let label = || operands.iter().find_map(|o| if let Value::Label(t) = o.value { Some(t) } else { None });
    let register = || operands.iter().find_map(|o| if let Value::Scalar(n) = o.value { scalars.get(n) } else { None });
    match inst.row().control {
        Control::Call => Flow::Call(label()),
        Control::SwapPc => Flow::Call(register()),
        Control::SetPc => register().map_or(Flow::Exit, Flow::Jump),
        Control::End => Flow::Exit,
        Control::Branch => label().map_or(Flow::Next, Flow::Branch),
        Control::Jump => label().map_or(Flow::Exit, Flow::Jump),
        _ => Flow::Next,
    }
}

/// Scalar registers holding known values along one path: enough to follow `s_getpc` + add + `s_setpc`.
pub struct Scalars {
    values: [Option<u32>; 128],
}

impl Scalars {
    pub fn new() -> Self {
        Self { values: [None; 128] }
    }

    pub fn get(&self, register: u8) -> Option<u32> {
        self.values.get(register as usize).copied().flatten()
    }

    pub fn step(&mut self, inst: &Inst, operands: &[Operand]) {
        let input = |i: usize| {
            let op = operands.iter().filter(|o| !o.output).nth(i)?;
            match op.value {
                Value::Scalar(n) => self.get(n),
                Value::Literal(v) => Some(v),
                Value::Int(v) => Some(v as i32 as u32),
                _ => None,
            }
        };
        let result = match inst.row().control {
            Control::GetPc => [Some(inst.pc + inst.bytes()), Some(0)],
            Control::Move => [input(0), None],
            Control::Add => [input(0).zip(input(1)).map(|(a, b)| a.wrapping_add(b)), None],
            Control::Sub => [input(0).zip(input(1)).map(|(a, b)| a.wrapping_sub(b)), None],
            _ => [None, None],
        };

        for op in operands.iter().filter(|o| o.output) {
            if let Value::Scalar(n) = op.value {
                for k in 0..op.dwords as usize {
                    if let Some(slot) = self.values.get_mut(n as usize + k) {
                        *slot = result.get(k).copied().flatten();
                    }
                }
            }
        }
    }
}
