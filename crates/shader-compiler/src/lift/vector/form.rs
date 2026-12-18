use super::super::context::Lifter;
use crate::decoder::spec::layout::{enc_vop3 as v3, vop1_vop_dpp16 as dpp16, vop2_vop_sdwa as sdwa, vop3_sdst_enc};
use crate::decoder::spec::Family;
use crate::decoder::{Extension, Inst, Operand, Value as Reg};
use crate::ir::{Dpp, FloatOp, IntOp, LogicOp, Op, Type, Value, WaveOp};

const DWORD: u32 = 6;
const DPP8_FETCH_INACTIVE: u32 = 0xEA;

/// How an instruction's sources are read and its result written: VOP3 modifiers, or an SDWA or DPP form.
pub struct Form {
    extension: Extension,
    abs: u32,
    neg: u32,
    omod: u32,
    clamp: bool,
    op_sel: u32,
    sdwa: Option<Sdwa>,
    dpp: Option<Dpp>,
    dpp8: Option<(u32, bool)>,
}

#[derive(Clone, Copy)]
struct Sdwa {
    select: [u32; 2],
    sign: [bool; 2],
    destination: u32,
    unused: u32,
}

impl Form {
    pub fn of(inst: &Inst, operands: &[Operand]) -> Self {
        let mut form = Form {
            extension: inst.extension,
            abs: 0,
            neg: 0,
            omod: 0,
            clamp: false,
            op_sel: 0,
            sdwa: None,
            dpp: None,
            dpp8: None,
        };
        match (inst.family, inst.extension) {
            (Family::Vop3, _) => {
                let sdst = operands.iter().any(|o| o.output && o.field == Some(vop3_sdst_enc::SDST));
                form.abs = if sdst { 0 } else { inst.field(v3::ABS) };
                form.neg = inst.field(v3::NEG);
                form.omod = inst.field(v3::OMOD);
                form.clamp = inst.field(v3::CLAMP) == 1;
                form.op_sel = if sdst { 0 } else { inst.field(v3::OP_SEL) };
            }
            (_, Extension::Sdwa) => {
                form.abs = inst.field(sdwa::SRC0_ABS) | inst.field(sdwa::SRC1_ABS) << 1;
                form.neg = inst.field(sdwa::SRC0_NEG) | inst.field(sdwa::SRC1_NEG) << 1;
                let vopc = inst.family == Family::Vopc;
                if !vopc {
                    form.omod = inst.field(sdwa::OMOD);
                    form.clamp = inst.field(sdwa::CLAMP) == 1;
                }
                form.sdwa = Some(Sdwa {
                    select: [inst.field(sdwa::SRC0_SEL), inst.field(sdwa::SRC1_SEL)],
                    sign: [inst.field(sdwa::SRC0_SEXT) == 1, inst.field(sdwa::SRC1_SEXT) == 1],
                    destination: if vopc { DWORD } else { inst.field(sdwa::DST_SEL) },
                    unused: if vopc { 0 } else { inst.field(sdwa::DST_UNUSED) },
                });
            }
            (_, Extension::Dpp16) => {
                form.abs = inst.field(dpp16::SRC0_ABS) | inst.field(dpp16::SRC1_ABS) << 1;
                form.neg = inst.field(dpp16::SRC0_NEG) | inst.field(dpp16::SRC1_NEG) << 1;
                form.dpp = Some(Dpp {
                    control: inst.field(dpp16::DPP_CTRL) as u16,
                    row_mask: inst.field(dpp16::ROW_MASK) as u8,
                    bank_mask: inst.field(dpp16::BANK_MASK) as u8,
                    bound_ctrl: inst.field(dpp16::BOUND_CTRL) == 1,
                    fetch_inactive: inst.field(dpp16::FI) == 1,
                });
            }
            (_, Extension::Dpp8) => form.dpp8 = Some((inst.words[1] >> 8, inst.field(dpp16::SRC0) == DPP8_FETCH_INACTIVE)),
            _ => {}
        }
        form
    }

    pub fn plain(&self) -> bool {
        self.extension == Extension::None && self.abs | self.neg | self.omod | self.op_sel == 0 && !self.clamp
    }

    pub fn op_sel(&self) -> u32 {
        self.op_sel
    }

    pub fn has_output_modifiers(&self) -> bool {
        self.omod != 0 || self.clamp
    }

    /// The sources as values, the form applied; `float` says which take the float modifiers abs and neg.
    pub fn sources(&self, cx: &mut Lifter, sources: &[&Operand], float: impl Fn(usize) -> bool) -> Option<Vec<Value>> {
        let mut values = self.source_bits(cx, sources)?;
        for (i, v) in values.iter_mut().enumerate() {
            let (abs, neg) = self.modifiers(i);
            if (abs || neg) && !float(i) {
                return None;
            }
            if abs {
                *v = cx.float(FloatOp::Abs, &[*v]);
            }
            if neg {
                *v = cx.float(FloatOp::Neg, &[*v]);
            }
        }
        Some(values)
    }

