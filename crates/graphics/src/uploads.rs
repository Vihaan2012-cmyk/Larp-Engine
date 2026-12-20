//! Texture data the game writes into console memory (DirectStorage, movies, its own copies) brought into the PC
//! textures placed there, on the GPU and once per burst of writes: a write marks the textures over it pending,
//! and the next `ExecuteCommandLists` on a graphics queue first runs a list of ours that brings each
//! pending texture in:
//! - a linear layout (the one `XGSuggestSwizzleMode` gives) is copied straight from the memory window (its rows
//!   and levels are aligned as D3D12 copies want them);
//! - anything else is read on the CPU into an upload buffer and copied. Thin tiled layouts can instead be
//!   detiled by a compute program of ours (`shaders/detile.hlsl`) into a scratch buffer with `LARP_GPU_DETILE=1`:
//!   that program now and then hangs the GPU (2026-12-20: about one start in two, DRED stopped in its first
//!   dispatch; none in six starts detiling on the CPU).
//!
//! The texture goes from its layout to a copy destination and back (`Resource::layout`, as the game's barriers
//! left it).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use base::sync::Lock;
use base::{gpu::gpu, log};
use textures::xg::{Layout, ResourceDesc, Source};

use crate::object;
use crate::resources::{self, Resource};

const PAGE: u64 = 64 << 10;
const SCRATCH: u64 = 128 << 20;
const PARAM_DWORDS: u32 = 56;

/// Pending textures (objects with a reference held).
static PENDING: Lock<Vec<usize>> = Lock::new(Vec::new());

/// The console layout description of a resource.
pub fn xg_desc(d: &D3D12_RESOURCE_DESC1) -> ResourceDesc {
    ResourceDesc {
        dimension: d.Dimension.0 as u32,
        alignment: d.Alignment,
        width: d.Width,
        height: d.Height,
        depth_or_array_size: d.DepthOrArraySize,
        mip_levels: d.MipLevels,
        format: d.Format.0 as u32,
        sample_count: d.SampleDesc.Count,
        sample_quality: d.SampleDesc.Quality,
        layout: if d.Layout.0 >= 0x100 { d.Layout.0 as u32 } else { 0x100 },
        misc_flags: 0,
    }
}

/// The textures over `[address, address + size)` and wherever its pages are mapped too (each held once).
fn held_over(address: u64, size: u64) -> Vec<usize> {
    let mut held = resources::textures_held(address, size);
    for (a, n) in memory::pages::aliases(address, size) {
        held.extend(resources::textures_held(a, n));
    }
    for &o in &held {
        if let Some(r) = resources::of(o as *mut c_void)
            && resources::watched(r)
        {
            log::line(&format!("watch: {:#x} written or filled at {address:#x}+{size:#x}", r.address));
        }
    }
    held
}

/// Adds `o` to `list` unless it is there (then its extra hold is let go); whether it was added.
fn hold_once(list: &mut Vec<usize>, o: usize) -> bool {
    if list.contains(&o) {
        object::release_ref(o as *mut c_void);
        return false;
    }
    list.push(o);
    true
}

/// The game wrote `[address, address + size)`: the textures there are brought in before the next lists run.
pub fn written(address: u64, size: u64) {
    let held = held_over(address, size);
    if held.is_empty() {
        return;
    }
    let mut p = PENDING.lock();
    for o in held {
        hold_once(&mut p, o);
    }
}

/// Textures being filled piece by piece (streamed pages written, then mapped), with their last piece's time:
/// each is brought in once, when its pieces have stopped coming for `SETTLE`.
static SETTLING: Lock<Vec<(usize, std::time::Instant)>> = Lock::new(Vec::new());
const SETTLE: std::time::Duration = std::time::Duration::from_millis(50);

/// Pages under `[address, address + size)` were filled or mapped: the textures there are brought in once settled.
/// The single textures over `[address, address + size)` the GPU does not draw into, each held once: a target's
/// memory holds what the GPU drew, not what was streamed, and texture arrays are caches the GPU fills itself
/// (bringing them in from memory as their pages changed hung the GPU, 2026-12-20).
fn streamed_over(address: u64, size: u64) -> Vec<usize> {
    let drawn = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    held_over(address, size)
        .into_iter()
        .filter(|&o| {
            let keep = resources::of(o as *mut c_void).is_some_and(|r| (r.desc.Flags & drawn).0 == 0 && r.desc.DepthOrArraySize <= 1);
            if !keep {
                object::release_ref(o as *mut c_void);
            }
            keep
        })
        .collect()
}

