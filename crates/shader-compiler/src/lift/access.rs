use super::context::Lifter;
use super::registers::{SCC, VECTOR_BASE, Var, VarSet};
use crate::cfg::Cfg;
use crate::decoder::spec::Control;
use crate::decoder::{EXEC, Inst, M0, NULL, Program, VCC, Value as Reg};

/// For each block: the registers it reads before writing them, and the ones it writes.
/// A superset of what the lifter touches: every written register also counts as read
/// (predicated writes keep the old value), as do `exec`, `vcc` and SCC wherever they can be implied.
pub struct BlockAccess {
    pub reads_first: Vec<VarSet>,
    pub writes: Vec<VarSet>,
}

pub fn block_access(program: &Program, cfg: &Cfg) -> BlockAccess {
    let mut reads_first = vec![VarSet::default(); cfg.len()];
    let mut writes = vec![VarSet::default(); cfg.len()];
    for (b, block) in cfg.blocks.iter().enumerate() {
        let (reads, defs) = (&mut reads_first[b], &mut writes[b]);
        for inst in &program.insts[block.first as usize..block.end as usize] {
            let mut written = Vec::new();
            each_access(program, inst, |var, write| {
                if !defs.contains(var) {
                    reads.insert(var);
                }
                if write {
                    written.push(var);
                }
            });
            written.into_iter().for_each(|v| defs.insert(v));
        }
    }
    BlockAccess { reads_first, writes }
}

/// Every register an instruction may read, and those it writes (reported as read too).
pub fn each_access(program: &Program, inst: &Inst, mut visit: impl FnMut(Var, bool)) {
    for op in program.operands(inst) {
        let (first, end) = match op.value {
            Reg::Scalar(n) if n != NULL => (n as Var, (n as Var + op.dwords as Var).min(VECTOR_BASE)),
            Reg::Vector(n) => (VECTOR_BASE + n as Var, (VECTOR_BASE + n as Var + op.dwords as Var).min(SCC)),
            Reg::Hardware(253) => (SCC, SCC + 1),
            Reg::Hardware(251) => (VCC as Var, VCC as Var + 2),
            Reg::Hardware(252) => (EXEC as Var, EXEC as Var + 2),
            _ => continue,
        };
        (first..end).for_each(|var| visit(var, op.output));
    }
    if Lifter::per_lane(inst) {
        visit(EXEC as Var, false);
        visit(EXEC as Var + 1, false);
    }
    implied_access(program, inst, &mut visit);
    if inst.row().control == Control::Branch {
        for var in [SCC, VCC as Var, VCC as Var + 1, EXEC as Var, EXEC as Var + 1] {
            visit(var, false);
        }
    }
}

/// Registers some instructions reach without naming them as operands.
fn implied_access(program: &Program, inst: &Inst, visit: &mut impl FnMut(Var, bool)) {
    let first_vector = |output: bool| {
        program.operands(inst).iter().find_map(|o| match o.value {
            Reg::Vector(n) if o.output == output => Some(VECTOR_BASE + n as Var),
            _ => None,
        })
    };
    match inst.name() {
        "ds_append" | "ds_consume" | "s_sendmsg" => visit(M0 as Var, false),
        "v_movrels_b32" => (first_vector(false).unwrap_or(SCC)..SCC).for_each(|v| visit(v, false)),
        "v_movreld_b32" => (first_vector(true).unwrap_or(SCC)..SCC).for_each(|v| visit(v, true)),
        "s_swappc_b64" => {
            (VECTOR_BASE..VECTOR_BASE + 4).for_each(|v| visit(v, false));
            (VECTOR_BASE + FETCHED.start..VECTOR_BASE + FETCHED.end).for_each(|v| visit(v, true));
        }
        _ => {}
    }
}

/// The vector registers a vertex shader's fetch routine fills: input r in v[4+4r..7+4r], up to 16 inputs.
pub const FETCHED: std::ops::Range<Var> = 4..68;
