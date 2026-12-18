use super::container::{Part, Stage};
use super::signature::{self, Element, PsvTables};

pub struct Psv {
    pub stage: Stage,
    pub threads: [u32; 3],
    pub wave_lanes: (u32, u32),
    pub entry: String,
    pub resources: Vec<Binding>,
    /// The stage's own 16 bytes of runtime information (depth output, output position...).
    pub info: [u8; 16],
    /// The 16 bits after the stage byte (mesh: max vertices; pixel: none).
    pub extra: u16,
    pub inputs: Vec<Element>,
    pub outputs: Vec<Element>,
    pub primitives: Vec<Element>,
    /// For each input component, the output components it can change.
    pub dependencies: Vec<Vec<bool>>,
}

/// A resource the root signature binds: (PSV type, space, lower, upper, kind, flags).
#[derive(Clone, Copy)]
pub struct Binding {
    pub ty: u32,
    pub space: u32,
    pub lower: u32,
    pub upper: u32,
    pub kind: u32,
}

impl Binding {
    pub const CBV: u32 = 2;
}

impl Psv {
    pub fn new(stage: Stage, entry: &str) -> Self {
        Self {
            stage,
            threads: [0; 3],
            wave_lanes: (0, u32::MAX),
            entry: entry.to_string(),
            resources: Vec::new(),
            info: [0; 16],
            extra: 0,
            inputs: Vec::new(),
            outputs: Vec::new(),
            primitives: Vec::new(),
            dependencies: Vec::new(),
        }
    }

    pub fn compute(threads: [u32; 3], entry: &str) -> Self {
        Self { threads, ..Self::new(Stage::Compute, entry) }
    }

    pub fn part(&self) -> Part {
        let mut tables = PsvTables::new();
        for list in [&self.inputs, &self.outputs, &self.primitives] {
            tables.add(list);
        }
        let entry = tables.string(&self.entry);
        let mut strings = tables.strings.clone();
        strings.resize(strings.len().next_multiple_of(4), 0);

        let (in_vectors, out_vectors) = (signature::vectors(&self.inputs), signature::vectors(&self.outputs));
        let mut d = Vec::with_capacity(256);
        let u32s = |d: &mut Vec<u8>, v: &[u32]| v.iter().for_each(|x| d.extend_from_slice(&x.to_le_bytes()));
        u32s(&mut d, &[52]);
        d.extend_from_slice(&self.info);
        u32s(&mut d, &[self.wave_lanes.0, self.wave_lanes.1]);
        d.push(self.stage.psv());
        d.push(0);
        d.extend_from_slice(&self.extra.to_le_bytes());
        d.extend_from_slice(&[self.inputs.len() as u8, self.outputs.len() as u8, self.primitives.len() as u8, in_vectors as u8]);
        d.extend_from_slice(&[out_vectors as u8, 0, 0, 0]);
        u32s(&mut d, &self.threads);
        u32s(&mut d, &[entry, self.resources.len() as u32]);
        if !self.resources.is_empty() {
            u32s(&mut d, &[24]);
            for r in &self.resources {
                u32s(&mut d, &[r.ty, r.space, r.lower, r.upper, r.kind, 0]);
            }
        }
        u32s(&mut d, &[strings.len() as u32]);
        d.extend_from_slice(&strings);
        u32s(&mut d, &[tables.indices.len() as u32]);
        u32s(&mut d, &tables.indices);
        if !tables.records.is_empty() {
            u32s(&mut d, &[16]);
            for r in &tables.records {
                d.extend_from_slice(r);
            }
        }
        if in_vectors > 0 && out_vectors > 0 {
            let words = (out_vectors * 4).div_ceil(32) as usize;
            for i in 0..(in_vectors * 4) as usize {
                let mut row = vec![0u32; words];
                if let Some(deps) = self.dependencies.get(i) {
                    for (o, &on) in deps.iter().enumerate() {
                        if on {
                            row[o / 32] |= 1 << (o % 32);
                        }
                    }
                }
                u32s(&mut d, &row);
            }
        }
        Part { fourcc: *b"PSV0", data: d }
    }
}