/// A texture was placed over `[address, address + size)`: what the memory holds already is brought in before
/// the next lists run (before any list that could copy into it). Block-compressed textures only: those are
/// loaded images; others placed over memory are the GPU's scratch, which the game fills itself.
pub fn made(address: u64, size: u64) {
    let held: Vec<usize> = streamed_over(address, size)
        .into_iter()
        .filter(|&o| {
            let keep = resources::of(o as *mut c_void).is_some_and(|r| crate::formats::compressed(r.desc.Format));
            if !keep {
                object::release_ref(o as *mut c_void);
            }
            keep
        })
        .collect();
    let mut p = PENDING.lock();
    for o in held {
        hold_once(&mut p, o);
    }
}

pub fn filled(address: u64, size: u64) {
    let held = streamed_over(address, size);
    if held.is_empty() {
        return;
    }
    let now = std::time::Instant::now();
    let mut s = SETTLING.lock();
    for o in held {
        match s.iter_mut().find(|(t, _)| *t == o) {
            Some(e) => {
                e.1 = now;
                object::release_ref(o as *mut c_void);
            }
            None => s.push((o, now)),
        }
    }
}

/// Moves the settled textures to the pending ones.
fn settle() {
    let now = std::time::Instant::now();
    let done: Vec<usize> = {
        let mut s = SETTLING.lock();
        let (done, wait): (Vec<_>, Vec<_>) = s.drain(..).partition(|(_, t)| now.duration_since(*t) >= SETTLE);
        *s = wait;
        done.into_iter().map(|(o, _)| o).collect()
    };
    if done.is_empty() {
        return;
    }
    let mut p = PENDING.lock();
    for o in done {
        hold_once(&mut p, o);
    }
}

/// Most bytes of textures one recording brings in: the rest wait for the next (upload memory stays bounded).
const BUDGET: u64 = 256 << 20;

pub(crate) struct Tools {
    pub root: ID3D12RootSignature,
    detile: Option<ID3D12PipelineState>,
    /// The indirect pre-pass (`shaders/indirect.hlsl`).
    pub indirect: Option<ID3D12PipelineState>,
    scratch: ID3D12Resource,
    scratch_view: u32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Tools {}
// SAFETY: as above.
unsafe impl Sync for Tools {}

pub(crate) fn tools() -> Option<&'static Tools> {
    static T: OnceLock<Option<Tools>> = OnceLock::new();
    T.get_or_init(|| {
        let made = make_tools();
        if let Err(e) = &made {
            log::line(&format!("graphics: no GPU texture uploads ({e})"));
        }
        made.ok()
    })
    .as_ref()
}

fn fail() -> windows::core::Error {
    windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL)
}

fn make_tools() -> windows::core::Result<Tools> {
    let g = gpu().ok_or_else(fail)?;
    let param = D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: PARAM_DWORDS } },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 { Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 { NumParameters: 1, pParameters: &param, Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED, ..Default::default() } },
    };
    // SAFETY: plain D3D12 creation calls; our own program's bytes, sealed.
    unsafe {
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)?;
        let blob = blob.ok_or_else(fail)?;
        let root: ID3D12RootSignature = g.device.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()))?;
        let program = |bytes: &[u8], name: &str| -> Option<ID3D12PipelineState> {
            let mut code = bytes.to_vec();
            shader_compiler::dxil::digest::seal(&mut code);
            let pd = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr() as *const _, BytecodeLength: code.len() },
                ..Default::default()
            };
            let made = g.device.CreateComputePipelineState::<ID3D12PipelineState>(&pd);
            drop(std::mem::ManuallyDrop::into_inner(pd.pRootSignature));
            made.map_err(|e| log::line(&format!("graphics: our {name} program was refused ({e})"))).ok()
        };
        let detile = program(include_bytes!("../shaders/detile.dxil"), "detile");
        let indirect = program(include_bytes!("../shaders/indirect.dxil"), "indirect");
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut scratch: Option<ID3D12Resource> = None;
        g.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &memory::regions::buffer_desc(SCRATCH), D3D12_RESOURCE_STATE_COMMON, None, &mut scratch)?;
        let scratch = scratch.ok_or_else(fail)?;
        let view = crate::heap::with(|h| {
            let slot = h.views.ranges.take(1)?;
            let d = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (SCRATCH / 4) as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW } },
            };
            g.device.CreateUnorderedAccessView(&scratch, None, Some(&d), h.views.cpu(slot));
            Some(slot)
        })
        .flatten()
        .ok_or_else(fail)?;
        Ok(Tools { root, detile, indirect, scratch, scratch_view: view })
    }
}

