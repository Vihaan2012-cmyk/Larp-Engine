use std::fmt::{self, Write};

use super::function::{Function, Terminator, Type, Value};
use super::op::Op;

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for &input in &self.inputs {
            writeln!(f, "{}", self.line(input))?;
        }
        for (b, block) in self.blocks.iter().enumerate() {
            writeln!(f, "b{b}:")?;
            for &v in block.phis.iter().chain(&block.body) {
                writeln!(f, "  {}", self.line(v))?;
            }
            match block.terminator {
                Terminator::Jump(to) => writeln!(f, "  jump b{to}")?,
                Terminator::Branch { condition, taken, fall } => writeln!(f, "  branch v{} ? b{taken} : b{fall}", condition.0)?,
                Terminator::Exit => writeln!(f, "  exit")?,
            }
        }
        Ok(())
    }
}

impl Function {
    pub fn line(&self, value: Value) -> String {
        let mut s = format!("v{} = ", value.0);
        let ty = match self.ty(value) {
            Type::Bits => String::new(),
            Type::Bool => ":bool ".into(),
            Type::Tuple(n) => format!(":{n} "),
            Type::Void => ":void ".into(),
        };
        s.push_str(&ty);
        let _ = match self.op(value) {
            Op::Const(c) => write!(s, "{c:#x}"),
            Op::Bool(b) => write!(s, "{b}"),
            op => write!(s, "{op:?}"),
        };
        for (i, a) in self.args(value).iter().enumerate() {
            let _ = write!(s, "{}v{}", if i == 0 { " " } else { ", " }, a.0);
        }
        s
    }
}
