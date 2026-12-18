//! Input and output signatures: the ISG1/OSG1 parts, their entry metadata and their PSV0 records.

use super::container::Part;
use super::module::{Md, Module};

/// DXIL semantic kinds.
pub mod kind {
    pub const ARBITRARY: u8 = 0;
    pub const VERTEX_ID: u8 = 1;
    pub const INSTANCE_ID: u8 = 2;
    pub const POSITION: u8 = 3;
    pub const RENDER_TARGET_ARRAY_INDEX: u8 = 4;
    pub const VIEWPORT_ARRAY_INDEX: u8 = 5;
    pub const CLIP_DISTANCE: u8 = 6;
    pub const CULL_DISTANCE: u8 = 7;
    pub const PRIMITIVE_ID: u8 = 10;
    pub const SAMPLE_INDEX: u8 = 12;
    pub const IS_FRONT_FACE: u8 = 13;
    pub const COVERAGE: u8 = 14;
    pub const TARGET: u8 = 16;
    pub const DEPTH: u8 = 17;
    pub const STENCIL_REF: u8 = 20;
    pub const BARYCENTRICS: u8 = 28;
    pub const CULL_PRIMITIVE: u8 = 30;
}

pub const F32: u8 = 9;
pub const U32: u8 = 5;

/// One signature element; `row` is `None` for elements outside the register file (depth, coverage...).
#[derive(Clone, Debug)]
pub struct Element {
    pub name: String,
    pub index: u32,
    pub kind: u8,
    pub comp_type: u8,
    pub interp: u8,
    pub cols: u8,
    pub row: Option<u32>,
    pub col: u8,
    pub used: u8,
}

impl Element {
    fn system_value(&self) -> u32 {
        match self.kind {
            kind::POSITION => 1,
            kind::CLIP_DISTANCE => 2,
            kind::CULL_DISTANCE => 3,
            kind::RENDER_TARGET_ARRAY_INDEX => 4,
            kind::VIEWPORT_ARRAY_INDEX => 5,
            kind::VERTEX_ID => 6,
            kind::PRIMITIVE_ID => 7,
            kind::INSTANCE_ID => 8,
            kind::IS_FRONT_FACE => 9,
            kind::SAMPLE_INDEX => 10,
            kind::BARYCENTRICS => 23,
            kind::CULL_PRIMITIVE => 25,
            kind::TARGET => 64,
            kind::DEPTH => 65,
            kind::COVERAGE => 66,
            kind::STENCIL_REF => 69,
            _ => 0,
        }
    }

    fn register_type(&self) -> u32 {
        match self.comp_type {
            F32 => 3,
            4 => 2,
            _ => 1,
        }
    }

    fn mask(&self) -> u8 {
        (((1u32 << self.cols) - 1) << self.col) as u8
    }

}

pub fn part(elements: &[Element], output: bool) -> Part {
    let mut listed: Vec<&Element> = elements.iter().collect();
    listed.sort_by_key(|e| (e.row.unwrap_or(u32::MAX), e.col));
    let header = 8 + 32 * listed.len();
    let mut names: Vec<u8> = Vec::new();
    let mut name_at = Vec::new();
    for e in &listed {
        let text = e.name.as_bytes();
        let found = find(&names, text);
        let at = match found {
            Some(at) => at,
            None => {
                let at = names.len();
                names.extend_from_slice(text);
                names.push(0);
                at
            }
        };
        name_at.push(header + at);
    }
    let mut d = Vec::new();
    let w = |d: &mut Vec<u8>, x: u32| d.extend_from_slice(&x.to_le_bytes());
    w(&mut d, listed.len() as u32);
    w(&mut d, 8);
    for (e, &at) in listed.iter().zip(&name_at) {
        w(&mut d, 0);
        w(&mut d, at as u32);
        w(&mut d, e.index);
        w(&mut d, e.system_value());
        w(&mut d, e.register_type());
        w(&mut d, e.row.unwrap_or(u32::MAX));
        let used = e.used << e.col;
        let usage = if output { !used & 0xF } else { used };
        d.extend_from_slice(&[e.mask(), usage, 0, 0]);
        w(&mut d, 0);
    }
    d.extend_from_slice(&names);
    d.resize(d.len().next_multiple_of(4), 0);
    Part { fourcc: if output { *b"OSG1" } else { *b"ISG1" }, data: d }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let mut at = 0;
    while at < haystack.len() {
        let end = haystack[at..].iter().position(|&b| b == 0).map_or(haystack.len(), |p| at + p);
        if &haystack[at..end] == needle {
            return Some(at);
        }
        at = end + 1;
    }
    None
}