/// The words the detile program takes (`shaders/detile.hlsl` `Params`); None for elements it does not move
/// (under 4 bytes).
pub fn detile_words(source_view: u32, source_base: u32, target_view: u32, s: &Source, pipe_bank_xor: u32, row_pitch: u32) -> Option<[u32; PARAM_DWORDS as usize]> {
    let Source::Tiled { slice, width, height, element_bytes, pitch_blocks, block_log2, block_width, block_height, tail, pattern, .. } = *s else { return None };
    if element_bytes < 4 || element_bytes % 4 != 0 {
        return None;
    }
    let mut w = [0u32; PARAM_DWORDS as usize];
    let head = [source_view, source_base, target_view, 0, width, height, element_bytes / 4, row_pitch, pitch_blocks, block_log2, block_width, block_height, tail.0, tail.1, slice, pipe_bank_xor];
    w[..16].copy_from_slice(&head);
    for (b, &e) in pattern.iter().enumerate() {
        w[16 + 2 * b] = (e & 0xFFFF) as u32 | (((e >> 16) & 0xFFFF) as u32) << 16;
        w[17 + 2 * b] = ((e >> 32) & 0xFFFF) as u32;
    }
    Some(w)
}

fn texture_barrier(t: &ID3D12Resource, before: D3D12_BARRIER_LAYOUT, after: D3D12_BARRIER_LAYOUT) -> D3D12_TEXTURE_BARRIER {
    let undefined = before == D3D12_BARRIER_LAYOUT_UNDEFINED;
    D3D12_TEXTURE_BARRIER {
        SyncBefore: if undefined { D3D12_BARRIER_SYNC_NONE } else { D3D12_BARRIER_SYNC_ALL },
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: if undefined { D3D12_BARRIER_ACCESS_NO_ACCESS } else { D3D12_BARRIER_ACCESS_COMMON },
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        LayoutBefore: before,
        LayoutAfter: after,
        pResource: std::mem::ManuallyDrop::new(Some(t.clone())),
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: 0xFFFF_FFFF, ..Default::default() },
        Flags: if undefined { D3D12_TEXTURE_BARRIER_FLAG_DISCARD } else { D3D12_TEXTURE_BARRIER_FLAG_NONE },
    }
}

fn barrier(list: &ID3D12GraphicsCommandList7, b: &[D3D12_TEXTURE_BARRIER]) {
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: b.len() as u32, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: b.as_ptr() } };
    // SAFETY: barriers on our open list.
    unsafe { list.Barrier(&[group]) };
}

fn global(list: &ID3D12GraphicsCommandList7) {
    let g = D3D12_GLOBAL_BARRIER { SyncBefore: D3D12_BARRIER_SYNC_ALL, SyncAfter: D3D12_BARRIER_SYNC_ALL, AccessBefore: D3D12_BARRIER_ACCESS_COMMON, AccessAfter: D3D12_BARRIER_ACCESS_COMMON };
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &g } };
    // SAFETY: a barrier on our open list.
    unsafe { list.Barrier(&[group]) };
}

/// The texture pack `larp-textures` made (`LARP_TEXTURE_PACK`, else `out\textures.pack` above the game
/// folder, else beside the game); `LARP_TEXTURE_PACK=0` leaves it unused.
fn texture_pack() -> Option<&'static pipelines::pack::Pack> {
    static PACK: OnceLock<Option<pipelines::pack::Pack>> = OnceLock::new();
    PACK.get_or_init(|| {
        let path = match std::env::var_os("LARP_TEXTURE_PACK") {
            Some(p) if p == "0" => return None,
            Some(p) => std::path::PathBuf::from(p),
            None => {
                let game = std::env::current_exe().ok()?.parent()?.to_path_buf();
                [game.join("..").join("out").join("textures.pack"), game.join("textures.pack")].into_iter().find(|p| p.exists())?
            }
        };
        match pipelines::pack::Pack::open_read(&path) {
            Ok(p) => {
                log::line(&format!("uploads: texture pack {} with {} textures", path.display(), p.len()));
                Some(p)
            }
            Err(e) => {
                log::line(&format!("uploads: texture pack {} not opened: {e}", path.display()));
                None
            }
        }
    })
    .as_ref()
}

static PACK_HITS: AtomicU64 = AtomicU64::new(0);
static PACK_MISSES: AtomicU64 = AtomicU64::new(0);

/// `r`'s texels from the texture pack, made before play from the same console bytes: the record, and where
/// each subresource starts in it with its row bytes (`textures::packed`).
fn from_pack(r: &Resource, layout: &Layout, console: &[u8]) -> Option<(Vec<u8>, Vec<(usize, usize)>)> {
    let pack = texture_pack()?;
    let d = &r.desc;
    let key = textures::packed::key(console, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, d.Format.0 as u32);
    let Some(blob) = pack.get(textures::packed::TAG, key) else {
        let n = PACK_MISSES.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            log::line(&format!("uploads: {n} textures not in the texture pack (latest {}x{}x{} format {} levels {} layout {:#x} at {:#x})", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels, d.Layout.0, r.address));
        }
        return None;
    };
    let sizes = textures::packed::sizes(layout);
    let Some(blob) = textures::packed::unpack(&blob, sizes.iter().sum()) else {
        log::once("pack size", &format!("uploads: a texture pack record did not unpack to the {} bytes expected: not used", sizes.iter().sum::<usize>()));
        return None;
    };
    let bytes = layout.element().0 as usize;
    let mut places = Vec::with_capacity(sizes.len());
    let mut at = 0;
    for (sub, n) in sizes.iter().enumerate() {
        places.push((at, layout.extent(sub as u32).map_or(0, |(w, _, _)| w as usize * bytes)));
        at += n;
    }
    let n = PACK_HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        log::line(&format!("uploads: {n} textures copied from the texture pack (latest {}x{} format {} at {:#x})", d.Width, d.Height, d.Format.0, r.address));
    }
    Some((blob, places))
}

