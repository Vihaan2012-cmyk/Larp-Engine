//! A console program as our DXIL, compiled once per compiler version and kept in the pack. Programs are known
//! by what the compiler reads of them, so containers holding the same program share one compile.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use shader_compiler::compile::{self, Link};
use shader_compiler::corpus::{Setup, Unit};
use shader_compiler::decoder::Program;

use crate::list::fnv;
use crate::pack::{self, Pack};

/// Changes whenever the compiler's sources do (see `build.rs`): programs and pipelines made by another
/// compiler are made again.
pub const COMPILER: &str = env!("COMPILER_STAMP");

pub type Compiled = Result<Arc<Vec<u8>>, String>;

/// A console program and its identity: everything of it the compiler reads (not its name or container). The
/// words between and after its instructions count only when it reads its own code (`s_getpc`), and the declared
/// inputs and outputs only for geometry pipelines.
pub struct Shader {
    pub unit: Unit,
    pub id: u64,
    reads: OnceLock<BTreeMap<u8, u8>>,
}

impl Shader {
    pub fn new(mut unit: Unit) -> Self {
        link_by_signature(&mut unit);
        let u = &unit;
        let mut bytes = instructions(u).unwrap_or_else(|| u.code.iter().flat_map(|w| w.to_le_bytes()).collect());
        bytes.extend(format!("|{}|{}|{}|{:?}|", u.wave32, u.vector_inputs, u.pixel, u.setup).bytes());
        // Only geometry pipelines map their records by the container's declared inputs and outputs.
        if matches!(u.setup, Setup::Export { .. } | Setup::Geometry(_)) {
            bytes.extend((u.inputs.len() as u32).to_le_bytes());
            bytes.extend(&u.inputs);
            bytes.extend(&u.outputs);
        }
        let id = fnv(&bytes);
        Self { unit, id, reads: OnceLock::new() }
    }

    /// What the pixel program reads of each attribute slot (worked out once).
    pub fn reads(&self) -> &BTreeMap<u8, u8> {
        self.reads.get_or_init(|| compile::pixel_reads(&self.unit))
    }
}

/// A pixel program's attribute slots as the vertex stage's parameter numbers. The console packet names each
/// attribute by its register in the program's declared inputs (ISG1), where system values such as the
/// position take registers too; the vertex stage exports its parameters in the order of its declared
/// non-system outputs. So an attribute's parameter is its register's rank among the non-system inputs (the
/// two stages declare the same structure). Programs this changes get a new identity, so only they are made
/// again.
fn link_by_signature(unit: &mut Unit) {
    let Setup::Pixel(p) = &mut unit.setup else { return };
    let declared = shader_compiler::corpus::declared(&unit.inputs);
    if declared.is_empty() {
        return;
    }
    for (_, slot) in p.inputs.iter_mut().take(p.input_count as usize) {
        let register = *slot as u32;
        if declared.iter().any(|d| d.register == register && d.system == 0) {
            *slot = declared.iter().filter(|d| d.system == 0 && d.register < register).map(|d| d.register).collect::<std::collections::BTreeSet<_>>().len() as u8;
        }
    }
}

/// The program's instructions with their places, unless it reads its own code. A nop's other bits (the game
/// tags each program with one) do nothing.
fn instructions(u: &Unit) -> Option<Vec<u8>> {
    let p = Program::decode(&u.code, u.wave32).ok()?;
    if p.insts.iter().any(|i| i.name() == "s_getpc_b64") {
        return None;
    }
    let mut bytes = Vec::with_capacity(4 * u.code.len() + 4 * p.insts.len());
    for i in &p.insts {
        bytes.extend(i.pc.to_le_bytes());
        match i.name() {
            "v_nop" | "s_nop" => bytes.extend(i.name().bytes()),
            _ => bytes.extend(i.words[..i.dwords as usize].iter().flat_map(|w| w.to_le_bytes())),
        }
    }
    Some(bytes)
}

/// A program's key: the shader, how it is linked, and the compiler.
pub fn key(shader: u64, link: &Link) -> u64 {
    fnv(format!("{shader:x}|{link:?}|{COMPILER}").as_bytes())
}

/// Programs by key, each made once: from the pack, else compiled (and added to it).
pub struct Programs<'a> {
    pack: &'a Pack,
    made: Mutex<HashMap<u64, Arc<OnceLock<Compiled>>>>,
}

impl<'a> Programs<'a> {
    pub fn pack(&self) -> &'a Pack {
        self.pack
    }

    pub fn new(pack: &'a Pack) -> Self {
        Self { pack, made: Mutex::new(HashMap::new()) }
    }

    fn cell(&self, k: u64) -> Arc<OnceLock<Compiled>> {
        self.made.lock().unwrap().entry(k).or_default().clone()
    }

    fn keep(&self, k: u64, made: &Compiled) {
        let _ = match made {
            Ok(dxil) => self.pack.put(pack::DXIL, k, dxil),
            Err(why) => self.pack.put(pack::FAIL, k, why.as_bytes()),
        };
    }

    /// A program compiled elsewhere (kept in the pack too).
    pub fn insert(&self, shader: u64, link: &Link, made: Compiled) {
        let k = key(shader, link);
        self.keep(k, &made);
        let _ = self.cell(k).set(made);
    }

    /// Whether the pack already has the program (or why it could not be made).
    pub fn packed(&self, shader: u64, link: &Link) -> bool {
        let k = key(shader, link);
        self.pack.has(pack::DXIL, k) || self.pack.has(pack::FAIL, k)
    }

    pub fn get(&self, shader: &Shader, link: Link) -> Compiled {
        let k = key(shader.id, &link);
        self.cell(k)
            .get_or_init(|| {
                if let Some(dxil) = self.pack.get(pack::DXIL, k) {
                    return Ok(Arc::new(dxil));
                }
                if let Some(why) = self.pack.get(pack::FAIL, k) {
                    return Err(String::from_utf8_lossy(&why).into_owned());
                }
                let made = compile::compile(&shader.unit, link).map(Arc::new).map_err(|e| e.to_string());
                self.keep(k, &made);
                made
            })
            .clone()
    }
}
