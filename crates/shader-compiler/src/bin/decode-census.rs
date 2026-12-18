use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rayon::prelude::*;
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::spec::{Family, flags, layout};
use shader_compiler::decoder::{DecodeError, Program, Value};

#[derive(Default)]
struct Findings {
    programs: usize,
    insts: usize,
    groups: BTreeMap<String, usize>,
    problems: BTreeMap<String, (usize, String)>,
    legacy: BTreeMap<&'static str, usize>,
}

impl Findings {
    fn problem(&mut self, kind: String, example: &str) {
        let entry = self.problems.entry(kind).or_insert((0, example.to_string()));
        entry.0 += 1;
    }

    fn merge(mut self, other: Findings) -> Findings {
        self.programs += other.programs;
        self.insts += other.insts;
        other.groups.into_iter().for_each(|(k, v)| *self.groups.entry(k).or_default() += v);
        other.legacy.into_iter().for_each(|(k, v)| *self.legacy.entry(k).or_default() += v);
        for (k, (n, example)) in other.problems {
            self.problems.entry(k).or_insert((0, example)).0 += n;
        }
        self
    }
}

fn main() {
    let root = env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    if let Some(name) = env::args().nth(2) {
        return show(&root, &name);
    }

    let started = Instant::now();
    let units = corpus::load(&root);
    let loaded = started.elapsed();

    let started = Instant::now();
    let findings = units.par_iter().map(check).reduce(Findings::default, Findings::merge);
    let decoded = started.elapsed();

    println!("{} programs loaded in {loaded:.2?}", units.len());
    println!("decoded {} programs, {} instructions in {decoded:.2?}", findings.programs, findings.insts);
    println!("\nprograms by stage/slot/wave:");
    findings.groups.iter().for_each(|(k, n)| println!("  {n:>7}  {k}"));
    println!("\nRDNA1-only instructions used:");
    findings.legacy.iter().for_each(|(k, n)| println!("  {n:>9}  {k}"));
    println!("\nproblems: {}", if findings.problems.is_empty() { "none" } else { "" });
    findings.problems.iter().for_each(|(k, (n, example))| println!("  {n:>7}  {k}   e.g. {example}"));
}

fn check(unit: &Unit) -> Findings {
    let mut found = Findings { programs: 1, ..Default::default() };
    *found.groups.entry(unit.group.clone()).or_default() += 1;

    let program = match Program::decode(&unit.code, unit.wave32) {
        Ok(p) => p,
        Err(e) => {
            found.problem(describe(&e), &unit.name);
            return found;
        }
    };
    found.insts = program.insts.len();

    if !program.insts.iter().any(|i| i.instruction().has(flags::END)) {
        found.problem("reaches no s_endpgm".into(), &unit.name);
    }

    let pcs: Vec<u32> = program.insts.iter().map(|i| i.pc).collect();
    for inst in &program.insts {
        if inst.instruction().has(flags::LEGACY) {
            *found.legacy.entry(inst.name()).or_default() += 1;
        }
        for op in program.operands(inst) {
            if let Value::Label(target) = op.value
                && pcs.binary_search(&target).is_err()
            {
                found.problem(format!("{} jumps between instructions", inst.name()), &unit.name);
            }
        }
        if inst.family == Family::Mimg {
            let nsa = inst.field(layout::enc_mimg::NSA) as usize;
            let addresses: usize = program
                .operands(inst)
                .iter()
                .filter(|o| o.field.is_some_and(|f| f == layout::enc_mimg::VADDR || f.offset() >= 64))
                .map(|o| o.dwords as usize)
                .sum();
            if nsa > 0 && addresses.saturating_sub(1).div_ceil(4) != nsa {
                found.problem(format!("{} NSA {nsa} holds {addresses} addresses", inst.name()), &unit.name);
            }
        }
    }
    found
}

fn describe(e: &DecodeError) -> String {
    match e {
        DecodeError::UnknownEncoding { word, .. } => format!("unknown encoding {word:#010x}"),
        DecodeError::UnknownOpcode { family, opcode, .. } => format!("unknown opcode {family:?} {opcode}"),
        DecodeError::Truncated { .. } => "truncated instruction".into(),
        DecodeError::IntoInstruction { .. } => "branch into the middle of an instruction".into(),
    }
}

fn show(root: &Path, name: &str) {
    let units = corpus::load(root);
    if let Some(group) = name.strip_prefix("group:") {
        let mut names: Vec<&str> = units.iter().filter(|u| u.group == group).map(|u| u.name.as_str()).collect();
        names.dedup();
        return names.iter().for_each(|n| println!("{n}"));
    }
    for unit in units.iter().filter(|u| u.name == name) {
        println!("== {} {} ({} dwords)", unit.name, unit.group, unit.code.len());
        let o = &unit.outputs;
        let w = |k: usize| o.get(4 * k..4 * k + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        for e in 0..w(0) as usize {
            let at = w(1) as usize / 4 + 8 * e;
            let name_at = w(at + 1) as usize;
            let name: String = o.get(name_at..).unwrap_or_default().iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
            println!("   out {name}{} sys {} reg {} mask {:#x} used {:#x}", w(at + 2), w(at + 3), w(at + 5) as i32, w(at + 6) & 0xFF, w(at + 6) >> 8 & 0xFF);
        }
        let mut operands = Vec::new();
        let mut index = 0;
        while index < unit.code.len() {
            match shader_compiler::decoder::decode(&unit.code, index, unit.wave32, &mut operands) {
                Ok(inst) => {
                    let program = Program { wave32: unit.wave32, insts: vec![inst], operands: operands.clone() };
                    let raw: Vec<String> = inst.words[..inst.dwords as usize].iter().map(|w| format!("{w:08x}")).collect();
                    println!("{:6x}: {:<40} {}", inst.pc, raw.join(" "), program.listing().next().unwrap());
                    index += inst.dwords as usize;
                }
                Err(e) => {
                    println!("{:6x}: {:08x}  {}", index * 4, unit.code[index], describe(&e));
                    break;
                }
            }
        }
    }
}