/// Copies a subresource's tight rows (`place`: where it starts in `blob`, and its row bytes) into rows
/// `pitch` bytes apart, `rows` rows a slice, `depth` slices.
///
/// # Safety
/// `to` must have room for the footprint.
unsafe fn copy_rows(blob: &[u8], (start, row): (usize, usize), to: *mut u8, pitch: u32, rows: u32, depth: u32) -> bool {
    let need = start + row * rows as usize * depth as usize;
    if need > blob.len() || row > pitch as usize {
        return false;
    }
    for k in 0..(rows * depth) as usize {
        // SAFETY: inside the blob (checked) and the caller's footprint.
        unsafe { std::ptr::copy_nonoverlapping(blob.as_ptr().add(start + k * row), to.add(k * pitch as usize), row) };
    }
    true
}

/// Nanoseconds spent reading console bytes on the CPU.
static READ_NS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Times {
    textures: u64,
    bytes: u64,
    ns: u64,
    longest: u64,
}

impl Times {
    fn add(&mut self, textures: u64, bytes: u64, ns: u64) {
        self.textures += textures;
        self.bytes += bytes;
        self.ns += ns;
        self.longest = self.longest.max(ns);
    }
}

static TIMES: base::sync::Lock<Times> = base::sync::Lock::new(Times { textures: 0, bytes: 0, ns: 0, longest: 0 });

/// Textures brought in since the last call, for the frame rate line.
pub fn summary() -> String {
    let t = std::mem::take(&mut *TIMES.lock());
    let waiting = PENDING.lock().len();
    format!(
        "uploads {} textures ({} MiB) in {} ms (longest {} ms), {waiting} waiting; texture pack {} hits, {} misses",
        t.textures,
        t.bytes >> 20,
        t.ns / 1_000_000,
        t.longest / 1_000_000,
        PACK_HITS.load(Ordering::Relaxed),
        PACK_MISSES.load(Ordering::Relaxed)
    )
}

/// The console bytes of `[address, address + size)` gathered on the CPU (pages one by one; unmapped read zero).
fn console_bytes(address: u64, size: u64) -> Vec<u8> {
    let started = std::time::Instant::now();
    let v = gather(address, size);
    READ_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    v
}

fn gather(address: u64, size: u64) -> Vec<u8> {
    let mut v = vec![0u8; size as usize];
    let mut done = 0u64;
    while done < size {
        let at = address + done;
        let n = (PAGE - at % PAGE).min(size - done);
        if let Some(p) = memory::resolve(at) {
            // SAFETY: CPU memory behind `at`, `n` bytes of it (inside one page or one region).
            unsafe { read_uncached(p as *const u8, v[done as usize..].as_mut_ptr(), n as usize) };
        }
        done += n;
    }
    v
}

/// Copies `n` bytes from memory the CPU does not cache (video memory over Resizable BAR, write-combined system
/// memory), where plain loads go one at a time across the bus: streaming loads (`movntdqa`) fetch whole lines.
///
/// # Safety
/// `from` readable and `to` writable for `n` bytes.
unsafe fn read_uncached(from: *const u8, to: *mut u8, n: usize) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.1") {
        // SAFETY: as the caller promised; SSE4.1 is there.
        unsafe { read_streaming(from, to, n) };
        return;
    }
    // SAFETY: as the caller promised.
    unsafe { std::ptr::copy_nonoverlapping(from, to, n) };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn read_streaming(from: *const u8, to: *mut u8, n: usize) {
    use std::arch::x86_64::{__m128i, _mm_stream_load_si128, _mm_storeu_si128};
    let head = (from.align_offset(16)).min(n);
    // SAFETY: inside the caller's ranges throughout; the streamed loads are 16-byte aligned.
    unsafe {
        std::ptr::copy_nonoverlapping(from, to, head);
        let mut k = head;
        while k + 64 <= n {
            let a = _mm_stream_load_si128(from.add(k) as *const __m128i);
            let b = _mm_stream_load_si128(from.add(k + 16) as *const __m128i);
            let c = _mm_stream_load_si128(from.add(k + 32) as *const __m128i);
            let d = _mm_stream_load_si128(from.add(k + 48) as *const __m128i);
            _mm_storeu_si128(to.add(k) as *mut __m128i, a);
            _mm_storeu_si128(to.add(k + 16) as *mut __m128i, b);
            _mm_storeu_si128(to.add(k + 32) as *mut __m128i, c);
            _mm_storeu_si128(to.add(k + 48) as *mut __m128i, d);
            k += 64;
        }
        while k + 16 <= n {
            _mm_storeu_si128(to.add(k) as *mut __m128i, _mm_stream_load_si128(from.add(k) as *const __m128i));
            k += 16;
        }
        std::ptr::copy_nonoverlapping(from.add(k), to.add(k), n - k);
    }
}