/// The entry's metadata list for one signature.
pub fn metadata(m: &mut Module, elements: &[Element]) -> Option<Md> {
    if elements.is_empty() {
        return None;
    }
    let mut list = Vec::new();
    for (id, e) in elements.iter().enumerate() {
        let i8 = m.types.i8();
        let byte = |m: &mut Module, x: u8| {
            let v = m.int(i8, x as u64);
            m.md_value(v)
        };
        let idx = m.md_i32(id as u32);
        let name = m.md_string(&e.name);
        let ct = byte(m, e.comp_type);
        let k = byte(m, e.kind);
        let index = {
            let x = m.md_i32(e.index);
            m.md_node(vec![Some(x)])
        };
        let interp = byte(m, e.interp);
        let rows = m.md_i32(1);
        let cols = byte(m, e.cols);
        let row = m.md_i32(e.row.unwrap_or(u32::MAX));
        let col = byte(m, if e.row.is_some() { e.col } else { 0xFF });
        let props = if e.used != 0 {
            let (tag, mask) = (m.md_i32(3), m.md_i32(e.used as u32));
            Some(m.md_node(vec![Some(tag), Some(mask)]))
        } else {
            None
        };
        list.push(Some(m.md_node(vec![Some(idx), Some(name), Some(ct), Some(k), Some(index), Some(interp), Some(rows), Some(cols), Some(row), Some(col), props])));
    }
    Some(m.md_node(list))
}

/// Rows the elements take (the PSV's signature vector count).
pub fn vectors(elements: &[Element]) -> u32 {
    elements.iter().filter_map(|e| e.row).map(|r| r + 1).max().unwrap_or(0)
}

/// PSV0's string and semantic index tables plus each element's 16-byte record.
pub struct PsvTables {
    pub strings: Vec<u8>,
    pub indices: Vec<u32>,
    pub records: Vec<[u8; 16]>,
}

impl PsvTables {
    pub fn new() -> Self {
        Self { strings: vec![0], indices: Vec::new(), records: Vec::new() }
    }

    pub fn string(&mut self, s: &str) -> u32 {
        let at = self.strings.len() as u32;
        self.strings.extend_from_slice(s.as_bytes());
        self.strings.push(0);
        at
    }

    fn index(&mut self, i: u32) -> u32 {
        match self.indices.iter().position(|&x| x == i) {
            Some(p) => p as u32,
            None => {
                self.indices.push(i);
                self.indices.len() as u32 - 1
            }
        }
    }

    pub fn add(&mut self, elements: &[Element]) {
        for e in elements {
            let name = if e.kind == kind::ARBITRARY { self.string(&e.name) } else { 0 };
            let index = self.index(e.index);
            let allocated = e.row.is_some() as u8;
            let cols = e.cols | (e.col & 3) << 4 | allocated << 6;
            let mut r = [0u8; 16];
            r[0..4].copy_from_slice(&name.to_le_bytes());
            r[4..8].copy_from_slice(&index.to_le_bytes());
            r[8] = 1;
            r[9] = e.row.unwrap_or(0) as u8;
            r[10] = cols;
            r[11] = e.kind;
            r[12] = e.register_type() as u8;
            r[13] = e.interp;
            self.records.push(r);
        }
    }
}

impl Default for PsvTables {
    fn default() -> Self {
        Self::new()
    }
}
