//! Resources and heaps. A buffer is console memory: its address range, which the GPU reaches through the memory
//! windows and the CPU through the address itself (`Map` gives the address). A texture is a PC texture in the
//! PC's own layout; the console address the game placed it at (or one we give a committed texture) is kept in
//! `table`, so data the game writes there (DirectStorage, copies) can be brought into the texture.
//!
//! A console heap is a region of graphics memory; resources placed in it sit at the region's address plus
//! their offset.
//!
//! Textures the game places over the same console memory share PC memory as they would on the console:
//! one with the same description at the same address is the same PC texture (`Sharing::Same`); render
//! targets, depth and writable textures are placed in PC heaps standing for the console memory they cover, so
//! one placed inside another's memory aliases it at the same offset (`Sharing::Heap`; the game's own aliasing
//! barriers apply). `LARP_TEXTURE_SHARING=0` gives every texture memory of its own.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use base::sync::Lock;
use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY};
use crate::{formats, tables};

pub const KIND: Kind = Kind { interface: "ID3D12Resource2", table: "D3D12Resource", slots: tables::D3D12_RESOURCE };
pub const HEAP_KIND: Kind = Kind { interface: "ID3D12Heap1", table: "D3D12Heap", slots: tables::D3D12_HEAP };

pub enum Backing {
    Buffer,
    Texture(ID3D12Resource),
}

pub struct Resource {
    /// The game's description of it.
    pub desc: D3D12_RESOURCE_DESC1,
    /// The console address (a buffer's memory; where a texture was placed, or one given to a committed one).
    pub address: u64,
    pub size: u64,
    pub backing: Backing,
    /// Committed buffer memory to free with the resource.
    owned: bool,
    /// A texture's layout as the game's barriers last left it (recorded order; shared with the textures sharing
    /// its PC texture).
    pub layout: Arc<AtomicI32>,
    pub sharing: Sharing,
}

/// How a texture's PC memory is had.
#[derive(Clone)]
pub enum Sharing {
    /// Its own (a committed texture), or none (a buffer).
    Own,
    /// Another texture's at the same address with the same description: the same PC texture.
    Same,
    /// Placed in a PC heap standing for console memory, with the textures inside the same memory.
    Heap(Arc<TargetHeap>),
}