fn subresource(t: &ID3D12Resource, sub: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(t.clone())), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub } }
}

fn footprint(b: &ID3D12Resource, f: D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(b.clone())), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f } }
}

fn gpu_detile() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_GPU_DETILE").is_ok_and(|v| v == "1"))
}

/// Records what brings texture `r` in.
fn record(list: &ID3D12GraphicsCommandList7, r: &Resource, t: &Tools, keep: &mut Vec<ID3D12Resource>, work: &mut Vec<String>) -> Result<(), String> {
    if resources::watched(r) {
        log::line(&format!("watch: {:#x} brought in", r.address));
    }
    let texture = r.texture().ok_or("not a texture")?.clone();
    let g = gpu().ok_or("no card")?;
    let layout = Layout::new(&xg_desc(&r.desc)).ok_or("no console layout for it")?;
    // SAFETY: a plain query on our texture.
    let pc = unsafe { texture.cast::<ID3D12Resource2>().map_err(|e| e.to_string())?.GetDesc1() };
    if pc.Format != r.desc.Format && pc.Format != crate::formats::texture(r.desc.Format, D3D12_RESOURCE_FLAG_NONE) {
        return Err(format!("its PC format {} is not the console's {}", pc.Format.0, r.desc.Format.0));
    }
    let count = layout.subresources();
    let mut fps = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut rows = vec![0u32; count as usize];
    // SAFETY: a plain query into our arrays.
    unsafe { g.device.GetCopyableFootprints1(&pc, 0, count, 0, Some(fps.as_mut_ptr()), Some(rows.as_mut_ptr()), None, None) };
    let one_window = (r.address >> 32) == ((r.address + layout.size().max(1) - 1) >> 32);
    barrier(list, &[texture_barrier(&texture, D3D12_BARRIER_LAYOUT_UNDEFINED, D3D12_BARRIER_LAYOUT_COPY_DEST)]);
    let mut cpu: Vec<u32> = Vec::new();
    for sub in 0..count {
        let f = fps[sub as usize];
        let bytes = f.Footprint.RowPitch as u64 * rows[sub as usize] as u64 * f.Footprint.Depth as u64;
        match layout.source(sub) {
            Some(Source::Linear { offset, pitch, .. }) if one_window && pitch == f.Footprint.RowPitch && (r.address + offset) % 512 == 0 && memory::windows::room(r.address + offset) >= bytes => {
                let (w, at) = memory::windows::locate(r.address + offset).ok_or("no window")?;
                let mut fp = f;
                fp.Offset = at;
                // SAFETY: a copy from our window into our texture on our open list.
                unsafe { list.CopyTextureRegion(&subresource(&texture, sub), 0, 0, 0, &footprint(&w, fp), None) };
            }
            Some(s @ Source::Tiled { offset, width, height, block_log2, pitch_blocks, block_height, .. }) if one_window && t.detile.is_some() && bytes <= SCRATCH && gpu_detile() => {
                let block = 1u64 << block_log2;
                let base = r.address - r.address % block;
                let pbx = (r.address % block) as u32;
                let (_, at) = memory::windows::locate(base + offset).ok_or("no window")?;
                let span = (pitch_blocks as u64 * height.div_ceil(block_height) as u64) << block_log2;
                let pages = (base + offset) / PAGE..(base + offset + span).div_ceil(PAGE);
                let unmapped = pages.clone().filter(|&p| memory::resolve(p * PAGE).is_none()).count();
                work.push(format!("detile {:#x} sub {sub} {width}x{height} format {} reads {:#x}+{span:#x} ({unmapped} of {} pages unmapped)", r.address, r.desc.Format.0, base + offset, pages.count()));
                let Some(words) = detile_words((base >> 32) as u32, at as u32, t.scratch_view, &s, pbx, f.Footprint.RowPitch) else {
                    cpu.push(sub);
                    continue;
                };
                let mut fp = f;
                fp.Offset = 0;
                // SAFETY: our detile program over our window into our scratch buffer, then a copy, on our list.
                unsafe {
                    list.SetComputeRootSignature(&t.root);
                    if let Some(p) = &t.detile {
                        list.SetPipelineState(p);
                    }
                    list.SetComputeRoot32BitConstants(0, PARAM_DWORDS, words.as_ptr() as *const c_void, 0);
                    list.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
                    global(list);
                    list.CopyTextureRegion(&subresource(&texture, sub), 0, 0, 0, &footprint(&t.scratch, fp), None);
                    global(list);
                }
            }
            _ => cpu.push(sub),
        }
    }
    if !cpu.is_empty() {
        work.push(format!("read {:#x} {}x{}x{} format {} layout {:#x}: {} of {count} levels on the CPU ({} bytes)", r.address, r.desc.Width, r.desc.Height, r.desc.DepthOrArraySize, r.desc.Format.0, r.desc.Layout.0, cpu.len(), layout.size()));
        let bytes = console_bytes(r.address, layout.size());
        let packed = from_pack(r, &layout, &bytes);
        let total: u64 = cpu.iter().map(|&s| fps[s as usize].Footprint.RowPitch as u64 * rows[s as usize] as u64 * fps[s as usize].Footprint.Depth as u64 + 512).sum();
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let mut desc = memory::regions::buffer_desc(total.max(1));
        desc.Flags = D3D12_RESOURCE_FLAG_NONE;
        let mut staging: Option<ID3D12Resource> = None;
        // SAFETY: an upload buffer, filled from the console layout, copied into our texture on our open list.
        unsafe {
            g.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut staging).map_err(|e| e.to_string())?;
            let staging = staging.ok_or("no upload buffer")?;
            let mut p = std::ptr::null_mut();
            staging.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
            let mut at = 0u64;
            for &sub in &cpu {
                let mut f = fps[sub as usize];
                f.Offset = at;
                let slice = f.Footprint.RowPitch * rows[sub as usize];
                let to = (p as *mut u8).add(at as usize);
                let copied = match &packed {
                    Some((blob, places)) => copy_rows(blob, places[sub as usize], to, f.Footprint.RowPitch, rows[sub as usize], f.Footprint.Depth),
                    None => layout.read(bytes.as_ptr(), sub, to, f.Footprint.RowPitch, slice),
                };
                if copied {
                    list.CopyTextureRegion(&subresource(&texture, sub), 0, 0, 0, &footprint(&staging, f), None);
                } else {
                    log::once(&format!("unread {:#x} {sub}", r.address), &format!("graphics: texture at {:#x} ({}x{} format {}) level {sub} not read from its console layout (left as it was)", r.address, r.desc.Width, r.desc.Height, r.desc.Format.0));
                }
                at = (at + slice as u64 * f.Footprint.Depth as u64).next_multiple_of(512);
            }
            staging.Unmap(0, None);
            keep.push(staging);
        }
    }
    dump(r, &layout);
    let back = r.layout();
    barrier(list, &[texture_barrier(&texture, D3D12_BARRIER_LAYOUT_COPY_DEST, if back == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { back })]);
    Ok(())
}

