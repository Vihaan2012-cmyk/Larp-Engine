use super::operand::{self, VCC, Value};
use super::spec::layout::{enc_vop1, enc_vop2, vop1_vop_dpp16 as dpp, vop2_vop_sdwa as sdwa, vopc_vop_sdwa_sdst_enc as sdwa_vopc};
use super::spec::{Family, OperandSpec, Row};

const SDWA: u32 = 0xF9;
const DPP16: u32 = 0xFA;
const DPP8: u32 = 0xE9;
const DPP8_FETCH_INACTIVE: u32 = 0xEA;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extension {
    None,
    Sdwa,
    Dpp16,
    Dpp8,
}

impl Extension {
    pub fn dwords(self) -> usize {
        if self == Extension::None { 0 } else { 1 }
    }
}

pub fn detect(family: Family, row: &Row, word: u32) -> Extension {
    if !matches!(family, Family::Vop1 | Family::Vop2 | Family::Vopc) || row.dwords != 1 {
        return Extension::None;
    }
    match enc_vop1::SRC0.get(&[word]) {
        SDWA => Extension::Sdwa,
        DPP16 => Extension::Dpp16,
        DPP8 | DPP8_FETCH_INACTIVE => Extension::Dpp8,
        _ => Extension::None,
    }
}

pub fn value(extension: Extension, family: Family, spec: &OperandSpec, words: &[u32]) -> Option<Value> {
    let src0 = spec.field == Some(enc_vop1::SRC0);
    let src1 = spec.field == Some(enc_vop2::VSRC1);
    let vopc_dst = family == Family::Vopc && spec.output && spec.field.is_none();
    match extension {
        Extension::Sdwa if src0 => Some(register(sdwa::VSRC0.get(words), sdwa::S0.get(words))),
        Extension::Sdwa if src1 => Some(register(enc_vop2::VSRC1.get(words), sdwa::S1.get(words))),
        Extension::Sdwa if vopc_dst => Some(match sdwa_vopc::SD.get(words) {
            1 => operand::source(sdwa_vopc::SDST.get(words)),
            _ => Value::Scalar(VCC),
        }),
        Extension::Dpp16 | Extension::Dpp8 if src0 => Some(Value::Vector(dpp::VSRC0.get(words) as u8)),
        _ => None,
    }
}

fn register(raw: u32, scalar: u32) -> Value {
    if scalar == 1 { operand::source(raw) } else { Value::Vector(raw as u8) }
}
