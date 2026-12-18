use super::operand::{self, LITERAL, Operand, Operands, Value};
use super::spec::{self, DataFormat, FAMILY_BY_TOP_BITS, Family, Field, OperandKind, OperandSpec, ROWS, Row, layout};
use super::flow::Flow;
use super::{extension, image, memory};

pub use extension::Extension;

pub const MAX_DWORDS: usize = 6;

#[derive(Clone, Copy, Debug)]
pub struct Inst {
    pub pc: u32,
    pub row: u16,
    pub family: Family,
    pub extension: Extension,
    pub dwords: u8,
    pub operand_count: u8,
    pub first_operand: u32,
    pub flow: Flow,
    pub words: [u32; MAX_DWORDS],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    Truncated { pc: u32 },
    UnknownEncoding { pc: u32, word: u32 },
    UnknownOpcode { pc: u32, family: Family, opcode: u32 },
    IntoInstruction { pc: u32 },
}

impl Inst {
    pub fn row(&self) -> &'static Row {
        &ROWS[self.row as usize]
    }

    pub fn instruction(&self) -> &'static spec::Instruction {
        self.row().instruction()
    }

    pub fn name(&self) -> &'static str {
        self.instruction().name
    }

    pub fn field(&self, field: Field) -> u32 {
        field.get(&self.words)
    }

    pub fn bytes(&self) -> u32 {
        self.dwords as u32 * 4
    }

    pub fn operand_range(&self) -> std::ops::Range<usize> {
        let first = self.first_operand as usize;
        first..first + self.operand_count as usize
    }
}

pub fn decode(code: &[u32], index: usize, wave32: bool, out: &mut Vec<Operand>) -> Result<Inst, DecodeError> {
    let pc = index as u32 * 4;
    let word = |i: usize| code.get(index + i).copied().ok_or(DecodeError::Truncated { pc });
    let head = [word(0)?, word(1).unwrap_or(0)];

    let family = family_of(head[0]).ok_or(DecodeError::UnknownEncoding { pc, word: head[0] })?;
    let opcode = opcode_field(family).get(&head);
    let row = spec::opcode_rows(family)
        .get(opcode as usize)
        .copied()
        .filter(|&r| r != u16::MAX)
        .ok_or(DecodeError::UnknownOpcode { pc, family, opcode })?;
    let spec_row = &ROWS[row as usize];

    let extension = extension::detect(family, spec_row, head[0]);
    let mut dwords = spec_row.dwords as usize + extension.dwords();
    if family == Family::Mimg {
        dwords += layout::enc_mimg::NSA.get(&head) as usize;
    }

    let mut words = [0u32; MAX_DWORDS];
    for (i, w) in words.iter_mut().enumerate().take(dwords) {
        *w = word(i)?;
    }

    let builtin = spec_row.operands.iter().find_map(|s| s.field.filter(|f| f.width() == 32)).map(|f| f.get(&words));
    let literal = if builtin.is_some() {
        builtin
    } else if extension == Extension::None && literal_fields(family).iter().any(|f| f.get(&words) == LITERAL) {
        let value = word(dwords)?;
        words[dwords] = value;
        dwords += 1;
        Some(value)
    } else {
        None
    };

    let first_operand = out.len() as u32;
    let mut operands = Operands::new(out);
    for spec in spec_row.operands {
        let value = extension::value(extension, family, spec, &words).unwrap_or_else(|| field_value(spec, &words, pc, literal));
        operands.push(Operand {
            value,
            field: spec.field,
            dwords: operand_dwords(spec, wave32),
            kind: spec.kind,
            format: spec.format,
            output: spec.output,
            implicit: spec.implicit,
        });
    }

    let name = spec_row.instruction().name;
    match family {
        Family::Mimg => image::shape(&mut operands, name, &words),
        Family::Mubuf | Family::Mtbuf => memory::shape_buffer(&mut operands, family, &words),
        Family::Global | Family::Scratch => memory::shape_flat(&mut operands, family, &words),
        _ => {}
    }

    let operand_count = operands.as_slice().len() as u8;
    Ok(Inst {
        pc,
        row,
        family,
        extension,
        dwords: dwords as u8,
        operand_count,
        first_operand,
        flow: Flow::Next,
        words,
    })
}