/// `LARP_DUMP_TEXTURES=1`: each texture brought in is also written (its first level) as a DDS file under
/// `textures` beside the game, once per address (to find what the game draws with, its icon atlas
/// among them).
fn dump(r: &Resource, layout: &Layout) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("LARP_DUMP_TEXTURES").is_ok_and(|v| v == "1")) {
        return;
    }
    static DONE: Lock<Vec<u64>> = Lock::new(Vec::new());
    if DONE.lock().contains(&r.address) || r.desc.Width > 8192 {
        return;
    }
    DONE.lock().push(r.address);
    let (bytes, block) = layout.element();
    let (w, h) = (r.desc.Width as u32, r.desc.Height);
    let rows = h.div_ceil(block);
    let pitch = w.div_ceil(block) * bytes;
    let mut out = vec![0u8; (pitch * rows) as usize];
    let source = console_bytes(r.address, layout.size());
    // SAFETY: the texture's console bytes, and rows for its first level.
    if !unsafe { layout.read(source.as_ptr(), 0, out.as_mut_ptr(), pitch, pitch * rows) } {
        return;
    }
    let dir = base::log::beside("textures");
    let _ = std::fs::create_dir_all(&dir);
    let name = dir.join(format!("{:012x}_{w}x{h}_f{}.dds", r.address, r.desc.Format.0));
    let _ = std::fs::write(name, textures::dds::file(r.desc.Format.0 as u32, w, h, pitch, rows, &out));
}

struct Recorded {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    fence: ID3D12Fence,
    value: u64,
    keep: Vec<ID3D12Resource>,
    held: Vec<usize>,
    /// What it does, for a report if the device is lost.
    work: Vec<String>,
    /// Whether its queue signals `fence` after it (`ran`): until then it is not reused.
    signalled: bool,
}

