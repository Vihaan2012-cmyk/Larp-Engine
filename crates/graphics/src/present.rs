//! Presenting: a flip-model DXGI swap chain on the game's window, made on the first `PresentX` at the size and
//! format of the game's first plane (DXGI stretches it to the window). Each present copies the plane into the
//! back buffer and presents. Frame events (`WaitFrameEventX`) are paced on the swap chain's waitable object, or
//! a 60 Hz clock before there is one.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use base::sync::Lock;
use base::{guard, log};

use crate::object::{Object, E_FAIL, E_INVALIDARG};
use crate::queue::{self, Queue};
use crate::resources;

struct Chain {
    swap: IDXGISwapChain3,
    /// The copy into the back buffer: lists reused round a ring of three, each free again past its fence value.
    ring: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList7, u64)>,
    fence: ID3D12Fence,
    value: u64,
    slot: usize,
    size: (u32, u32),
    format: DXGI_FORMAT,
    queue: usize,
    /// Per ring slot: an upload buffer (mapped) holding the overlay picture that slot's copy shows.
    uploads: Vec<Option<(ID3D12Resource, *mut u8, usize)>>,
}

/// A picture shown in place of the game's frame (a playing full-screen movie: see `set_overlay`).
pub trait Picture: Send + Sync {
    fn size(&self) -> (u32, u32);
    /// RGBA8 rows of `width * 4` bytes.
    fn rgba(&self) -> &[u8];
    /// The picture's own buffer address, to tell a new picture from one already uploaded.
    fn id(&self) -> usize {
        self.rgba().as_ptr() as usize
    }
}

static OVERLAY: std::sync::OnceLock<fn() -> Option<std::sync::Arc<dyn Picture>>> = std::sync::OnceLock::new();

/// Gives the presenter a source of pictures to show over the game's frame while one is there.
pub fn set_overlay(source: fn() -> Option<std::sync::Arc<dyn Picture>>) {
    let _ = OVERLAY.set(source);
}

// SAFETY: DXGI objects are used under the lock only.
unsafe impl Send for Chain {}

static CHAIN: Lock<Option<Chain>> = Lock::new(None);

/// `D3D12XBOX_PRESENT_PLANE_PARAMETERS`.
#[repr(C)]
pub struct Plane {
    token: u64,
    count: u32,
    resources: *const *mut c_void,
    source: *const c_void,
    placement: *const c_void,
    color_space: u32,
    filter: u32,
    extended_count: u32,
    extended: *const c_void,
    flags: u32,
}

fn swap_format(f: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match f {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB | DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB | DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

fn make(q: &Queue, size: (u32, u32), format: DXGI_FORMAT) -> windows::core::Result<Chain> {
    let hwnd = base::window::get();
    if hwnd == 0 {
        return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_HANDLE));
    }
    // SAFETY: plain DXGI calls on the game's window and our queue.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
            ..Default::default()
        };
        let swap = factory.CreateSwapChainForHwnd(&q.pc, HWND(hwnd as *mut c_void), &desc, None, None)?;
        let _ = factory.MakeWindowAssociation(HWND(hwnd as *mut c_void), DXGI_MWA_NO_ALT_ENTER);
        let swap: IDXGISwapChain3 = swap.cast()?;
        log::line(&format!("present: swap chain {}x{} format {} on window {hwnd:#x}", size.0, size.1, format.0));
        let g = base::gpu::gpu().ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        let mut ring = Vec::new();
        for _ in 0..3 {
            let a: ID3D12CommandAllocator = g.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let l: ID3D12GraphicsCommandList7 = g.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)?;
            l.Close()?;
            ring.push((a, l, 0));
        }
        let fence: ID3D12Fence = g.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        Ok(Chain { swap, ring, fence, value: 0, slot: 0, size, format, queue: q as *const Queue as usize, uploads: vec![None, None, None] })
    }
}

