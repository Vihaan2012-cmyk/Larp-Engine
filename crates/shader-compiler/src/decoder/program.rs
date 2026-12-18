use super::decode::{DecodeError, Inst, decode};
use super::flow::{Flow, Scalars, flow};
use super::operand::Operand;

pub struct Program {
    pub wave32: bool,
    pub insts: Vec<Inst>,
    pub operands: Vec<Operand>,
}

impl Program {
    /// Decodes what control flow reaches from the entry; data embedded in the code is left alone.
    pub fn decode(code: &[u32], wave32: bool) -> Result<Self, DecodeError> {
        let mut insts = Vec::with_capacity(code.len() / 2);
        let mut operands = Vec::with_capacity(code.len() * 2);
        let mut covered = Bits::new(code.len());
        let mut starts = Bits::new(code.len());
        let mut pending = vec![0usize];

        while let Some(mut index) = pending.pop() {
            let mut scalars = Scalars::new();
            while index < code.len() {
                if covered.get(index) {
                    if !starts.get(index) {
                        return Err(DecodeError::IntoInstruction { pc: index as u32 * 4 });
                    }
                    break;
                }
                let mut inst = decode(code, index, wave32, &mut operands)?;
                let ops = &operands[inst.operand_range()];
                let next = flow(&inst, ops, &scalars);
                scalars.step(&inst, ops);
                inst.flow = next;

                starts.set(index);
                (index..index + inst.dwords as usize).for_each(|i| covered.set(i));
                index += inst.dwords as usize;
                insts.push(inst);

                match next {
                    Flow::Next | Flow::Call(None) => {}
                    Flow::Branch(target) | Flow::Call(Some(target)) => pending.push(target as usize / 4),
                    Flow::Jump(target) => {
                        pending.push(target as usize / 4);
                        break;
                    }
                    Flow::Exit => break,
                }
            }
        }

        insts.sort_unstable_by_key(|i| i.pc);
        Ok(Self { wave32, insts, operands })
    }

    pub fn operands(&self, inst: &Inst) -> &[Operand] {
        &self.operands[inst.operand_range()]
    }

    pub fn listing(&self) -> impl Iterator<Item = Line<'_>> {
        self.insts.iter().map(move |inst| Line { program: self, inst })
    }
}

pub struct Line<'a> {
    pub program: &'a Program,
    pub inst: &'a Inst,
}

pub fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

struct Bits(Vec<u64>);

impl Bits {
    fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(64)])
    }

    fn get(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 != 0
    }

    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
}