// SAFETY: D3D12 objects are free-threaded; recordings are behind a lock.
unsafe impl Send for Recorded {}

/// Recordings the GPU may still be running, with their list type.
static IN_FLIGHT: Lock<Vec<(i32, Recorded)>> = Lock::new(Vec::new());

fn recording(kind: D3D12_COMMAND_LIST_TYPE) -> Option<Recorded> {
    let mut flight = IN_FLIGHT.lock();
    // SAFETY: plain fence queries.
    if let Some(i) = flight.iter().position(|(k, r)| *k == kind.0 && r.signalled && unsafe { r.fence.GetCompletedValue() } >= r.value) {
        let (_, mut r) = flight.remove(i);
        for &o in &r.held {
            object::release_ref(o as *mut c_void);
        }
        r.held.clear();
        r.keep.clear();
        r.work.clear();
        return Some(r);
    }
    drop(flight);
    let g = gpu()?;
    // SAFETY: plain D3D12 creation.
    unsafe {
        let allocator: ID3D12CommandAllocator = g.device.CreateCommandAllocator(kind).ok()?;
        let list: ID3D12GraphicsCommandList7 = g.device.CreateCommandList(0, kind, &allocator, None).ok()?;
        let _ = list.SetName(&windows::core::HSTRING::from(format!("uploads type {}", kind.0)));
        list.Close().ok()?;
        let fence: ID3D12Fence = g.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        Some(Recorded { allocator, list, fence, value: 0, keep: Vec::new(), held: Vec::new(), work: Vec::new(), signalled: false })
    }
}

/// Textures the game mapped (`ID3D12Resource::Map`): it writes them from the CPU whenever it likes (a glyph
/// cache), so they are brought in again every `MAPPED_EVERY` at most, by address and size.
static MAPPED: Lock<Vec<(u64, u64)>> = Lock::new(Vec::new());
const MAPPED_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// The single-channel textures the game maps and writes (glyph caches), for saving beside a shot.
pub fn mapped_alpha() -> Vec<(u64, crate::inspect::Held)> {
    let mut out = Vec::new();
    for (address, size) in MAPPED.lock().clone() {
        resources::with_textures_in(address, size, |r| {
            if let (65, Some(t)) = (r.desc.Format.0, r.texture()) {
                out.push((r.address, crate::inspect::Held { texture: t.clone(), layout: r.layout() }));
            }
        });
    }
    out
}

/// The game mapped the texture `r`: brought in now and again from then on.
pub fn mapped(r: &Resource) {
    let span = (r.address, r.size);
    {
        let mut m = MAPPED.lock();
        if !m.contains(&span) {
            m.push(span);
            log::line(&format!("graphics: texture at {:#x} ({}x{}, format {}) mapped: its memory is brought in every {} ms", r.address, r.desc.Width, r.desc.Height, r.desc.Format.0, MAPPED_EVERY.as_millis()));
        }
    }
    written(r.address, r.size);
}

/// Marks the mapped textures pending when it is time.
fn refresh_mapped() {
    static LAST: Lock<Option<std::time::Instant>> = Lock::new(None);
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < MAPPED_EVERY) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let spans = MAPPED.lock().clone();
    for (address, size) in spans {
        written(address, size);
    }
}