fn present(q: &Queue, planes: &[Plane]) -> i32 {
    let Some(plane) = planes.first() else { return E_INVALIDARG };
    if planes.len() > 1 {
        log::once(&format!("present planes {}", planes.len()), &format!("present: {} planes given; only the first is shown", planes.len()));
    }
    if plane.resources.is_null() || plane.count == 0 {
        return E_INVALIDARG;
    }
    // SAFETY: the game's first resource of the plane.
    let first = unsafe { *plane.resources };
    let Some((texture, layout)) = resources::of(first).and_then(|r| r.texture().cloned().map(|t| (t, r.layout()))) else {
        log::once("present buffer", "present: the plane is not a texture of ours");
        return E_INVALIDARG;
    };
    // The plane as the game left it: read from COPY_SOURCE, then put back.
    let layout = if layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { layout };
    // SAFETY: a plain query on our texture.
    let d = unsafe { texture.GetDesc() };
    let Some(format) = swap_format(d.Format) else {
        log::once(&format!("present format {}", d.Format.0), &format!("present: plane format {} cannot be shown", d.Format.0));
        return E_FAIL;
    };
    let size = (d.Width as u32, d.Height);
    let mut chain = CHAIN.lock();
    if chain.as_ref().is_none_or(|c| c.size != size || c.format != format || c.queue != q as *const Queue as usize) {
        *chain = None;
        match make(q, size, format) {
            Ok(c) => *chain = Some(c),
            Err(e) => {
                log::once("swap chain", &format!("present: no swap chain: {e}"));
                return E_FAIL;
            }
        }
    }
    let Some(c) = chain.as_mut() else { return E_FAIL };
    // SAFETY: a copy from the game's plane into our back buffer on a list of our own, then the present.
    unsafe {
        let back = match c.swap.GetBuffer::<ID3D12Resource>(c.swap.GetCurrentBackBufferIndex()) {
            Ok(b) => b,
            Err(e) => {
                log::once("present back buffer", &format!("present: no back buffer: {e}"));
                return E_FAIL;
            }
        };
        let (allocator, list, used) = c.ring[c.slot].clone();
        if c.fence.GetCompletedValue() < used {
            let Ok(event) = windows::Win32::System::Threading::CreateEventW(None, false, false, None) else { return E_FAIL };
            if c.fence.SetEventOnCompletion(used, event).is_ok() {
                windows::Win32::System::Threading::WaitForSingleObject(event, 1000);
            }
            let _ = windows::Win32::Foundation::CloseHandle(event);
        }
        if let Err(e) = allocator.Reset().and_then(|_| list.Reset(&allocator, None)) {
            log::once("present reset", &format!("present: the copy list could not be reset: {e}"));
            return E_FAIL;
        }
        // NO_ACCESS goes with SYNC_NONE (D3D12 refuses the list otherwise: it would not close).
        let sync = |access: D3D12_BARRIER_ACCESS| if access == D3D12_BARRIER_ACCESS_NO_ACCESS { D3D12_BARRIER_SYNC_NONE } else { D3D12_BARRIER_SYNC_ALL };
        let barrier = |t: &ID3D12Resource, before, after, access_before: D3D12_BARRIER_ACCESS, access_after: D3D12_BARRIER_ACCESS| D3D12_TEXTURE_BARRIER {
            SyncBefore: sync(access_before),
            SyncAfter: sync(access_after),
            AccessBefore: access_before,
            AccessAfter: access_after,
            LayoutBefore: before,
            LayoutAfter: after,
            pResource: std::mem::ManuallyDrop::new(Some(t.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: 0xFFFF_FFFF, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let to = [
            barrier(&back, D3D12_BARRIER_LAYOUT_PRESENT, D3D12_BARRIER_LAYOUT_COPY_DEST, D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_ACCESS_COPY_DEST),
            barrier(&texture, layout, D3D12_BARRIER_LAYOUT_COPY_SOURCE, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_ACCESS_COPY_SOURCE),
        ];
        list.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 2, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: to.as_ptr() } }]);
        let dst = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(back.clone())), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, ..Default::default() };
        let src = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(texture.clone())), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, ..Default::default() };
        let overlay = OVERLAY.get().and_then(|f| f()).filter(|p| p.size() == size);
        match overlay.and_then(|p| upload(c, &p)) {
            Some(from) => {
                log::once("present overlay", "present: showing the playing movie's picture");
                list.CopyTextureRegion(&dst, 0, 0, 0, &from, None)
            }
            None => list.CopyTextureRegion(&dst, 0, 0, 0, &src, None),
        }
        let shot = shot::wanted().then(|| shot::copy(&list, &texture)).flatten();
        let mut extra = Vec::new();
        if shot.is_some() {
            let mut saved = resources::of(first).map(|r| crate::inspect::report(r)).unwrap_or_default();
            if crate::inspect::on() {
                saved.extend(crate::uploads::mapped_alpha());
            }
            for (address, held) in saved {
                let t = &held.texture;
                let was = if held.layout == D3D12_BARRIER_LAYOUT_UNDEFINED { D3D12_BARRIER_LAYOUT_COMMON } else { held.layout };
                let there = [barrier(t, was, D3D12_BARRIER_LAYOUT_COPY_SOURCE, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_ACCESS_COPY_SOURCE)];
                list.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: there.as_ptr() } }]);
                if let Some(s) = shot::copy(&list, t) {
                    extra.push((address, s));
                }
                let back = [barrier(t, D3D12_BARRIER_LAYOUT_COPY_SOURCE, was, D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_ACCESS_COMMON)];
                list.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: back.as_ptr() } }]);
            }
        }
        let from = [
            barrier(&back, D3D12_BARRIER_LAYOUT_COPY_DEST, D3D12_BARRIER_LAYOUT_PRESENT, D3D12_BARRIER_ACCESS_COPY_DEST, D3D12_BARRIER_ACCESS_NO_ACCESS),
            barrier(&texture, D3D12_BARRIER_LAYOUT_COPY_SOURCE, layout, D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_ACCESS_COMMON),
        ];
        list.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 2, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: from.as_ptr() } }]);
        if let Err(e) = list.Close() {
            log::once("present close", &format!("present: the copy list did not close: {e}"));
            return E_FAIL;
        }
        let Ok(l) = list.cast::<ID3D12CommandList>() else { return E_FAIL };
        q.pc.ExecuteCommandLists(&[Some(l)]);
        c.value += 1;
        let _ = q.pc.Signal(&c.fence, c.value);
        c.ring[c.slot].2 = c.value;
        if let Some(s) = shot {
            s.save(&c.fence, c.value, "");
        }
        for (address, s) in extra {
            s.save(&c.fence, c.value, &format!("-{address:x}"));
        }
        c.slot = (c.slot + 1) % c.ring.len();
        let hr = c.swap.Present(0, DXGI_PRESENT_ALLOW_TEARING);
        if hr.is_err() {
            log::once(&format!("present {:#x}", hr.0), &format!("present: {hr:?}"));
        }
    }
    0
}

