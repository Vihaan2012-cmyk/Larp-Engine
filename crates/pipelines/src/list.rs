//! The recorded pipeline list (`pipelines.list`) and the program containers it names (`pipelines.shaders`).
//!
//! A list record, behind its length: the tag, the vertex, pixel and mesh containers' keys (0 none), then the
//! graphics state the game described as D3D12 structures, then its input layout's elements written out.
//! The shaders file holds each container once: key, length, bytes.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

const TAG: u32 = 0x4C50_4C31;

#[derive(Clone)]
pub struct Element {
    pub name: String,
    pub index: u32,
    pub format: DXGI_FORMAT,
    pub slot: u32,
    pub offset: u32,
    pub per_instance: bool,
    pub step: u32,
}

#[derive(Clone)]
pub struct State {
    pub blend: D3D12_BLEND_DESC,
    pub sample_mask: u32,
    pub raster: D3D12_RASTERIZER_DESC,
    pub depth: D3D12_DEPTH_STENCIL_DESC1,
    pub strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    pub topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    pub rtv: [DXGI_FORMAT; 8],
    pub targets: u32,
    pub dsv: DXGI_FORMAT,
    pub samples: DXGI_SAMPLE_DESC,
    pub inputs: Vec<Element>,
}

#[derive(Clone)]
pub struct Record {
    pub vs: u64,
    pub ps: u64,
    pub ms: u64,
    pub state: State,
}

impl Record {
    /// The pipeline's identity: its containers and its state as D3D12 reads it (the raw bytes carry struct
    /// padding, so they are not used).
    pub fn key(&self) -> u64 {
        let s = &self.state;
        let mut text = format!(
            "{}|{}|{}|{:?}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}",
            self.vs, self.ps, self.ms, s.blend, s.sample_mask, s.raster, s.depth, s.strip_cut, s.topology, &s.rtv[..s.targets.min(8) as usize], s.targets, s.dsv, s.samples
        );
        for e in &s.inputs {
            text += &format!("|{}{}:{:?}:{}:{}:{}:{}", e.name, e.index, e.format, e.slot, e.offset, e.per_instance, e.step);
        }
        fnv(text.as_bytes())
    }
}

pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

/// A file's bytes, read in 64 MiB pieces (one huge read has bugchecked this PC).
pub fn read_in_pieces(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len() as usize;
    let mut out = Vec::with_capacity(size);
    let mut piece = vec![0u8; 64 << 20];
    loop {
        let n = f.read(&mut piece)?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&piece[..n]);
    }
}

fn get<T: Copy>(b: &[u8], at: &mut usize) -> Option<T> {
    let n = size_of::<T>();
    let s = b.get(*at..*at + n)?;
    *at += n;
    // SAFETY: `n` bytes of a plain-data D3D12 structure or integer, as the recorder wrote them.
    Some(unsafe { (s.as_ptr() as *const T).read_unaligned() })
}

fn record(r: &[u8]) -> Option<Record> {
    let mut at = 0;
    if get::<u32>(r, &mut at)? != TAG {
        return None;
    }
    let (vs, ps, ms) = (get(r, &mut at)?, get(r, &mut at)?, get(r, &mut at)?);
    let mut state = State {
        blend: get(r, &mut at)?,
        sample_mask: get(r, &mut at)?,
        raster: get(r, &mut at)?,
        depth: get(r, &mut at)?,
        strip_cut: get(r, &mut at)?,
        topology: get(r, &mut at)?,
        rtv: get(r, &mut at)?,
        targets: get(r, &mut at)?,
        dsv: get(r, &mut at)?,
        samples: get(r, &mut at)?,
        inputs: Vec::new(),
    };
    let n: u32 = get(r, &mut at)?;
    for _ in 0..n.min(64) {
        let len: u32 = get(r, &mut at)?;
        let name = String::from_utf8_lossy(r.get(at..at + len as usize)?).into_owned();
        at += len as usize;
        state.inputs.push(Element {
            name,
            index: get(r, &mut at)?,
            format: get(r, &mut at)?,
            slot: get(r, &mut at)?,
            offset: get(r, &mut at)?,
            per_instance: get::<u8>(r, &mut at)? != 0,
            step: get(r, &mut at)?,
        });
    }
    Some(Record { vs, ps, ms, state })
}

/// Every whole record of the list, one per pipeline.
pub fn records(path: &Path) -> std::io::Result<Vec<Record>> {
    let b = read_in_pieces(path)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut at = 0usize;
    while at + 4 <= b.len() {
        let n = u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        let Some(bytes) = b.get(at + 4..at + 4 + n) else { break };
        at += 4 + n;
        if let Some(r) = record(bytes)
            && seen.insert(r.key())
        {
            out.push(r);
        }
    }
    Ok(out)
}

/// The containers by key.
pub fn shaders(path: &Path) -> std::io::Result<HashMap<u64, Vec<u8>>> {
    let b = read_in_pieces(path)?;
    let mut out = HashMap::new();
    let mut at = 0usize;
    while at + 12 <= b.len() {
        let key = u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let n = u32::from_le_bytes(b[at + 8..at + 12].try_into().unwrap()) as usize;
        let Some(bytes) = b.get(at + 12..at + 12 + n) else { break };
        out.insert(key, bytes.to_vec());
        at += 12 + n;
    }
    Ok(out)
}
