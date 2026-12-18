use std::fmt;

use super::decode::{Extension, Inst};
use super::program::Line;
use super::operand::{Operand, Value};
use super::spec::Family;

impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}{}", self.inst.name(), suffix(self.inst))?;
        let shown = self.program.operands(self.inst).iter().filter(|o| !o.implicit && o.field.is_some() && o.dwords > 0);
        for (i, op) in shown.enumerate() {
            write!(f, "{}{}", if i == 0 { " " } else { ", " }, OperandText(op))?;
        }
        Ok(())
    }
}

fn suffix(inst: &Inst) -> &'static str {
    match (inst.family, inst.extension) {
        (_, Extension::Sdwa) => "_sdwa",
        (_, Extension::Dpp16) => "_dpp",
        (_, Extension::Dpp8) => "_dpp8",
        (Family::Vop1 | Family::Vop2 | Family::Vopc, _) => "_e32",
        (Family::Vop3, _) => "_e64",
        _ => "",
    }
}

struct OperandText<'a>(&'a Operand);

impl fmt::Display for OperandText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let op = self.0;
        match op.value {
            Value::Scalar(n) => scalar(f, n, op.dwords),
            Value::Vector(n) => range(f, "v", n as u32, op.dwords),
            Value::Int(n) => write!(f, "{n}"),
            Value::Float(code) => f.write_str(inline_float(code)),
            Value::Literal(v) => write!(f, "{v:#x}"),
            Value::Hardware(code) => f.write_str(hardware(code)),
            Value::Immediate(v) if v > 9 => write!(f, "{v:#x}"),
            Value::Immediate(v) => write!(f, "{v}"),
            Value::Label(pc) => write!(f, "@{pc:#x}"),
            Value::Memory | Value::Pc | Value::Implied(_) => Ok(()),
        }
    }
}

fn scalar(f: &mut fmt::Formatter, n: u8, dwords: u8) -> fmt::Result {
    match (n, dwords) {
        (0..=105, _) => range(f, "s", n as u32, dwords),
        (106, 2) => f.write_str("vcc"),
        (106, _) => f.write_str("vcc_lo"),
        (107, _) => f.write_str("vcc_hi"),
        (108..=123, _) => range(f, "ttmp", n as u32 - 108, dwords),
        (124, _) => f.write_str("m0"),
        (125, _) => f.write_str("null"),
        (126, 2) => f.write_str("exec"),
        (126, _) => f.write_str("exec_lo"),
        _ => f.write_str("exec_hi"),
    }
}

fn range(f: &mut fmt::Formatter, prefix: &str, n: u32, dwords: u8) -> fmt::Result {
    match dwords {
        0 | 1 => write!(f, "{prefix}{n}"),
        d => write!(f, "{prefix}[{n}:{}]", n + d as u32 - 1),
    }
}

fn inline_float(code: u8) -> &'static str {
    ["0.5", "-0.5", "1.0", "-1.0", "2.0", "-2.0", "4.0", "-4.0", "0.15915494"][(code - 240) as usize]
}

fn hardware(code: u8) -> &'static str {
    match code {
        235 => "src_shared_base",
        236 => "src_shared_limit",
        237 => "src_private_base",
        238 => "src_private_limit",
        239 => "src_pops_exiting_wave_id",
        251 => "src_vccz",
        252 => "src_execz",
        253 => "src_scc",
        254 => "src_lds_direct",
        _ => "src_unknown",
    }
}