/// Puts `picture` into the current ring slot's upload buffer, in the swap chain's channel order; the copy source.
fn upload(c: &mut Chain, picture: &std::sync::Arc<dyn Picture>) -> Option<D3D12_TEXTURE_COPY_LOCATION> {
    let (width, height) = picture.size();
    let pitch = width as u64 * 4;
    if pitch % 256 != 0 || !(c.format == DXGI_FORMAT_R8G8B8A8_UNORM || c.format == DXGI_FORMAT_B8G8R8A8_UNORM) {
        return None;
    }
    let bytes = pitch * height as u64;
    let rgba = picture.rgba();
    if (rgba.len() as u64) < bytes {
        return None;
    }
    if c.uploads[c.slot].is_none() {
        let g = base::gpu::gpu()?;
        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a plain upload buffer of our own, mapped for its whole life.
        unsafe {
            g.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer).ok()?;
            let buffer = buffer?;
            let mut at = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut at)).ok()?;
            c.uploads[c.slot] = Some((buffer, at as *mut u8, 0));
        }
    }
    let (buffer, at, held) = c.uploads[c.slot].clone()?;
    // SAFETY: the mapped buffer holds `bytes`; the GPU is done with this slot (its fence was waited for).
    let out = unsafe { std::slice::from_raw_parts_mut(at, bytes as usize) };
    if held != picture.id() {
        if c.format == DXGI_FORMAT_B8G8R8A8_UNORM {
            for (o, i) in out.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                o.copy_from_slice(&[i[2], i[1], i[0], i[3]]);
            }
        } else {
            out.copy_from_slice(&rgba[..bytes as usize]);
        }
    }
    if let Some(u) = c.uploads[c.slot].as_mut() {
        u.2 = picture.id();
    }
    Some(D3D12_TEXTURE_COPY_LOCATION {
        pResource: std::mem::ManuallyDrop::new(Some(buffer)),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: c.format, Width: width, Height: height, Depth: 1, RowPitch: pitch as u32 },
            },
        },
    })
}

pub extern "system" fn present_x(this: *mut Object<Queue>, count: u32, planes: *const Plane, _parameters: *const c_void) -> i32 {
    guard("ID3D12CommandQueue::PresentX", E_FAIL, || {
        let Some(q) = queue::of(this as *mut c_void) else { return E_INVALIDARG };
        if planes.is_null() || count == 0 || count > 4 {
            return E_INVALIDARG;
        }
        count_frame();
        log::once("present caller", &format!("present: first frame from {}", base::place::here(12)));
        // SAFETY: the game's planes.
        present(q, unsafe { std::slice::from_raw_parts(planes, count as usize) })
    })
}