fn family_of(word: u32) -> Option<Family> {
    let family = FAMILY_BY_TOP_BITS[(word >> 23) as usize]?;
    if family != Family::Flat {
        return Some(family);
    }
    match layout::enc_flat::SEG.get(&[word]) {
        0 => Some(Family::Flat),
        1 => Some(Family::Scratch),
        2 => Some(Family::Global),
        _ => None,
    }
}

fn opcode_field(family: Family) -> Field {
    use layout::*;
    match family {
        Family::Sop1 => enc_sop1::OP,
        Family::Sopc => enc_sopc::OP,
        Family::Sopp => enc_sopp::OP,
        Family::Sopk => enc_sopk::OP,
        Family::Sop2 => enc_sop2::OP,
        Family::Smem => enc_smem::OP,
        Family::Vop1 => enc_vop1::OP,
        Family::Vopc => enc_vopc::OP,
        Family::Vop2 => enc_vop2::OP,
        Family::Vintrp => enc_vintrp::OP,
        Family::Vop3 => enc_vop3::OP,
        Family::Vop3p => enc_vop3p::OP,
        Family::Ds => enc_ds::OP,
        Family::Mubuf => enc_mubuf::OP,
        Family::Mtbuf => enc_mtbuf::OP,
        Family::Mimg => enc_mimg::OP,
        Family::Exp => Field::one(0, 0),
        Family::Flat => enc_flat::OP,
        Family::Global => enc_flat_glbl::OP,
        Family::Scratch => enc_flat_scratch::OP,
    }
}

/// The hardware reads a literal whenever one of these says so, whether or not the instruction uses it.
fn literal_fields(family: Family) -> &'static [Field] {
    use layout::*;
    match family {
        Family::Sop1 => &[enc_sop1::SSRC0],
        Family::Sop2 => &[enc_sop2::SSRC0, enc_sop2::SSRC1],
        Family::Sopc => &[enc_sopc::SSRC0, enc_sopc::SSRC1],
        Family::Vop1 => &[enc_vop1::SRC0],
        Family::Vop2 => &[enc_vop2::SRC0],
        Family::Vopc => &[enc_vopc::SRC0],
        Family::Vop3 => &[enc_vop3::SRC0, enc_vop3::SRC1, enc_vop3::SRC2],
        Family::Vop3p => &[enc_vop3p::SRC0, enc_vop3p::SRC1, enc_vop3p::SRC2],
        _ => &[],
    }
}

fn field_value(spec: &OperandSpec, words: &[u32], pc: u32, literal: Option<u32>) -> Value {
    let Some(field) = spec.field else {
        return operand::implied(spec.kind);
    };
    let raw = field.get(words);
    if spec.scale > 1 {
        return Value::Scalar((raw * spec.scale as u32) as u8);
    }
    match spec.kind {
        OperandKind::Vgpr if field.width() < 9 => Value::Vector(raw as u8),
        OperandKind::Label => Value::Label(pc.wrapping_add(4).wrapping_add((raw as i16 as i32 * 4) as u32)),
        kind if field.width() <= 9 && (operand::takes_source_code(kind) || kind == OperandKind::Vgpr) => match literal {
            Some(value) if raw == LITERAL => Value::Literal(value),
            _ => operand::source(raw),
        },
        _ => Value::Immediate(raw),
    }
}

fn operand_dwords(spec: &OperandSpec, wave32: bool) -> u8 {
    if spec.format == DataFormat::NumM64 {
        return if wave32 { 1 } else { 2 };
    }
    spec.bits.div_ceil(32).max(1) as u8
}
