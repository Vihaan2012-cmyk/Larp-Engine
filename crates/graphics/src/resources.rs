//! Resources and heaps. A buffer is console memory: its address range, which the GPU reaches through the memory
//! windows and the CPU through the address itself (`Map` gives the address). A texture is a PC texture in the
//! PC's own layout; the console address the game placed it at (or one we give a committed texture) is kept in
//! `table`, so data the game writes there (DirectStorage, copies) can be brought into the texture.
//!
//! A console heap is a region of graphics memory; resources placed in it sit at the region's address plus
//! their offset.

use std::collections::BTreeMap;
use std::ffi::c_void;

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
    /// A texture's layout as the game's barriers last left it (recorded order).
    pub layout: std::sync::atomic::AtomicI32,
}

impl Drop for Resource {
    fn drop(&mut self) {
        if let Backing::Texture(_) = self.backing {
            let mut t = TEXTURES.lock();
            if t.get(&self.address).is_some_and(|&(_, o)| o == self as *const Resource as usize - 16) {
                t.remove(&self.address);
            }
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

/// Textures by console address: (size, resource object), for data written to their memory.
static TEXTURES: Lock<BTreeMap<u64, (u64, usize)>> = Lock::new(BTreeMap::new());

/// The texture objects whose console memory overlaps `[address, address + size)`, each with a reference taken
/// for the caller (given back with `object::release_ref`).
pub fn textures_held(address: u64, size: u64) -> Vec<usize> {
    let t = TEXTURES.lock();
    let found: Vec<usize> = t.range(..address.saturating_add(size)).filter(|(a, (s, _))| **a + *s > address).map(|(_, &(_, o))| o).collect();
    for &o in &found {
        object::retain(o as *mut c_void);
    }
    found
}

/// Runs `f` on each texture whose console memory overlaps `[address, address + size)` (they stay alive
/// meanwhile: a texture's release waits).
pub fn with_textures_in(address: u64, size: u64, mut f: impl FnMut(&Resource)) {
    let t = TEXTURES.lock();
    for (_, &(_, o)) in t.range(..address.saturating_add(size)).filter(|(a, (s, _))| **a + *s > address) {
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
    let flags = pc.Flags.0;
    let targets = flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0;
    // SAFETY: the game's clear value, if any.
    let clear = unsafe { clear.as_ref() }.filter(|_| targets).map(|c| {
        let mut c = *c;
        c.Format = if flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 != 0 { formats::depth_target(pc.Format) } else { formats::view(c.Format, pc.Format) };
        c
    });
    let layout = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: a plain committed texture.
    unsafe {
        let made = g.device.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &pc, layout, clear.as_ref().map(|c| c as *const _), None, None, &mut out);
        if made.is_err() {
            // The game's layout may not suit the PC texture (a console-only layout): start in COMMON.
            g.device.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &pc, D3D12_BARRIER_LAYOUT_COMMON, clear.as_ref().map(|c| c as *const _), None, None, &mut out)?;
        }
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

fn publish(r: Resource, out: *mut *mut c_void) -> i32 {
    let texture = !r.is_buffer();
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
    let o = object::new(&KIND, &ours, r);
    if texture && address != 0 {
        TEXTURES.lock().insert(address, (size, o as usize));
    }
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

/// A resource at console address `address` (placed by the game).
pub fn placed(address: u64, d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, out: *mut *mut c_void) -> i32 {
    let (size, _) = allocation(d);
    let backing = if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        Backing::Buffer
    } else {
        match make_texture(d, layout, clear) {
            Ok(t) => Backing::Texture(t),
            Err(e) => {
                if !base::gpu::removed() {
                    log::line(&format!("graphics: texture {}x{}x{} format {} at {address:#x} refused: {e}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0));
                }
                return e.code().0;
            }
        }
    };
    let layout = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    publish(Resource { desc: *d, address, size: if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER { d.Width } else { size }, backing, owned: false, layout: layout.0.into() }, out)
}

/// A committed resource: a buffer gets graphics memory of its own, a texture an address range of its own.
pub fn committed(d: &D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, out: *mut *mut c_void) -> i32 {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        let Some(address) = memory::regions::commit(d.Width.max(1), "committed buffer") else { return E_OUTOFMEMORY };
        return publish(Resource { desc: *d, address, size: d.Width, backing: Backing::Buffer, owned: true, layout: 0.into() }, out);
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
    publish(Resource { desc: *d, address, size, backing: Backing::Texture(texture), owned: false, layout: layout.0.into() }, out)
}

fn resource<'a>(this: *mut Object<Resource>) -> Option<&'a mut Resource> {
    object::cast(this as *mut c_void, &KIND)
}

extern "system" fn map(this: *mut Object<Resource>, _subresource: u32, _range: *const D3D12_RANGE, out: *mut *mut c_void) -> i32 {
    guard("ID3D12Resource::Map", E_FAIL, || {
        let Some(r) = resource(this) else { return E_INVALIDARG };
        if !r.is_buffer() {
            log::once("map texture", "graphics: Map of a texture (its console memory is given; the PC texture does not see CPU writes)");
        }
        let Some(cpu) = memory::resolve(r.address) else {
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