static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Frames presented since the last call.
pub fn frames_since_mark() -> u32 {
    FRAMES.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// Logs the frame rate every 5 s of presents.
fn count_frame() {
    static SINCE: base::sync::Lock<Option<(Instant, u32)>> = base::sync::Lock::new(None);
    FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut s = SINCE.lock();
    let (start, n) = s.get_or_insert((Instant::now(), 0));
    *n += 1;
    let took = start.elapsed();
    if took >= Duration::from_secs(5) {
        let fps = *n as f64 / took.as_secs_f64();
        log::line(&format!("present: {} frames in {:.1} s ({:.1} fps){}", n, took.as_secs_f64(), fps, video_memory()));
        // A crawl: where every thread is gets logged (`larp::hang`), once a while.
        static DUMPED: base::sync::Lock<Option<Instant>> = base::sync::Lock::new(None);
        let mut dumped = DUMPED.lock();
        if fps < 3.0 && dumped.is_none_or(|at| at.elapsed() >= Duration::from_secs(20)) {
            *dumped = Some(Instant::now());
            let _ = std::fs::write(log::beside("larp-threads.request"), b"");
        }
        *s = Some((Instant::now(), 0));
    }
}

/// The console's frame clock: frame events come every interval from a fixed origin (60 Hz unless the game sets
/// another interval), each kind of event counted by the last one a wait returned.
struct Clock {
    origin: Instant,
    interval: Duration,
    seen: [u64; 8],
}

static CLOCK: Lock<Option<Clock>> = Lock::new(None);

fn with_clock<R>(f: impl FnOnce(&mut Clock) -> R) -> R {
    f(CLOCK.lock().get_or_insert_with(|| Clock { origin: Instant::now(), interval: Duration::from_micros(16_667), seen: [0; 8] }))
}

/// Whether frames are paced at all: uncapped (frame events come as fast as the game asks) unless `LARP_FPS_CAP`
/// gives a rate (`LARP_FPS_CAP=game` keeps the interval the game asks for).
fn capped() -> bool {
    static CAP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| match std::env::var("LARP_FPS_CAP") {
        Ok(v) if v == "game" => true,
        Ok(v) => match v.parse::<u32>() {
            Ok(fps) if fps > 0 => {
                with_clock(|c| c.interval = Duration::from_micros(1_000_000 / fps as u64));
                FIXED.store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            _ => false,
        },
        Err(_) => false,
    })
}

/// A rate from `LARP_FPS_CAP`: the game's own interval does not replace it.
static FIXED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `SetFrameIntervalX`: frame events every `micros`.
pub fn set_interval(micros: u32) {
    if (1_000..=1_000_000).contains(&micros) && !FIXED.load(std::sync::atomic::Ordering::Relaxed) {
        with_clock(|c| c.interval = Duration::from_micros(micros as u64));
    }
}

/// `WaitFrameEventX`: returns at the next frame event of `kind` this waiter has not seen (at once when one passed
/// since the last wait: a late frame does not wait a whole interval more); false when `timeout_ms` ran out first.
pub fn wait_frame(kind: u32, timeout_ms: u32) -> bool {
    if !capped() {
        return true;
    }
    let k = (kind as usize).min(7);
    let (due, n) = with_clock(|c| {
        let now = c.origin.elapsed();
        let current = (now.as_nanos() / c.interval.as_nanos().max(1)) as u64;
        if current > c.seen[k] {
            c.seen[k] = current;
            return (None, current);
        }
        let next = c.seen[k] + 1;
        (Some(c.origin + c.interval * next as u32), next)
    });
    let Some(due) = due else { return true };
    let now = Instant::now();
    let wait = due.saturating_duration_since(now);
    if timeout_ms != u32::MAX && wait > Duration::from_millis(timeout_ms as u64) {
        std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        return false;
    }
    std::thread::sleep(wait);
    with_clock(|c| c.seen[k] = c.seen[k].max(n));
    true
}

/// Frames saved beside the game as `larp-shot-<frame>.bmp`, as the game drew them (see `wanted`).
mod shot {
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use base::{gpu::gpu, log};

    static FRAME: AtomicU32 = AtomicU32::new(0);

    /// Whether this frame is saved: every `LARP_SHOT`-th, or once whenever `larp-shot.request` appears beside
    /// the game (looked for every 64 frames; taken away when served).
    pub fn wanted() -> bool {
        let every = std::env::var("LARP_SHOT").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let n = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        if every != 0 && n % every == 0 {
            return true;
        }
        n % 64 == 0 && std::fs::remove_file(base::log::beside("larp-shot.request")).is_ok()
    }

    pub struct Shot {
        buffer: ID3D12Resource,
        footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    }

    /// Records a copy of `texture` into a readback buffer.
    pub fn copy(list: &ID3D12GraphicsCommandList7, texture: &ID3D12Resource) -> Option<Shot> {
        let d = &gpu()?.device;
        // SAFETY: plain D3D12 queries and creation, then a copy on the caller's open list.
        unsafe {
            let desc = texture.GetDesc();
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut total = 0u64;
            d.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total));
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut b = memory::regions::buffer_desc(total);
            b.Flags = D3D12_RESOURCE_FLAG_NONE;
            let mut buffer: Option<ID3D12Resource> = None;
            d.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &b, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer).ok()?;
            let buffer = buffer?;
            let dst = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint } };
            let src = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(texture.clone())), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, ..Default::default() };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            Some(Shot { buffer, footprint, format: desc.Format })
        }
    }

    impl Shot {
        /// Once `fence` reaches `value`: the pixels as a 32-bit BMP (8-bit RGBA and BGRA planes).
        pub fn save(self, fence: &ID3D12Fence, value: u64, suffix: &str) {
            let n = FRAME.load(Ordering::Relaxed);
            // SAFETY: waits for our copy, then reads our mapped readback buffer.
            unsafe {
                if let Ok(e) = CreateEventW(None, false, false, None) {
                    if fence.SetEventOnCompletion(value, e).is_ok() {
                        WaitForSingleObject(e, 5000);
                    }
                    let _ = windows::Win32::Foundation::CloseHandle(e);
                }
                let mut p = std::ptr::null_mut();
                if self.buffer.Map(0, None, Some(&mut p)).is_err() {
                    return;
                }
                let f = self.footprint.Footprint;
                let (w, h, pitch) = (f.Width as usize, f.Height as usize, f.RowPitch as usize);
                let bgra = matches!(self.format.0, 87 | 90 | 91);
                let mut out = Vec::with_capacity(54 + w * h * 4);
                let size = (54 + w * h * 4) as u32;
                out.extend_from_slice(b"BM");
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
                out.extend_from_slice(&(w as i32).to_le_bytes());
                out.extend_from_slice(&(-(h as i32)).to_le_bytes());
                out.extend_from_slice(&[1, 0, 32, 0, 0, 0, 0, 0]);
                out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
                out.extend_from_slice(&[0u8; 16]);
                let single = matches!(self.format.0, 61 | 62 | 63 | 64 | 65);
                for y in 0..h {
                    if single {
                        let row = std::slice::from_raw_parts((p as *const u8).add(y * pitch), w);
                        for &v in row {
                            out.extend_from_slice(&[v, v, v, 255]);
                        }
                        continue;
                    }
                    let row = std::slice::from_raw_parts((p as *const u8).add(y * pitch), w * 4);
                    for px in row.chunks_exact(4) {
                        if bgra {
                            out.extend_from_slice(px);
                        } else {
                            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                        }
                    }
                }
                self.buffer.Unmap(0, None);
                let path = base::log::beside(&format!("larp-shot-{n}{suffix}.bmp"));
                match std::fs::write(&path, &out) {
                    Ok(()) => log::line(&format!("present: frame {n} saved to {} (format {})", path.display(), self.format.0)),
                    Err(e) => log::line(&format!("present: frame {n} not saved: {e}")),
                }
            }
        }
    }
}

/// The adapter's local memory in use against its budget, and the textures' share, for the frame rate line.
fn video_memory() -> String {
    let Some((usage, budget)) = base::gpu::video_memory() else { return String::new() };
    let (each, covered, count) = crate::resources::texture_memory();
    format!(
        ", video memory {} of {} MiB, textures {} MiB ({} MiB of console memory, {count} places){}; {}",
        usage >> 20,
        budget >> 20,
        each >> 20,
        covered >> 20,
        crate::resources::sharing(),
        memory::pages::summary()
    ) + &format!("; {}; {}", crate::queue::summary(), crate::uploads::summary())
}
