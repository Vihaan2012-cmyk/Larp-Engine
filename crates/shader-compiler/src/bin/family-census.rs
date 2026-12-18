//! How many programs are the same code with different constants: `family-census <root> [recorded dir]`.
//! Programs are grouped by their instructions with literal constants masked, then with immediates and inline
//! constants masked too, per stage.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use rayon::prelude::*;
use shader_compiler::corpus::{self, Unit};
use shader_compiler::decoder::{Program, Value};

/// The program's code with some constants masked: 0 none, 1 literals, 2 literals, immediates and inline constants.
fn signature(unit: &Unit, level: u8) -> Option<u64> {
    let p = Program::decode(&unit.code, unit.wave32).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", unit.setup).hash(&mut h);
    for inst in &p.insts {
        inst.row.hash(&mut h);
        for op in p.operands(inst) {
            let v = match (op.value, level) {
                (Value::Literal(_), 1..) => Value::Literal(0),
                (Value::Immediate(_), 2..) => Value::Immediate(0),
                (Value::Int(_), 2..) => Value::Int(0),
                (Value::Float(_), 2..) => Value::Float(0),
                (v, _) => v,
            };
            format!("{v:?}").hash(&mut h);
        }
    }
    Some(h.finish())
}

fn main() {
    let root = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let mut units = corpus::exposed(&root.join(corpus::EXPOSED));
    let compute = units.len();
    let recorded = root.join("recorded");
    if let Ok(b) = std::fs::read(recorded.join("pipelines.shaders")) {
        let mut at = 0usize;
        while at + 12 <= b.len() {
            let n = u32::from_le_bytes(b[at + 8..at + 12].try_into().unwrap()) as usize;
            units.extend(corpus::units("graphics", &b[at + 12..at + 12 + n]));
            at += 12 + n;
        }
    }
    for (what, range) in [("boot compute", 0..compute), ("graphics", compute..units.len())] {
        let set = &units[range];
        let words: usize = set.iter().map(|u| u.code.len()).sum();
        println!("{what}: {} programs, {:.1} M console words", set.len(), words as f64 / 1e6);
        for level in 0..3u8 {
            let sigs: Vec<Option<u64>> = set.par_iter().map(|u| signature(u, level)).collect();
            let mut families: HashMap<u64, (usize, usize)> = HashMap::new();
            for (u, s) in set.iter().zip(&sigs) {
                if let Some(s) = s {
                    let e = families.entry(*s).or_default();
                    e.0 += 1;
                    e.1 += u.code.len();
                }
            }
            let mut sizes: Vec<(usize, usize)> = families.values().copied().collect();
            sizes.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            let unique_words: usize = families.values().map(|(n, w)| w / n).sum();
            let name = ["exact code", "literals masked", "all constants masked"][level as usize];
            println!(
                "  {name:>22}: {} families ({:.1} M words to compile); largest {:?}",
                families.len(),
                unique_words as f64 / 1e6,
                sizes.iter().take(6).map(|(n, w)| format!("{n}×{}", w / n)).collect::<Vec<_>>()
            );
        }
    }
}
