//! A pipeline program's machine code, loops and lifted form, by its container key as the runtime names it
//! (`vs d2a238740e50f037` → `d2a238740e50f037`): `program-dump <key hex> [recorded dir]`.

use std::path::PathBuf;

use shader_compiler::cfg::Analysis;
use shader_compiler::corpus;
use shader_compiler::decoder::Program;
use shader_compiler::lift::lift;

fn main() {
    let key = u64::from_str_radix(&std::env::args().nth(1).expect("a container key"), 16).expect("hex");
    let recorded = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| "recorded".into()));
    let containers = pipelines::list::shaders(&recorded.join("pipelines.shaders")).expect("pipeline shaders");
    let by_content: std::collections::HashMap<u64, &Vec<u8>> = containers.values().map(|v| (pipelines::list::fnv(v), v)).collect();
    let Some(c) = containers.get(&key).or_else(|| by_content.get(&key).copied()) else {
        println!("no container {key:016x} ({} of {} keys are their content's fnv)", keys_match(&recorded), containers.len());
        return;
    };
    for unit in corpus::units("pipeline", c) {
        let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
        let a = Analysis::of(&program);
        println!("== {} wave32 {} pixel {} setup {:?}", unit.name, unit.wave32, unit.pixel, unit.setup);
        println!("-- {} blocks, {} loops, irreducible {:?}", a.cfg.len(), a.loops.loops.len(), a.loops.irreducible);
        for l in &a.loops.loops {
            println!("   loop at block {} depth {}", l.header, l.depth);
        }
        for (k, line) in program.listing().enumerate() {
            println!("{k:5}  {line}");
        }
        println!("-- lifted\n{}", lift(&program, &a, unit.vector_inputs, unit.pixel));
    }
}

fn keys_match(recorded: &std::path::Path) -> usize {
    let c = pipelines::list::shaders(&recorded.join("pipelines.shaders")).unwrap();
    c.iter().filter(|(k, v)| **k == pipelines::list::fnv(v)).count()
}
