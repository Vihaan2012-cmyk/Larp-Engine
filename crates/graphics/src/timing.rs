//! GPU time by program (`LARP_GPU_PROFILE=1`): each draw and dispatch is bracketed by timestamps; a list's
//! timestamps are resolved when it closes and read once the GPU has run it; every 10 s the programs that took
//! the most GPU time are logged, as milliseconds a frame.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

use base::sync::Lock;
use base::{gpu::gpu, log};

/// Timestamps in the ring, and how many a list takes at a time.
const QUERIES: u32 = 1 << 20;
const BLOCK: u32 = 1 << 12;

struct Timing {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    data: *const u64,
    next: AtomicU32,
    totals: Lock<(HashMap<usize, (u64, u32)>, Instant, u32)>,
}

// SAFETY: D3D12 objects are free-threaded; the readback mapping is read only after the GPU is done.
unsafe impl Send for Timing {}
// SAFETY: as above.
unsafe impl Sync for Timing {}

fn timing() -> Option<&'static Timing> {
    static T: OnceLock<Option<Timing>> = OnceLock::new();
    T.get_or_init(|| {
        if std::env::var("LARP_GPU_PROFILE").map_or(true, |v| v != "1") {
            return None;
        }
        let d = &gpu()?.device;
        // SAFETY: plain D3D12 creation; the readback buffer stays mapped.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: QUERIES, NodeMask: 0 }, &mut heap).ok()?;
            let mut readback: Option<ID3D12Resource> = None;
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut desc = memory::regions::buffer_desc(QUERIES as u64 * 8);
            desc.Flags = D3D12_RESOURCE_FLAG_NONE;
            d.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut readback).ok()?;
            let readback = readback?;
            let mut p = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut p)).ok()?;
            log::line("graphics: GPU time by program is measured (LARP_GPU_PROFILE)");
            Some(Timing { heap: heap?, readback, data: p as *const u64, next: AtomicU32::new(0), totals: Lock::new((HashMap::new(), Instant::now(), 0)) })
        }
    })
    .as_ref()
}

/// A list's timestamps: its block of the ring, and the program of each pair.
#[derive(Default)]
pub struct Marks {
    first: u32,
    used: u32,
    programs: Vec<usize>,
}

impl Marks {
    /// A fresh block (none when timing is off).
    pub fn fresh() -> Self {
        let Some(t) = timing() else { return Self::default() };
        let first = t.next.fetch_add(BLOCK, Ordering::Relaxed) % QUERIES;
        Self { first, used: 0, programs: Vec::new() }
    }

    fn stamp(&mut self, list: &ID3D12GraphicsCommandList7) -> bool {
        let Some(t) = timing() else { return false };
        if self.used >= BLOCK || self.first + self.used >= QUERIES {
            return false;
        }
        // SAFETY: a timestamp into our heap on an open list.
        unsafe { list.EndQuery(&t.heap, D3D12_QUERY_TYPE_TIMESTAMP, self.first + self.used) };
        self.used += 1;
        true
    }

    /// Before a draw or dispatch of `program`.
    pub fn begin(&mut self, list: &ID3D12GraphicsCommandList7, program: usize) {
        if self.used + 2 <= BLOCK && self.stamp(list) {
            self.programs.push(program);
        }
    }

    /// After it.
    pub fn end(&mut self, list: &ID3D12GraphicsCommandList7) {
        if self.used % 2 == 1 {
            self.stamp(list);
        }
    }

    /// At close: the timestamps go to the readback buffer.
    pub fn resolve(&self, list: &ID3D12GraphicsCommandList7) {
        let Some(t) = timing() else { return };
        let n = self.used / 2 * 2;
        if n > 0 {
            // SAFETY: our heap's block into our readback buffer, on an open list.
            unsafe { list.ResolveQueryData(&t.heap, D3D12_QUERY_TYPE_TIMESTAMP, self.first, n, &t.readback, self.first as u64 * 8) };
        }
    }

    /// Once the GPU has run the list (`frequency`: its queue's ticks a second): the pairs counted by program.
    pub fn take(&mut self, frequency: u64) -> Option<impl FnOnce() + Send + 'static> {
        timing()?;
        let (first, n, programs) = (self.first, self.used / 2, std::mem::take(&mut self.programs));
        Some(move || count(first, n, programs, frequency))
    }
}

fn count(first: u32, pairs: u32, programs: Vec<usize>, frequency: u64) {
    let Some(t) = timing() else { return };
    let mut totals = t.totals.lock();
    for k in 0..pairs as usize {
        // SAFETY: resolved timestamps in our mapped readback buffer.
        let (a, b) = unsafe { (*t.data.add(first as usize + 2 * k), *t.data.add(first as usize + 2 * k + 1)) };
        if b > a && frequency > 0 {
            let ns = (b - a) as u128 * 1_000_000_000 / frequency as u128;
            let e = totals.0.entry(programs.get(k).copied().unwrap_or(0)).or_default();
            e.0 += ns as u64;
            e.1 += 1;
        }
    }
    if totals.1.elapsed() >= Duration::from_secs(10) {
        let frames = crate::present::frames_since_mark().max(1);
        let mut top: Vec<(usize, (u64, u32))> = totals.0.drain().collect();
        top.sort_by_key(|&(_, (ns, _))| std::cmp::Reverse(ns));
        let all: u64 = top.iter().map(|(_, (ns, _))| ns).sum();
        let lines: Vec<String> = top
            .iter()
            .take(25)
            .map(|&(p, (ns, n))| {
                let name = crate::pipelines::of(p as *mut std::ffi::c_void).map_or_else(|| "?".to_string(), |x| x.name.clone());
                format!("  {:7.2} ms/frame {:6} runs  {name}", ns as f64 / 1e6 / frames as f64, n)
            })
            .collect();
        log::line(&format!("gpu time: {:.1} ms a frame in draws and dispatches over {frames} frames; heaviest programs:\n{}", all as f64 / 1e6 / frames as f64, lines.join("\n")));
        totals.1 = Instant::now();
    }
}
