//! Which textures the game draws into (`LARP_INSPECT=1`): render target views are remembered by the game's handle,
//! each draw counts against the targets bound for it, and whenever a frame is saved (`present::shot`) the targets
//! drawn since the last one are logged beside the texture presented: console address, size, format, draws and the
//! last pipeline, so a frame that comes out black can be followed back to the pass that should have filled it.

use std::collections::HashMap;
use std::sync::OnceLock;

use base::log;
use base::sync::Lock;

use crate::resources::Resource;

/// A target: console address, width, height, format.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Target {
    address: u64,
    width: u64,
    height: u32,
    format: i32,
}

/// The textures behind them, for saving: our texture and the game's resource layout as last recorded.
#[derive(Clone)]
pub struct Held {
    pub texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    pub layout: windows::Win32::Graphics::Direct3D12::D3D12_BARRIER_LAYOUT,
}

static VIEWS: Lock<Option<HashMap<u64, (Target, Held)>>> = Lock::new(None);
/// Targets drawn into since the last report: draws, the last pipeline object, the texture.
static DRAWN: Lock<Option<HashMap<Target, (u64, usize, Held)>>> = Lock::new(None);
/// Draws by pipeline object into each target since the last report.
static BY: Lock<Option<HashMap<(Target, usize), u64>>> = Lock::new(None);

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_INSPECT").is_ok_and(|v| v == "1"))
}

/// A render target view made at the game's `handle` of `r`.
pub fn target_made(handle: u64, r: &Resource) {
    if !on() {
        return;
    }
    let t = Target { address: r.address, width: r.desc.Width, height: r.desc.Height, format: r.desc.Format.0 };
    let Some(texture) = r.texture().cloned() else { return };
    VIEWS.lock().get_or_insert_with(HashMap::new).insert(handle, (t, Held { texture, layout: r.layout() }));
}

/// A draw into the targets bound at `handles`.
pub fn drawn(handles: &[u64], pipeline: usize) {
    if !on() || handles.is_empty() {
        return;
    }
    let views = VIEWS.lock();
    let Some(views) = views.as_ref() else { return };
    let mut drawn = DRAWN.lock();
    let drawn = drawn.get_or_insert_with(HashMap::new);
    for h in handles {
        if let Some((t, held)) = views.get(h) {
            let e = drawn.entry(*t).or_insert((0, 0, held.clone()));
            e.0 += 1;
            e.1 = pipeline;
            *BY.lock().get_or_insert_with(HashMap::new).entry((*t, pipeline)).or_default() += 1;
        }
    }
}

/// Logs the targets drawn since the last report beside `presented`; returns the addresses of those saved too
/// (8-bit four-channel ones, not the presented one).
pub fn report(presented: &Resource) -> Vec<(u64, Held)> {
    if !on() {
        return Vec::new();
    }
    let drawn = DRAWN.lock().take().unwrap_or_default();
    let mut lines = vec![format!(
        "inspect: presented {:#x} {}x{} format {}; {} targets drawn since the last report:",
        presented.address, presented.desc.Width, presented.desc.Height, presented.desc.Format.0, drawn.len()
    )];
    let mut list: Vec<_> = drawn.into_iter().collect();
    list.sort_by_key(|(t, _)| t.address);
    let saved = list
        .iter()
        .filter(|(t, _)| matches!(t.format, 24 | 27..=29 | 61 | 65 | 87 | 90 | 91) && t.address != presented.address)
        .map(|(t, e)| (t.address, e.2.clone()))
        .take(8)
        .collect();
    let by = BY.lock().take().unwrap_or_default();
    for (t, (draws, pipeline, _)) in list {
        let name = crate::pipelines::of(pipeline as *mut std::ffi::c_void).map_or_else(|| format!("{pipeline:#x}"), |p| p.name.clone());
        let same = if t.address == presented.address { "  <- the presented texture" } else { "" };
        lines.push(format!("  {:#x} {}x{} format {}: {draws} draws, last {name}{same}", t.address, t.width, t.height, t.format));
        let mut each: Vec<(u64, String)> = by
            .iter()
            .filter(|((tt, _), _)| *tt == t)
            .map(|((_, p), n)| (*n, crate::pipelines::of(*p as *mut std::ffi::c_void).map_or_else(|| format!("{p:#x}"), |x| x.name.clone())))
            .collect();
        each.sort_by(|a, b| b.cmp(a));
        let mut merged: Vec<(u64, String)> = Vec::new();
        for (n, name) in each {
            match merged.iter_mut().find(|(_, m)| *m == name) {
                Some(m) => m.0 += n,
                None => merged.push((n, name)),
            }
        }
        for (n, name) in merged.iter().take(12) {
            lines.push(format!("      {n:>7} {name}"));
        }
    }
    if let Some(line) = stats::summary() {
        lines.push(line);
    }
    log::line(&lines.join("\n"));
    saved
}