    /// The sources' bits with the SDWA select or DPP read applied, but not abs and neg.
    pub fn source_bits(&self, cx: &mut Lifter, sources: &[&Operand]) -> Option<Vec<Value>> {
        let mut values = Vec::with_capacity(sources.len());
        for (i, op) in sources.iter().enumerate() {
            if op.dwords != 1 {
                return None;
            }
            let mut v = cx.read(op, 0)?;
            if let Some(s) = self.sdwa.filter(|_| i < 2) {
                v = select_bits(cx, v, s.select[i], s.sign[i]);
            }
            if i == 0 {
                let active = cx.exec();
                if let Some(dpp) = self.dpp {
                    v = cx.add(Op::Wave(WaveOp::DppRead(dpp)), Type::Bits, &[v, active]);
                }
                if let Some((lanes, fetch_inactive)) = self.dpp8 {
                    v = cx.add(Op::Wave(WaveOp::Dpp8Read { lanes, fetch_inactive }), Type::Bits, &[v, active]);
                }
            }
            values.push(v);
        }
        Some(values)
    }

    /// (abs, neg) for source `i`.
    pub fn modifiers(&self, i: usize) -> (bool, bool) {
        (self.abs >> i & 1 == 1, self.neg >> i & 1 == 1)
    }

    pub fn sdwa(&self) -> bool {
        self.sdwa.is_some()
    }

    pub fn omod(&self) -> u32 {
        self.omod
    }

    pub fn clamp(&self) -> bool {
        self.clamp
    }

    /// Output modifiers for a float result.
    pub fn float_result(&self, cx: &mut Lifter, mut r: Value) -> Value {
        let scale = match self.omod {
            1 => Some(0x4000_0000),
            2 => Some(0x4080_0000),
            3 => Some(0x3f00_0000),
            _ => None,
        };
        if let Some(scale) = scale {
            let scale = cx.constant(scale);
            r = cx.float(FloatOp::Mul, &[r, scale]);
        }
        if self.clamp {
            r = cx.float(FloatOp::Clamp, &[r]);
        }
        r
    }

    /// Writes a vector result: into the SDWA destination bits, under the DPP write masks, for active lanes.
    pub fn write(&self, cx: &mut Lifter, dst: &Operand, mut r: Value) {
        let Reg::Vector(_) = dst.value else { return cx.write(dst, 0, r) };
        if let Some(s) = self.sdwa.filter(|s| s.destination != DWORD) {
            let Some(old) = cx.read(dst, 0) else { return };
            r = place_bits(cx, r, old, s.destination, s.unused);
        }
        if let Some(dpp) = self.dpp {
            let (Some(old), active) = (cx.read(dst, 0), cx.exec()) else { return };
            let writes = cx.add(Op::Wave(WaveOp::DppWrites(dpp)), Type::Bool, &[active]);
            let enabled = cx.logic(LogicOp::And, &[writes, active]);
            let value = cx.select(enabled, r, old);
            return cx.write(dst, 0, value);
        }
        cx.write_active(dst, 0, r);
    }
}

/// An SDWA source select: a byte or word of the register, zero- or sign-extended, or the whole dword.
fn select_bits(cx: &mut Lifter, v: Value, select: u32, sign: bool) -> Value {
    let (offset, width) = match select {
        0..=3 => (8 * select, 8),
        4 | 5 => (16 * (select - 4), 16),
        _ => return v,
    };
    let (offset, width) = (cx.constant(offset), cx.constant(width));
    cx.int(if sign { IntOp::BfeI } else { IntOp::BfeU }, &[v, offset, width])
}

/// An SDWA destination select: the result's low bits placed at the selected byte or word; the other bits
/// zero (`unused` 0), the field's sign extended upward (1), or kept from the old value (2).
fn place_bits(cx: &mut Lifter, r: Value, old: Value, select: u32, unused: u32) -> Value {
    let (offset, width) = match select {
        0..=3 => (8 * select, 8),
        _ => (16 * (select - 4), 16),
    };
    let (offset_v, width_v, zero) = (cx.constant(offset), cx.constant(width), cx.constant(0));
    let field = match unused {
        1 => cx.int(IntOp::BfeI, &[r, zero, width_v]),
        _ => cx.int(IntOp::BfeU, &[r, zero, width_v]),
    };
    let placed = cx.int(IntOp::Shl, &[field, offset_v]);
    match unused {
        2 => {
            let mask = cx.constant(((1u64 << width) - 1) as u32 * (1 << offset));
            cx.int(IntOp::Bfi, &[mask, placed, old])
        }
        _ => placed,
    }
}
