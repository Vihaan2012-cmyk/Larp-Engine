mod access;
mod context;
mod export;
mod hardware;
mod image;
mod liveness;
mod machine;
mod memory;
mod phis;
mod registers;
mod scalar;
mod vector;
mod wide;

use crate::cfg::{Analysis, Cfg, Exit, frontiers};
use crate::decoder::spec::Control;
use crate::decoder::{EXEC, Inst, Program, VCC};
use crate::ir::{Function, LogicOp, Op, Terminator, Type, Value};
use context::Lifter;
use registers::{Registers, SCC, Var, VarSet};

/// The program as SSA: one thread per lane, registers as values.
/// Phis go where definitions meet and the register is live; one walk of the dominator tree
/// then lifts every block with each register's current value at hand.
/// `vector_inputs`: how many vector registers the hardware initialises; the rest start undefined.
/// `pixel`: a pixel shader, whose helper lanes start with their `exec` bit clear.
pub fn lift(program: &Program, analysis: &Analysis, vector_inputs: u8, pixel: bool) -> Function {
    let cfg = &analysis.cfg;
    let mut f = Function::new(program.wave32, pixel, cfg.len());
    let access = access::block_access(program, cfg);
    let live_in = liveness::live_in(cfg, &access, &analysis.rpo);
    let phis = phis::place(&mut f, cfg, &frontiers(cfg, &analysis.dominators), &access, &live_in);
    let predicted = &access.reads_first;

    let mut registers = Registers::new(vector_inputs);
    let mut walk: Vec<(u32, usize, usize)> = Vec::new();
    let root = analysis.dominators.root();
    let mark = lift_block(&mut f, program, cfg, &phis, predicted, &mut registers, root);
    walk.push((root, 0, mark));
    while let Some(top) = walk.last_mut() {
        let (block, next, mark) = *top;
        match analysis.dominators.children(block).get(next) {
            Some(&child) => {
                top.1 += 1;
                let mark = lift_block(&mut f, program, cfg, &phis, predicted, &mut registers, child);
                walk.push((child, 0, mark));
            }
            None => {
                registers.restore(mark);
                walk.pop();
            }
        }
    }
    f
}

/// Lifts one block and hands its exit values to its successors' phis; returns where its definitions start.
fn lift_block(
    f: &mut Function,
    program: &Program,
    cfg: &Cfg,
    phis: &[Vec<(Var, Value)>],
    predicted: &[VarSet],
    registers: &mut Registers,
    b: u32,
) -> usize {
    let mark = registers.mark();
    let block = cfg.blocks[b as usize];
    let mut cx = Lifter { f, program, registers, block: b, predicted: predicted[b as usize], defined: VarSet::default(), exec_bit: None };
    if b == 0 {
        let before_entry = cfg.predecessors(0).len();
        for &(var, phi) in &phis[0] {
            let input = cx.value_of(var);
            cx.f.set_arg(phi, before_entry, input);
        }
    }
    for &(var, phi) in &phis[b as usize] {
        cx.set(var, phi);
    }
    for index in block.first..block.end {
        instruction(&mut cx, index);
    }
    let terminator = terminator(&mut cx, block.end - 1, block.exit, cfg.successors(b));
    for &s in cfg.successors(b) {
        for (slot, _) in cfg.predecessors(s).iter().enumerate().filter(|(_, p)| **p == b) {
            for &(var, phi) in &phis[s as usize] {
                let value = cx.value_of(var);
                cx.f.set_arg(phi, slot, value);
            }
        }
    }
    cx.f.blocks[b as usize].terminator = terminator;
    mark
}

fn instruction(cx: &mut Lifter, index: u32) {
    let inst = &cx.program.insts[index as usize];
    if matches!(inst.row().control, Control::Branch | Control::Jump | Control::SetPc | Control::End) || scheduling_only(inst) {
        return;
    }
    if !(scalar::lift(cx, inst) || vector::lift(cx, inst) || memory::lift(cx, inst) || image::lift(cx, inst) || export::lift(cx, inst) || hardware::lift(cx, inst)) {
        machine::lift(cx, index, inst);
    }
}

/// Hints to the hardware's scheduler and caches; no effect on any value.
fn scheduling_only(inst: &Inst) -> bool {
    matches!(
        inst.name(),
        "s_nop" | "v_nop" | "s_code_end" | "s_waitcnt" | "s_waitcnt_vscnt" | "s_waitcnt_vmcnt" | "s_waitcnt_expcnt" | "s_waitcnt_lgkmcnt"
            | "s_waitcnt_depctr" | "s_inst_prefetch" | "s_clause" | "s_setprio" | "s_sleep" | "s_icache_inv" | "s_ttracedata"
            | "s_ttracedata_imm" | "s_round_mode" | "s_denorm_mode"
    )
}

fn terminator(cx: &mut Lifter, last: u32, exit: Exit, successors: &[u32]) -> Terminator {
    match exit {
        Exit::End => Terminator::Exit,
        Exit::Fall | Exit::Jump | Exit::Call => Terminator::Jump(successors[0]),
        Exit::Branch => Terminator::Branch { condition: condition(cx, last), taken: successors[0], fall: successors[1] },
    }
}

/// When a conditional branch is taken. Every lane runs the scalar code, so each computes the same answer.
fn condition(cx: &mut Lifter, index: u32) -> Value {
    let inst = &cx.program.insts[index as usize];
    let not = |cx: &mut Lifter, v| cx.logic(LogicOp::Not, &[v]);
    match inst.name() {
        "s_cbranch_scc1" => cx.get(SCC),
        "s_cbranch_scc0" => {
            let scc = cx.get(SCC);
            not(cx, scc)
        }
        "s_cbranch_vccz" => cx.is_zero(VCC as Var),
        "s_cbranch_vccnz" => {
            let zero = cx.is_zero(VCC as Var);
            not(cx, zero)
        }
        "s_cbranch_execz" => cx.is_zero(EXEC as Var),
        "s_cbranch_execnz" => {
            let zero = cx.is_zero(EXEC as Var);
            not(cx, zero)
        }
        name if name.starts_with("s_cbranch_cdbg") => cx.boolean(false),
        _ => cx.add(Op::Machine(index), Type::Bool, &[]),
    }
}