/// Test runs (`LARP_PAINT=text`): whether a draw by the pipeline named `name` paints its targets red first (once
/// per list), to see whether what is drawn into them reaches the screen.
pub fn paint(name: &str) -> bool {
    static TEXT: OnceLock<String> = OnceLock::new();
    let text = TEXT.get_or_init(|| std::env::var("LARP_PAINT").unwrap_or_default());
    !text.is_empty() && name.contains(text.as_str())
}

/// Test runs (`LARP_SKIP=text`): whether draws by the pipeline named `name` are left out.
pub fn skip(name: &str) -> bool {
    static TEXT: OnceLock<String> = OnceLock::new();
    let text = TEXT.get_or_init(|| std::env::var("LARP_SKIP").unwrap_or_default());
    !text.is_empty() && name.contains(text.as_str())
}

/// Test runs (`LARP_STATS=text`): the pipeline statistics of the draws by pipelines whose name holds `text`, a
/// ring of queries read back and logged with each report (vertex and pixel shader invocations, primitives in and
/// out of clipping), to tell geometry that never reaches the screen from pixels that come out empty.
pub mod stats {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Graphics::Direct3D12::*;

    const SLOTS: u32 = 256;

    pub struct Stats {
        heap: ID3D12QueryHeap,
        readback: ID3D12Resource,
        data: *const D3D12_QUERY_DATA_PIPELINE_STATISTICS,
        next: AtomicU32,
        text: String,
        names: base::sync::Lock<Vec<String>>,
    }

    // SAFETY: D3D12 objects are free-threaded; the readback stays mapped.
    unsafe impl Send for Stats {}
    unsafe impl Sync for Stats {}

    fn stats() -> Option<&'static Stats> {
        static S: OnceLock<Option<Stats>> = OnceLock::new();
        S.get_or_init(|| {
            let text = std::env::var("LARP_STATS").ok().filter(|t| !t.is_empty())?;
            let d = &base::gpu::gpu()?.device;
            // SAFETY: plain D3D12 creation; the readback buffer stays mapped.
            unsafe {
                let mut heap: Option<ID3D12QueryHeap> = None;
                d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, Count: SLOTS, NodeMask: 0 }, &mut heap).ok()?;
                let size = SLOTS as u64 * size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>() as u64;
                let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
                let mut desc = memory::regions::buffer_desc(size);
                desc.Flags = D3D12_RESOURCE_FLAG_NONE;
                let mut readback: Option<ID3D12Resource> = None;
                d.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut readback).ok()?;
                let readback = readback?;
                let mut p = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut p)).ok()?;
                Some(Stats { heap: heap?, readback, data: p as *const _, next: AtomicU32::new(0), text, names: base::sync::Lock::new(vec![String::new(); SLOTS as usize]) })
            }
        })
        .as_ref()
    }

    /// Whether draws by `name` are counted.
    pub fn wanted(name: &str) -> bool {
        stats().is_some_and(|s| name.contains(s.text.as_str()))
    }

    /// Starts counting a draw by `name` on `list`; the slot to finish.
    pub fn begin(list: &ID3D12GraphicsCommandList7, name: &str) -> Option<u32> {
        let s = stats()?;
        if !name.contains(s.text.as_str()) {
            return None;
        }
        let k = s.next.fetch_add(1, Ordering::Relaxed) % SLOTS;
        s.names.lock()[k as usize] = name.to_string();
        // SAFETY: a query of ours on the caller's open list.
        unsafe { list.BeginQuery(&s.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, k) };
        Some(k)
    }

    pub fn end(list: &ID3D12GraphicsCommandList7, slot: Option<u32>) {
        let (Some(s), Some(k)) = (stats(), slot) else { return };
        // SAFETY: the query begun on this list, resolved into our readback buffer.
        unsafe {
            list.EndQuery(&s.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, k);
            list.ResolveQueryData(&s.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, k, 1, &s.readback, k as u64 * size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>() as u64);
        }
    }

    /// The sums over the slots filled so far, by pipeline.
    pub fn summary() -> Option<String> {
        let s = stats()?;
        let n = s.next.load(Ordering::Relaxed).min(SLOTS) as usize;
        // SAFETY: our mapped readback buffer of SLOTS records.
        let all = unsafe { std::slice::from_raw_parts(s.data, n) };
        let names = s.names.lock().clone();
        let mut by: std::collections::BTreeMap<&str, [u64; 5]> = std::collections::BTreeMap::new();
        for (k, d) in all.iter().enumerate() {
            let e = by.entry(names[k].as_str()).or_default();
            e[0] += 1;
            e[1] += d.VSInvocations;
            e[2] += d.CInvocations;
            e[3] += d.CPrimitives;
            e[4] += d.PSInvocations;
        }
        let lines: Vec<String> = by.iter().map(|(name, e)| format!("  {name}: {} draws, vs {} clipped {} out {} ps {}", e[0], e[1], e[2], e[3], e[4])).collect();
        Some(format!("inspect: pipeline statistics of the last {n} counted draws:\n{}", lines.join("\n")))
    }
}
