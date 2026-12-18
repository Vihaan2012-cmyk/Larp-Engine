use std::fs;
use std::path::Path;

use rayon::prelude::*;

use crate::archive::{Archive, Fssm, HardwareProgram, Stage, dxbc, fssm};
use crate::decoder::words;

pub const GAME: &str = "GTA6.Xbox.v1.0.2.1";
pub const EXPOSED: &str = "recorded/exposed-compute";

/// One hardware program of the game, ready to decode.
pub struct Unit {
    pub name: String,
    pub group: String,
    pub code: Vec<u32>,
    pub wave32: bool,
    /// How many vector registers the hardware initialises before the program runs.
    pub vector_inputs: u8,
    /// A pixel shader, which runs helper lanes beside its pixels.
    pub pixel: bool,
    pub setup: Setup,
    /// The container's OSG1 part (the program's declared outputs), if it has one.
    pub outputs: Vec<u8>,
    /// The container's ISG1 part.
    pub inputs: Vec<u8>,
}

/// One element of an ISG1/OSG1 part: (semantic name, index, system value, register, mask).
#[derive(Clone, Debug)]
pub struct Declared {
    pub name: String,
    pub index: u32,
    pub system: u32,
    pub register: u32,
    pub mask: u8,
}

pub fn declared(part: &[u8]) -> Vec<Declared> {
    let w = |k: usize| part.get(4 * k..4 * k + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    (0..w(0).min(64) as usize)
        .map(|e| {
            let at = w(1) as usize / 4 + 8 * e;
            let name_at = w(at + 1) as usize;
            let name = part.get(name_at..).unwrap_or_default().iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
            Declared { name, index: w(at + 2), system: w(at + 3), register: w(at + 5), mask: (w(at + 6) & 0xF) as u8 }
        })
        .collect()
}

/// What the hardware sets up before a program runs, where the compiler needs it.
#[derive(Clone, Copy, Debug)]
pub enum Setup {
    Compute(Compute),
    Pixel(Pixel),
    Mesh(Mesh),
    Geometry(Geometry),
    /// The vertex half of a geometry pipeline (ES): its outputs go to the geometry program.
    Export { user_sgprs: u32 },
    Graphics { slot: usize, user_sgprs: u32 },
}

#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub user_sgprs: u32,
    /// DXIL input primitive (1 point, 2 line, 3 triangle, 6 line adjacency, 7 triangle adjacency).
    pub input: u32,
    /// DXIL output topology (1 points, 3 line strip, 5 triangle strip).
    pub output: u32,
    pub max_vertices: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Mesh {
    pub user_sgprs: u32,
    pub threads: [u32; 3],
    pub max_vertices: u32,
    pub max_primitives: u32,
    /// 1 lines, 2 triangles.
    pub topology: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Pixel {
    pub user_sgprs: u32,
    /// `SPI_PS_INPUT_ADDR`: which inputs have vector registers, in their fixed order.
    pub input_addr: u32,
    /// (interpolator attribute, the vertex stage's parameter slot) per input.
    pub inputs: [(u8, u8); 32],
    pub input_count: u8,
}

impl Setup {
    /// The user SGPRs the program is given.
    pub fn user_sgprs(&self) -> u32 {
        match self {
            Setup::Compute(c) => c.user_sgprs(),
            Setup::Pixel(p) => p.user_sgprs,
            Setup::Mesh(m) => m.user_sgprs,
            Setup::Geometry(g) => g.user_sgprs,
            Setup::Export { user_sgprs } | Setup::Graphics { user_sgprs, .. } => *user_sgprs,
        }
    }
}

impl Pixel {
    /// The vertex stage's parameter slot an interpolator attribute reads.
    pub fn slot(&self, attribute: u8) -> u8 {
        self.inputs[..self.input_count as usize].iter().find(|(a, _)| *a == attribute).map_or(attribute, |(_, s)| *s)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Compute {
    pub threads: [u32; 3],
    /// `COMPUTE_PGM_RSRC2`.
    pub rsrc2: u32,
}

impl Compute {
    pub fn user_sgprs(&self) -> u32 {
        (self.rsrc2 >> 1) & 0x1F
    }

    pub fn group_id(&self) -> [bool; 3] {
        [0, 1, 2].map(|k| self.rsrc2 >> (7 + k) & 1 != 0)
    }

    pub fn group_size(&self) -> bool {
        self.rsrc2 >> 10 & 1 != 0
    }

    pub fn thread_id_components(&self) -> u32 {
        ((self.rsrc2 >> 11) & 3) + 1
    }

    pub fn scratch(&self) -> bool {
        self.rsrc2 & 1 != 0
    }

    pub fn lds_bytes(&self) -> u32 {
        ((self.rsrc2 >> 15) & 0x1FF) * 512
    }
}

/// Every program the game has: the archive's, then the compute programs it builds at boot.
pub fn load(root: &Path) -> Vec<Unit> {
    let mut units = archive(&root.join(GAME).join("shaders.rpf"));
    units.extend(exposed(&root.join(EXPOSED)));
    units
}

pub fn archive(path: &Path) -> Vec<Unit> {
    let archive = Archive::open(path).expect("open shaders.rpf");
    let records: Vec<_> = archive.records().collect();
    records
        .par_iter()
        .flat_map_iter(|record| {
            let container = record.container().unwrap_or_default();
            units(record.name, &container)
        })
        .collect()
}

/// The hardware programs of one container (as the game hands it over, or as the archive keeps it).
pub fn units(name: &str, container: &[u8]) -> Vec<Unit> {
    let parts = dxbc::parts(container).unwrap_or_default();
    let dxil = dxbc::part(&parts, b"DXIL").unwrap_or_default();
    let psv = dxbc::part(&parts, b"PSV0").unwrap_or_default();
    let osg = dxbc::part(&parts, b"OSG1").unwrap_or_default();
    let isg = dxbc::part(&parts, b"ISG1").unwrap_or_default();
    let stage = dxbc::stage(dxil).unwrap_or(Stage::Other(u32::MAX));
    let fssm = dxbc::xdat(dxil)
        .unwrap_or_default()
        .into_iter()
        .find(|(tag, _)| *tag == fssm::XBCH_TAG)
        .and_then(|(_, block)| Fssm::unpack(block));
    let programs = fssm.as_ref().and_then(|f| f.programs()).unwrap_or_default();
    programs
        .iter()
        .map(|p| Unit {
            name: name.to_string(),
            group: format!("{stage:?}/slot{}/{}", p.slot, if p.wave32() { "w32" } else { "w64" }),
            code: words(p.code),
            wave32: p.wave32(),
            vector_inputs: vector_inputs(p),
            pixel: p.slot == 5,
            setup: setup(p, psv),
            outputs: osg.to_vec(),
            inputs: isg.to_vec(),
        })
        .collect()
}

pub fn exposed(dir: &Path) -> Vec<Unit> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "code"))
        .filter_map(|p| deserialized(&p.file_stem()?.to_string_lossy(), &fs::read(&p).ok()?, &fs::read(p.with_extension("packet")).ok()?))
        .collect()
}

/// A compute program the game deserialized itself (`DeserializeComputePipelineStateX`): its code and its
/// packet (threads in words 3 and 4, wave32 in bit 20 of word 4, `COMPUTE_PGM_RSRC2` in word 6).
pub fn deserialized(name: &str, code: &[u8], packet: &[u8]) -> Option<Unit> {
    let packet = words(packet);
    let (&w3, &w4, &rsrc2) = (packet.get(3)?, packet.get(4)?, packet.get(6)?);
    Some(Unit {
        name: name.to_string(),
        group: format!("Exposed/{}", if w4 >> 20 & 1 != 0 { "w32" } else { "w64" }),
        code: words(code),
        wave32: w4 >> 20 & 1 != 0,
        vector_inputs: COMPUTE_INPUTS,
        pixel: false,
        setup: Setup::Compute(Compute { threads: [w3 & 0xFFFF, w3 >> 16, w4 & 0xFFFF], rsrc2 }),
        outputs: Vec::new(),
        inputs: Vec::new(),
    })
}

fn setup(program: &HardwareProgram, psv: &[u8]) -> Setup {
    const COMPUTE_SLOT: usize = 11;
    const PIXEL_SLOT: usize = 5;
    const MESH_SLOT: usize = 8;
    const ES_SLOT: usize = 2;
    const GS_SLOT: usize = 3;
    let user_sgprs = program.user_sgprs();
    match program.slot {
        COMPUTE_SLOT => Setup::Compute(Compute { threads: [31, 32, 33].map(|w| program.word(w)), rsrc2: program.word(30) }),
        PIXEL_SLOT => {
            let count = (program.word(94) as usize).min(32);
            let mut inputs = [(0u8, 0u8); 32];
            for (k, slot) in inputs.iter_mut().enumerate().take(count) {
                let (lo, hi) = (program.word(30 + 2 * k), program.word(31 + 2 * k));
                *slot = ((lo >> 24) as u8, (hi >> 16) as u8);
            }
            Setup::Pixel(Pixel { user_sgprs, input_addr: program.word(98), inputs, input_count: count as u8 })
        }
        ES_SLOT => Setup::Export { user_sgprs },
        GS_SLOT => {
            let w = |k: usize| crate::archive::dxbc::u32_at(psv, 4 * k).unwrap_or(0);
            Setup::Geometry(Geometry { user_sgprs, input: w(1), output: w(2), max_vertices: w(7) >> 16 })
        }
        MESH_SLOT => {
            let w = |k: usize| crate::archive::dxbc::u32_at(psv, 4 * k).unwrap_or(0);
            Setup::Mesh(Mesh {
                user_sgprs,
                threads: [w(10).max(1), w(11).max(1), w(12).max(1)],
                max_vertices: w(4) & 0xFFFF,
                max_primitives: w(4) >> 16,
                topology: (w(7) >> 24) as u8,
            })
        }
        slot => Setup::Graphics { slot, user_sgprs },
    }
}

const COMPUTE_INPUTS: u8 = 3;

/// Vector registers set before the program runs, by hardware stage slot; generous where unsure,
/// since a register counted here only keeps its unknown value instead of becoming undefined.
fn vector_inputs(program: &HardwareProgram) -> u8 {
    const PIXEL_INPUT_ADDR: usize = 98;
    const PIXEL_INPUT_SIZES: [u8; 16] = [2, 2, 2, 3, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1];
    match program.slot {
        5 => {
            let addr = program.word(PIXEL_INPUT_ADDR);
            (0..16).filter(|b| addr >> b & 1 == 1).map(|b| PIXEL_INPUT_SIZES[b]).sum()
        }
        4 => 4,
        2 | 3 => 9,
        8 => 8,
        _ => COMPUTE_INPUTS,
    }
}