/// A PC heap standing for `[base, base + size)` of console memory, for the render targets, depth and writable
/// textures placed in it.
pub struct TargetHeap {
    heap: ID3D12Heap,
    base: u64,
    size: u64,
    /// Render targets and depth (else writable textures): heaps hold one kind or the other.
    targets: bool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for TargetHeap {}
// SAFETY: as above.
unsafe impl Sync for TargetHeap {}

impl Drop for TargetHeap {
    fn drop(&mut self) {
        HEAP_BYTES.fetch_sub(self.size, Ordering::Relaxed);
        HEAP_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Target heaps by the console address they start at.
static TARGET_HEAPS: Lock<BTreeMap<u64, Vec<Weak<TargetHeap>>>> = Lock::new(BTreeMap::new());
/// The largest target heap's size: a heap holding an address starts no further below it.
static LARGEST_HEAP: AtomicU64 = AtomicU64::new(0);
static HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static HEAP_COUNT: AtomicU64 = AtomicU64::new(0);
/// Console bytes of the textures alive that took no PC memory of their own (same texture, or inside a heap).
static SHARED_BYTES: AtomicU64 = AtomicU64::new(0);
static SHARED_COUNT: AtomicU64 = AtomicU64::new(0);

impl Drop for Resource {
    fn drop(&mut self) {
        if let Backing::Texture(_) = self.backing {
            TEXTURE_BYTES.fetch_sub(self.size, std::sync::atomic::Ordering::Relaxed);
            if self.shares_memory() {
                SHARED_BYTES.fetch_sub(self.size, Ordering::Relaxed);
                SHARED_COUNT.fetch_sub(1, Ordering::Relaxed);
            }
            TEXTURES.lock().remove(self.address, self as *const Resource as usize - 16);
        }
        if self.owned {
            memory::regions::release(self.address);
        }
    }
}

impl Resource {
    pub fn is_buffer(&self) -> bool {
        matches!(self.backing, Backing::Buffer)
    }

    /// Whether it took no PC memory of its own.
    fn shares_memory(&self) -> bool {
        match &self.sharing {
            Sharing::Own => false,
            Sharing::Same => true,
            Sharing::Heap(h) => self.address != h.base,
        }
    }

    pub fn layout(&self) -> D3D12_BARRIER_LAYOUT {
        D3D12_BARRIER_LAYOUT(self.layout.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn set_layout(&self, l: D3D12_BARRIER_LAYOUT) {
        self.layout.store(l.0, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn texture(&self) -> Option<&ID3D12Resource> {
        match &self.backing {
            Backing::Texture(t) => Some(t),
            Backing::Buffer => None,
        }
    }
}

/// Textures by console address: (size, resource object) each, for data written to their memory (several may
/// start at one address). Those up to `SMALL` bytes start no further than that below a range they overlap; the
/// few larger are kept apart.
struct Textures {
    small: BTreeMap<u64, Vec<(u64, usize)>>,
    large: BTreeMap<u64, Vec<(u64, usize)>>,
}

const SMALL: u64 = 16 << 20;

impl Textures {
    fn insert(&mut self, address: u64, size: u64, o: usize) {
        let to = if size <= SMALL { &mut self.small } else { &mut self.large };
        to.entry(address).or_default().push((size, o));
    }

    fn remove(&mut self, address: u64, o: usize) {
        for t in [&mut self.small, &mut self.large] {
            if let Some(list) = t.get_mut(&address) {
                list.retain(|&(_, ours)| ours != o);
                if list.is_empty() {
                    t.remove(&address);
                }
            }
        }
    }

    /// The first texture made at `address` still alive.
    fn at(&self, address: u64) -> Option<usize> {
        [&self.small, &self.large].into_iter().find_map(|t| t.get(&address).and_then(|l| l.first()).map(|&(_, o)| o))
    }

    /// The textures (start, size, object) overlapping `[address, address + size)`.
    fn overlapping(&self, address: u64, size: u64) -> impl Iterator<Item = (u64, u64, usize)> + '_ {
        let end = address.saturating_add(size);
        let small = self.small.range(address.saturating_sub(SMALL)..end);
        small.chain(self.large.range(..end)).flat_map(|(&a, list)| list.iter().map(move |&(s, o)| (a, s, o))).filter(move |&(a, s, _)| a + s > address)
    }
}

/// Whether a texture's console memory overlaps `[address, address + size)` (for pages to follow textures).
fn texture_covers(address: u64, size: u64) -> bool {
    TEXTURES.lock().overlapping(address, size).next().is_some()
}

/// Bytes (console sizes) of the textures alive, each counted.
static TEXTURE_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The textures alive: (bytes, each counted; bytes of console memory they cover; how many at distinct addresses).
pub fn texture_memory() -> (u64, u64, usize) {
    let t = TEXTURES.lock();
    let mut all: Vec<(u64, u64)> = t.small.iter().chain(t.large.iter()).filter_map(|(&a, list)| list.iter().map(|&(s, _)| s).max().map(|s| (a, s))).collect();
    all.sort_unstable();
    let (mut covered, mut end) = (0u64, 0u64);
    for &(a, s) in &all {
        let e = a + s;
        if e > end {
            covered += e - a.max(end);
            end = e;
        }
    }
    (TEXTURE_BYTES.load(std::sync::atomic::Ordering::Relaxed), covered, all.len())
}

static TEXTURES: Lock<Textures> = Lock::new(Textures { small: BTreeMap::new(), large: BTreeMap::new() });

/// The texture objects whose console memory overlaps `[address, address + size)`, each with a reference taken
/// for the caller (given back with `object::release_ref`).
pub fn textures_held(address: u64, size: u64) -> Vec<usize> {
    let t = TEXTURES.lock();
    let found: Vec<usize> = t.overlapping(address, size).map(|(_, _, o)| o).collect();
    for &o in &found {
        object::retain(o as *mut c_void);
    }
    found
}

/// Runs `f` on each texture whose console memory overlaps `[address, address + size)` (they stay alive
/// meanwhile: a texture's release waits).
pub fn with_textures_in(address: u64, size: u64, mut f: impl FnMut(&Resource)) {
    let t = TEXTURES.lock();
    for (_, _, o) in t.overlapping(address, size) {
        if let Some(r) = of(o as *mut c_void) {
            f(r);
        }
    }
}

/// A resource's description, as `GetDesc` gives it.
pub fn desc_of(r: &Resource) -> D3D12_RESOURCE_DESC {
    desc0(&r.desc)
}

/// Textures made for views placed straight on memory (no resource of the game's), by address and description.
static VIEW_TEXTURES: Lock<BTreeMap<(u64, u64), usize>> = Lock::new(BTreeMap::new());

/// The texture a view placed at `address` with description `d` shows (made the first time; kept).
pub fn view_texture(address: u64, d: &D3D12_RESOURCE_DESC) -> Option<*mut c_void> {
    // SAFETY: plain data, hashed as bytes.
    let bytes = unsafe { std::slice::from_raw_parts(d as *const _ as *const u8, std::mem::size_of::<D3D12_RESOURCE_DESC>()) };
    let key = (address, crate::pipelines_hash(bytes));
    if let Some(&o) = VIEW_TEXTURES.lock().get(&key) {
        return Some(o as *mut c_void);
    }
    let mut out = std::ptr::null_mut();
    if placed(address, &desc1(d), D3D12_BARRIER_LAYOUT_COMMON, std::ptr::null(), &mut out) != 0 || out.is_null() {
        return None;
    }
    VIEW_TEXTURES.lock().insert(key, out as usize);
    Some(out)
}

pub fn of<'a>(p: *mut c_void) -> Option<&'a mut Resource> {
    object::cast(p, &KIND)
}

fn desc1(d: &D3D12_RESOURCE_DESC) -> D3D12_RESOURCE_DESC1 {
    D3D12_RESOURCE_DESC1 {
        Dimension: d.Dimension,
        Alignment: d.Alignment,
        Width: d.Width,
        Height: d.Height,
        DepthOrArraySize: d.DepthOrArraySize,
        MipLevels: d.MipLevels,
        Format: d.Format,
        SampleDesc: d.SampleDesc,
        Layout: d.Layout,
        Flags: d.Flags,
        SamplerFeedbackMipRegion: Default::default(),
    }
}

fn desc0(d: &D3D12_RESOURCE_DESC1) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: d.Dimension,
        Alignment: d.Alignment,
        Width: d.Width,
        Height: d.Height,
        DepthOrArraySize: d.DepthOrArraySize,
        MipLevels: d.MipLevels,
        Format: d.Format,
        SampleDesc: d.SampleDesc,
        Layout: d.Layout,
        Flags: d.Flags,
    }
}

/// Resource flags the PC knows (render target, depth, unordered access, no shader reads, simultaneous access).
const PC_FLAGS: i32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20;

/// The PC description of a console texture.
pub fn pc_texture_desc(d: &D3D12_RESOURCE_DESC1) -> D3D12_RESOURCE_DESC1 {
    let flags = D3D12_RESOURCE_FLAGS(d.Flags.0 & PC_FLAGS);
    let mut format = formats::texture(d.Format, flags);
    let depth = flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 != 0;
    if depth && flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0
        && let Some(t) = formats::typeless_depth(format)
    {
        format = t;
    }
    D3D12_RESOURCE_DESC1 {
        Alignment: 0,
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Format: format,
        Flags: flags,
        MipLevels: d.MipLevels,
        ..*d
    }
}

fn make_texture(d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE) -> windows::core::Result<ID3D12Resource> {
    let g = gpu().ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
    let pc = pc_texture_desc(d);
    let clear = clear_for(&pc, clear);
    let layout = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut out: Option<ID3D12Resource> = None;
    let started = std::time::Instant::now();
    // SAFETY: a plain committed texture.
    unsafe {
        let made = g.device.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &pc, layout, clear.as_ref().map(|c| c as *const _), None, None, &mut out);
        if made.is_err() {
            // The game's layout may not suit the PC texture (a console-only layout): start in COMMON.
            g.device.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &pc, D3D12_BARRIER_LAYOUT_COMMON, clear.as_ref().map(|c| c as *const _), None, None, &mut out)?;
        }
    }
    let took = started.elapsed();
    if took.as_millis() >= 50 {
        log::line(&format!("graphics: texture {}x{}x{} format {} took {} ms to make", pc.Width, pc.Height, pc.DepthOrArraySize, pc.Format.0, took.as_millis()));
    }
    out.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}

/// The console's size and alignment for a resource: a texture's from its console layout (`textures::xg`, the
/// layout the game computes with too), its PC size when that has none.
pub fn allocation(d: &D3D12_RESOURCE_DESC1) -> (u64, u64) {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        return (d.Width.next_multiple_of(256), 64 << 10);
    }
    if let Some(l) = textures::xg::Layout::new(&crate::uploads::xg_desc(d)) {
        return (l.size().next_multiple_of(64 << 10), l.alignment().max(64 << 10));
    }
    let Some(g) = gpu() else { return (0, 64 << 10) };
    let pc = pc_texture_desc(d);
    // SAFETY: a plain query.
    let info = unsafe { g.device.GetResourceAllocationInfo2(0, 1, &pc, None) };
    (info.SizeInBytes.max(64 << 10), info.Alignment.max(64 << 10))
}

/// `LARP_WATCH=2048x512`: whether a texture of that size is followed in the log (`uploads`).
pub fn watched(r: &Resource) -> bool {
    static WATCH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    WATCH.get_or_init(|| std::env::var("LARP_WATCH").ok()).as_ref().is_some_and(|w| *w == format!("{}x{}", r.desc.Width, r.desc.Height))
}

fn publish(r: Resource, out: *mut *mut c_void) -> i32 {
    let texture = !r.is_buffer();
    if texture && watched(&r) {
        log::line(&format!("watch: texture {}x{} format {} layout {:#x} made at {:#x} ({} bytes)", r.desc.Width, r.desc.Height, r.desc.Format.0, r.desc.Layout.0, r.address, r.size));
    }
    let (address, size) = (r.address, r.size);
    let ours = methods!(D3D12Resource {
        Map => map,
        Unmap => unmap,
        GetDesc => get_desc,
        GetGPUVirtualAddress => get_gpu_virtual_address,
        GetHeapProperties => get_heap_properties,
        GetPlacementDescX => get_placement_desc,
        GetValidationFlagsX => get_validation_flags,
        SetValidationFlagsX => set_validation_flags,
        WriteToSubresource => write_to_subresource,
        ReadFromSubresource => read_from_subresource,
    });
    let shares = r.shares_memory();
    let o = object::new(&KIND, &ours, r);
    if texture {
        TEXTURE_BYTES.fetch_add(size, std::sync::atomic::Ordering::Relaxed);
        if shares {
            SHARED_BYTES.fetch_add(size, Ordering::Relaxed);
            SHARED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }
    if texture && address != 0 {
        TEXTURES.lock().insert(address, size, o as usize);
        memory::pages::set_texture_test(texture_covers);
        memory::pages::textures_made(address, size);
        // Placed over memory the game may have filled already (a streamed image made into a texture after).
        crate::uploads::made(address, size);
    }
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

/// A resource at console address `address` (placed by the game).
pub fn placed(address: u64, d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, out: *mut *mut c_void) -> i32 {
    let (size, _) = allocation(d);
    let initial = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        return publish(Resource { desc: *d, address, size: d.Width, backing: Backing::Buffer, owned: false, layout: Arc::new(initial.0.into()), sharing: Sharing::Own }, out);
    }
    match placed_texture(address, size, d, layout, clear) {
        Ok((t, tracker, sharing)) => {
            let tracker = tracker.unwrap_or_else(|| Arc::new(initial.0.into()));
            publish(Resource { desc: *d, address, size, backing: Backing::Texture(t), owned: false, layout: tracker, sharing }, out)
        }
        Err(e) => {
            if !base::gpu::removed() {
                log::line(&format!("graphics: texture {}x{}x{} format {} at {address:#x} refused: {e}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0));
            }
            e.code().0
        }
    }
}

fn sharing_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TEXTURE_SHARING").map_or(true, |v| v != "0"))
}

/// Logs a count at 1, 2, 4, 8, ...: what it counts, and the latest case.
fn tally(count: &AtomicU64, what: &str, case: impl FnOnce() -> String) {
    let n = count.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        log::line(&format!("graphics: {n} textures {what} (latest: {})", case()));
    }
}

fn describe(d: &D3D12_RESOURCE_DESC1) -> String {
    format!("{}x{}x{} format {} mips {} flags {:#x} samples {}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels, d.Flags.0, d.SampleDesc.Count)
}

/// Logs (the first few of each kind) a texture made over console memory other textures alive already cover.
fn note_overlap(address: u64, size: u64, d: &D3D12_RESOURCE_DESC1, how: &str) {
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    if LOGGED.load(Ordering::Relaxed) >= 200 {
        return;
    }
    let others: Vec<String> = {
        let t = TEXTURES.lock();
        t.overlapping(address, size)
            .take(3)
            .filter_map(|(a, s, o)| of(o as *mut c_void).map(|r| format!("{} at {a:#x} ({s:#x} bytes)", describe(&r.desc))))
            .collect()
    };
    if others.is_empty() {
        return;
    }
    let key = format!("overlap {} {} {:#x} {how}", d.Format.0, d.Width, d.Flags.0);
    if log::once(&key, &format!("graphics: texture {} at {address:#x} ({size:#x} bytes) over {} -> {how}", describe(d), others.join("; "))) {
        LOGGED.fetch_add(1, Ordering::Relaxed);
    }
}

/// A placed texture's PC texture: the same one as a texture with the same description at the same address,
/// one placed in a target heap holding its console memory, else one of its own. With its layout tracker when
/// shared.
fn placed_texture(address: u64, size: u64, d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE) -> windows::core::Result<(ID3D12Resource, Option<Arc<AtomicI32>>, Sharing)> {
    static SAME: AtomicU64 = AtomicU64::new(0);
    static INSIDE: AtomicU64 = AtomicU64::new(0);
    static FRESH: AtomicU64 = AtomicU64::new(0);
    static OWN: AtomicU64 = AtomicU64::new(0);
    if !sharing_on() || address == 0 {
        return make_texture(d, layout, clear).map(|t| (t, None, Sharing::Own));
    }
    let same = {
        let t = TEXTURES.lock();
        t.at(address).and_then(|o| of(o as *mut c_void)).filter(|r| r.desc == *d && r.size == size).and_then(|r| r.texture().map(|t| (t.clone(), r.layout.clone())))
    };
    if let Some((t, tracker)) = same {
        tally(&SAME, "share the PC texture of one alike at the same address", || format!("{} at {address:#x}", describe(d)));
        note_overlap(address, size, d, "the same PC texture");
        return Ok((t, Some(tracker), Sharing::Same));
    }
    let flags = d.Flags.0;
    let target = flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0;
    let writable = flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0;
    if (target || writable) && d.SampleDesc.Count <= 1 {
        match in_target_heap(address, size, d, layout, clear, target) {
            Ok((t, heap, fresh)) => {
                if fresh {
                    tally(&FRESH, "placed in target heaps of their own", || format!("{} at {address:#x}", describe(d)));
                } else {
                    tally(&INSIDE, "placed inside another's target heap (aliasing it)", || format!("{} at {address:#x}, heap at {:#x}", describe(d), heap.base));
                    note_overlap(address, size, d, &format!("placed at {:#x} in the heap at {:#x}", address - heap.base, heap.base));
                }
                return Ok((t, None, Sharing::Heap(heap)));
            }
            Err((kind, why)) => {
                static REFUSED: AtomicU64 = AtomicU64::new(0);
                tally(&REFUSED, "of the target kinds with memory of their own", || format!("{} at {address:#x}: {why}", describe(d)));
                log::once(&format!("target heap {kind}"), &format!("graphics: a target texture ({}) at {address:#x} has memory of its own: {why}", describe(d)));
            }
        }
    }
    note_overlap(address, size, d, "memory of its own");
    tally(&OWN, "with memory of their own", || format!("{} at {address:#x}", describe(d)));
    make_texture(d, layout, clear).map(|t| (t, None, Sharing::Own))
}

/// A render target, depth or writable texture placed in a target heap: inside one already standing for its
/// console memory when it fits there, else in a new one of its own size. With the heap, and whether it is new.
fn in_target_heap(address: u64, size: u64, d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, targets: bool) -> Result<(ID3D12Resource, Arc<TargetHeap>, bool), (&'static str, String)> {
    let g = gpu().ok_or(("card", "no card".to_string()))?;
    let pc = pc_texture_desc(d);
    // SAFETY: a plain query.
    let info = unsafe { g.device.GetResourceAllocationInfo2(0, 1, &pc, None) };
    if info.SizeInBytes == u64::MAX || info.SizeInBytes == 0 {
        return Err(("size", "the driver gave no size for it".into()));
    }
    let (need, align) = (info.SizeInBytes, info.Alignment.max(64 << 10));
    if need > size {
        return Err(("larger", format!("its PC size {need:#x} passes its console size {size:#x}")));
    }
    let candidates: Vec<Arc<TargetHeap>> = {
        let mut heaps = TARGET_HEAPS.lock();
        let from = address.saturating_sub(LARGEST_HEAP.load(Ordering::Relaxed));
        let mut found = Vec::new();
        for (_, list) in heaps.range_mut(from..=address) {
            list.retain(|w| w.strong_count() > 0);
            found.extend(list.iter().filter_map(|w| w.upgrade()));
        }
        heaps.retain(|_, list| !list.is_empty());
        found
    };
    let clear = clear_for(&pc, clear);
    let place = |heap: &ID3D12Heap, offset: u64| -> Option<ID3D12Resource> {
        let mut out: Option<ID3D12Resource> = None;
        let first = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
        // SAFETY: a texture placed in a heap of ours.
        unsafe {
            if g.device.CreatePlacedResource2(heap, offset, &pc, first, clear.as_ref().map(|c| c as *const _), None, &mut out).is_err() {
                g.device.CreatePlacedResource2(heap, offset, &pc, D3D12_BARRIER_LAYOUT_COMMON, clear.as_ref().map(|c| c as *const _), None, &mut out).ok()?;
            }
        }
        out
    };
    for h in candidates {
        let offset = address - h.base;
        if h.targets == targets && offset % align == 0 && offset + need <= h.size
            && let Some(t) = place(&h.heap, offset)
        {
            return Ok((t, h, false));
        }
    }
    let heap_size = need.next_multiple_of(64 << 10);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: heap_size,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: align,
        Flags: if targets { D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES } else { D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES },
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: a plain heap.
    unsafe { g.device.CreateHeap(&desc, &mut heap) }.map_err(|e| ("heap", format!("its heap was refused: {e}")))?;
    let heap = heap.ok_or(("heap", "no heap".to_string()))?;
    let t = place(&heap, 0).ok_or(("placed", "it was refused in its own heap".to_string()))?;
    let h = Arc::new(TargetHeap { heap, base: address, size: heap_size, targets });
    HEAP_BYTES.fetch_add(heap_size, Ordering::Relaxed);
    HEAP_COUNT.fetch_add(1, Ordering::Relaxed);
    LARGEST_HEAP.fetch_max(heap_size, Ordering::Relaxed);
    TARGET_HEAPS.lock().entry(address).or_default().push(Arc::downgrade(&h));
    Ok((t, h, true))
}

/// The game's clear value for a PC target texture `pc`, in its PC format (None for others).
fn clear_for(pc: &D3D12_RESOURCE_DESC1, clear: *const D3D12_CLEAR_VALUE) -> Option<D3D12_CLEAR_VALUE> {
    let flags = pc.Flags.0;
    let targets = flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0;
    // SAFETY: the game's clear value, if any.
    unsafe { clear.as_ref() }.filter(|_| targets).map(|c| {
        let mut c = *c;
        c.Format = if flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 != 0 { formats::depth_target(pc.Format) } else { formats::view(c.Format, pc.Format) };
        c
    })
}

/// Textures sharing PC memory, for the frame rate line.
pub fn sharing() -> String {
    format!(
        ", {} sharing ({} MiB of console memory), {} target heaps ({} MiB)",
        SHARED_COUNT.load(Ordering::Relaxed),
        SHARED_BYTES.load(Ordering::Relaxed) >> 20,
        HEAP_COUNT.load(Ordering::Relaxed),
        HEAP_BYTES.load(Ordering::Relaxed) >> 20
    )
}

/// A committed resource: a buffer gets graphics memory of its own, a texture an address range of its own.
pub fn committed(d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, out: *mut *mut c_void) -> i32 {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        let Some(address) = memory::regions::commit(d.Width.max(1), "committed buffer") else { return E_OUTOFMEMORY };
        return publish(Resource { desc: *d, address, size: d.Width, backing: Backing::Buffer, owned: true, layout: Arc::new(0.into()), sharing: Sharing::Own }, out);
    }
    let texture = match make_texture(d, layout, clear) {
        Ok(t) => t,
        Err(e) => {
            log::line(&format!("graphics: committed texture {}x{}x{} format {} refused: {e}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0));
            return e.code().0;
        }
    };
    let (size, _) = allocation(d);
    let address = memory::pages::reserve(0, size, false);
    let layout = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    publish(Resource { desc: *d, address, size, backing: Backing::Texture(texture), owned: false, layout: Arc::new(layout.0.into()), sharing: Sharing::Own }, out)
}

fn resource<'a>(this: *mut Object<Resource>) -> Option<&'a mut Resource> {
    object::cast(this as *mut c_void, &KIND)
}

extern "system" fn map(this: *mut Object<Resource>, _subresource: u32, _range: *const D3D12_RANGE, out: *mut *mut c_void) -> i32 {
    guard("ID3D12Resource::Map", E_FAIL, || {
        let Some(r) = resource(this) else { return E_INVALIDARG };
        if !r.is_buffer() {
            crate::uploads::mapped(r);
        }
        let Some(cpu) = memory::pages::cpu_view(r.address, r.size).or_else(|| memory::resolve(r.address)) else {
            log::once(&format!("map {:#x}", r.address), &format!("graphics: Map of a resource at {:#x}: no CPU memory there", r.address));
            return E_FAIL;
        };
        // SAFETY: the caller's out pointer (none: the game only wanted the memory made ready).
        if let Some(o) = unsafe { out.as_mut() } {
            *o = cpu as *mut c_void;
        }
        0
    })
}

extern "system" fn unmap(_this: *mut Object<Resource>, _subresource: u32, _range: *const D3D12_RANGE) {}

extern "system" fn get_desc(this: *mut Object<Resource>, out: *mut D3D12_RESOURCE_DESC) {
    guard("ID3D12Resource::GetDesc", (), || {
        // SAFETY: the caller's out pointer.
        if let (Some(r), Some(o)) = (resource(this), unsafe { out.as_mut() }) {
            *o = desc0(&r.desc);
        }
    })
}

extern "system" fn get_placement_desc(out: *mut D3D12_RESOURCE_DESC, this: *mut Object<Resource>) -> *mut D3D12_RESOURCE_DESC {
    get_desc(this, out);
    out
}

extern "system" fn get_gpu_virtual_address(this: *mut Object<Resource>) -> u64 {
    guard("ID3D12Resource::GetGPUVirtualAddress", 0, || resource(this).map_or(0, |r| r.address))
}

extern "system" fn get_heap_properties(this: *mut Object<Resource>, properties: *mut D3D12_HEAP_PROPERTIES, flags: *mut D3D12_HEAP_FLAGS) -> i32 {
    guard("ID3D12Resource::GetHeapProperties", E_FAIL, || {
        let Some(r) = resource(this) else { return E_INVALIDARG };
        // SAFETY: the caller's out pointers.
        unsafe {
            if let Some(p) = properties.as_mut() {
                *p = D3D12_HEAP_PROPERTIES { Type: if r.is_buffer() { D3D12_HEAP_TYPE_UPLOAD } else { D3D12_HEAP_TYPE_DEFAULT }, ..Default::default() };
            }
            if let Some(f) = flags.as_mut() {
                *f = D3D12_HEAP_FLAG_NONE;
            }
        }
        0
    })
}

extern "system" fn get_validation_flags(_this: *mut Object<Resource>) -> u32 {
    0
}

extern "system" fn set_validation_flags(_this: *mut Object<Resource>, _flags: u32) {}

extern "system" fn write_to_subresource(this: *mut Object<Resource>, subresource: u32, b: *const D3D12_BOX, data: *const c_void, row: u32, slice: u32) -> i32 {
    guard("ID3D12Resource::WriteToSubresource", E_FAIL, || {
        let Some(t) = resource(this).and_then(|r| r.texture().cloned()) else { return E_INVALIDARG };
        log::once("write to subresource", "graphics: WriteToSubresource (CPU writes into a PC texture)");
        // SAFETY: the game's data for its box; PC textures are made in default heaps, which refuse this.
        unsafe { t.WriteToSubresource(subresource, (!b.is_null()).then_some(b), data, row, slice) }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn read_from_subresource(_this: *mut Object<Resource>, _data: *mut c_void, _row: u32, _slice: u32, _subresource: u32, _b: *const D3D12_BOX) -> i32 {
    log::once("read from subresource", "graphics: ReadFromSubresource refused");
    E_FAIL
}

/// A console heap: a region of graphics memory.
pub struct Heap {
    pub desc: D3D12_HEAP_DESC,
    pub address: u64,
}

impl Drop for Heap {
    fn drop(&mut self) {
        memory::regions::release(self.address);
    }
}

extern "system" fn heap_get_desc(this: *mut Object<Heap>, out: *mut D3D12_HEAP_DESC) {
    guard("ID3D12Heap::GetDesc", (), || {
        // SAFETY: the caller's out pointer.
        if let (Some(h), Some(o)) = (object::cast::<Heap>(this as *mut c_void, &HEAP_KIND), unsafe { out.as_mut() }) {
            *o = h.desc;
        }
    })
}

/// `ID3D12Device::CreateHeap`.
pub fn create_heap(desc: *const D3D12_HEAP_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let Some(d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    let Some(address) = memory::regions::commit(d.SizeInBytes, "console heap") else { return E_OUTOFMEMORY };
    let ours = methods!(D3D12Heap { GetDesc => heap_get_desc });
    let h = object::new(&HEAP_KIND, &ours, Heap { desc: *d, address });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(h, out) }
}

/// `ID3D12Device::CreatePlacedResource`: at the heap's address plus `offset`.
pub fn create_placed(heap: *mut c_void, offset: u64, d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, out: *mut *mut c_void) -> i32 {
    let Some(h) = object::cast::<Heap>(heap, &HEAP_KIND) else { return E_INVALIDARG };
    placed(h.address + offset, d, layout, clear, out)
}

/// The console description as `D3D12_RESOURCE_DESC1` from the older form.
pub fn upgrade(d: *const D3D12_RESOURCE_DESC) -> Option<D3D12_RESOURCE_DESC1> {
    // SAFETY: the game's description.
    unsafe { d.as_ref() }.map(desc1)
}

/// The layout a legacy initial state stands for.
pub fn layout_of(state: D3D12_RESOURCE_STATES) -> D3D12_BARRIER_LAYOUT {
    match state {
        D3D12_RESOURCE_STATE_RENDER_TARGET => D3D12_BARRIER_LAYOUT_RENDER_TARGET,
        D3D12_RESOURCE_STATE_DEPTH_WRITE => D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
        D3D12_RESOURCE_STATE_DEPTH_READ => D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_READ,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS => D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COPY_DEST => D3D12_BARRIER_LAYOUT_COPY_DEST,
        D3D12_RESOURCE_STATE_COPY_SOURCE => D3D12_BARRIER_LAYOUT_COPY_SOURCE,
        _ => D3D12_BARRIER_LAYOUT_COMMON,
    }
}