/// The pending textures' copies as a closed list to run on a queue of `kind` before the game's lists (`ran`
/// then has the queue signal its fence, so its memory is reused only once done).
pub fn flush(kind: D3D12_COMMAND_LIST_TYPE) -> Option<ID3D12CommandList> {
    refresh_mapped();
    settle();
    // Graphics queues only: a texture's layouts (as the game's barriers left them) may be ones a compute list
    // cannot change, and a list that tries removes the device.
    if kind != D3D12_COMMAND_LIST_TYPE_DIRECT {
        return None;
    }
    if PENDING.lock().is_empty() {
        return None;
    }
    let t = tools()?;
    let mut rec = recording(kind)?;
    let pending = std::mem::take(&mut *PENDING.lock());
    // SAFETY: our allocator, done on the GPU; our list.
    unsafe {
        if rec.allocator.Reset().is_err() || rec.list.Reset(&rec.allocator, None).is_err() {
            PENDING.lock().extend(pending);
            return None;
        }
    }
    // SAFETY: binds our heaps on our open list.
    crate::heap::with(|h| unsafe { rec.list.SetDescriptorHeaps(&[Some(h.views.heap.clone()), Some(h.samplers.heap.clone())]) });
    let started = std::time::Instant::now();
    let read_before = READ_NS.load(Ordering::Relaxed);
    let (mut count, mut later) = (0u64, 0u64);
    let mut spent = 0u64;
    for o in pending {
        let size = resources::of(o as *mut c_void).map_or(0, |r| r.size);
        if spent > 0 && spent + size > BUDGET {
            hold_once(&mut PENDING.lock(), o);
            later += 1;
            continue;
        }
        spent += size;
        count += 1;
        if let Some(r) = resources::of(o as *mut c_void)
            && let Err(why) = record(&rec.list, r, t, &mut rec.keep, &mut rec.work)
        {
            log::once(&format!("upload {:#x}", r.address), &format!("graphics: texture at {:#x} ({}x{} format {}) not brought in: {why}", r.address, r.desc.Width, r.desc.Height, r.desc.Format.0));
        }
        rec.held.push(o);
    }
    let took = started.elapsed();
    let read = (READ_NS.load(Ordering::Relaxed) - read_before) / 1_000_000;
    TIMES.lock().add(count, spent, took.as_nanos() as u64);
    if took.as_millis() >= 30 {
        log::line(&format!(
            "uploads: {count} textures ({} MiB) recorded in {} ms on the submit thread ({read} ms reading console bytes), {later} left for the next submission",
            spent >> 20,
            took.as_millis()
        ));
    }
    // SAFETY: closes our list; `ran` has the queue signal the fence after it.
    let list = unsafe {
        if rec.list.Close().is_err() {
            return None;
        }
        rec.value += 1;
        rec.signalled = false;
        rec.list.cast::<ID3D12CommandList>().ok()
    };
    {
        let mut last = LAST.lock();
        last.push((kind.0, rec.value, rec.work.clone()));
        if last.len() > 4 {
            last.remove(0);
        }
    }
    static REPORT: std::sync::Once = std::sync::Once::new();
    REPORT.call_once(|| base::gpu::on_removal(report));
    IN_FLIGHT.lock().push((kind.0, rec));
    list
}

/// The queue of `kind` was given the recordings `flush` made for it: it signals their fences after them, and only
/// then may they be reused (a signal queued before the list ran let its allocator be reset under it).
pub fn ran(queue: &ID3D12CommandQueue, kind: D3D12_COMMAND_LIST_TYPE) {
    for (k, r) in IN_FLIGHT.lock().iter_mut() {
        if *k == kind.0 && !r.signalled {
            // SAFETY: a signal on the queue the recording was given to.
            let _ = unsafe { queue.Signal(&r.fence, r.value) };
            r.signalled = true;
        }
    }
}

/// The last recordings' work (list type, submission, what each did), for `report`.
static LAST: Lock<Vec<(i32, u64, Vec<String>)>> = Lock::new(Vec::new());

/// Once the device is lost: what the last upload recordings did.
fn report() {
    for (kind, n, work) in LAST.lock().iter() {
        log::line(&format!("graphics: uploads type {kind} submission {n}: {} steps", work.len()));
        for w in work.iter().take(12) {
            log::line(&format!("graphics:   {w}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncached_reads_copy_every_byte() {
        let from: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for start in 0..20 {
            for n in [0, 1, 15, 16, 17, 63, 64, 65, 200, 900] {
                let mut to = vec![0u8; n];
                // SAFETY: both ranges inside the vectors.
                unsafe { super::read_uncached(from.as_ptr().add(start), to.as_mut_ptr(), n) };
                assert_eq!(&to[..], &from[start..start + n]);
            }
        }
    }

    /// The detile program's address math, as the shader does it, against `textures::tiling`.
    #[test]
    fn detile_words_follow_the_tiling() {
        let d = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 128,
            DepthOrArraySize: 2,
            MipLevels: 3,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT(0x100 | 27),
            ..Default::default()
        };
        let l = Layout::new(&xg_desc(&d)).unwrap();
        for sub in [0, 1, 2, 4] {
            let s = l.source(sub).unwrap();
            let words = detile_words(0, 0, 0, &s, 0x300, 1024).unwrap();
            let Source::Tiled { offset, width, height, .. } = s else { panic!("not tiled") };
            let shader = |x: u32, y: u32| -> u64 {
                let (px, py) = (x + words[12], y + words[13]);
                let mut off = 0u32;
                for b in 0..words[9] {
                    let (xy, z) = (words[16 + 2 * b as usize], words[17 + 2 * b as usize]);
                    let bit = ((xy & 0xFFFF & px).count_ones() ^ ((xy >> 16) & py).count_ones() ^ (z & words[14]).count_ones()) & 1;
                    off |= bit << b;
                }
                let block = (y / words[11]) * words[8] + x / words[10];
                offset + ((block << words[9]) + (off ^ words[15])) as u64
            };
            for (x, y) in [(0, 0), (5, 3), (width - 1, height - 1), (width / 2, height / 3)] {
                assert_eq!(shader(x, y), l.texel_offset(sub, x, y, 0x300), "sub {sub} texel ({x}, {y})");
            }
        }
    }
}
