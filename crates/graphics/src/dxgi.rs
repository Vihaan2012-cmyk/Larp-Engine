//! The console's DXGI objects, reached from the device (`QueryInterface` for `IDXGIDevice`): the device, its
//! adapter and the adapter's output, each answering with the PC's own adapter and the output the game's window
//! is on. The game uses the output for its frame interval and display modes.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const DEVICE: Kind = Kind { interface: "IDXGIDevice2", table: "DXGIDevice2", slots: tables::DXGI_DEVICE2 };
pub const ADAPTER: Kind = Kind { interface: "IDXGIAdapter2", table: "DXGIAdapter2", slots: tables::DXGI_ADAPTER2 };
pub const OUTPUT: Kind = Kind { interface: "IDXGIOutput", table: "DXGIOutput", slots: tables::DXGI_OUTPUT };

/// `IDXGIObject`'s field (`m_pPrivateData`), then `IDXGIDevice`'s (`m_pDevice`).
#[repr(C)]
pub struct Device {
    private_data: usize,
    device: *mut c_void,
}

#[repr(C)]
pub struct Adapter {
    private_data: usize,
}

#[repr(C)]
pub struct Output {
    private_data: usize,
    pc: Option<IDXGIOutput>,
}

/// The output the game shows on: the PC adapter's first.
fn pc_output() -> Option<IDXGIOutput> {
    // SAFETY: a plain DXGI call.
    unsafe { gpu()?.adapter.EnumOutputs(0).ok() }
}

fn adapter_object() -> *mut c_void {
    static A: OnceLock<usize> = OnceLock::new();
    *A.get_or_init(|| {
        let ours = methods!(DXGIAdapter2 {
            GetParent => get_parent,
            EnumOutputs => enum_outputs,
            GetDesc => adapter_get_desc,
            GetDesc1 => adapter_get_desc1,
        });
        object::new(&ADAPTER, &ours, Adapter { private_data: 0 }) as usize
    }) as *mut c_void
}

fn output_object() -> *mut c_void {
    static O: OnceLock<usize> = OnceLock::new();
    *O.get_or_init(|| {
        let ours = methods!(DXGIOutput {
            GetParent => get_parent,
            GetDesc => output_get_desc,
            GetDisplayModeList => get_display_mode_list,
            FindClosestMatchingMode => find_closest_matching_mode,
            WaitForVBlank => wait_for_vblank,
            GetFrameStatistics => get_frame_statistics,
            GetRefreshRate => get_refresh_rate,
            GetAspectRatio => get_aspect_ratio,
            GetDisplayModeListX => get_display_mode_list_x,
        });
        object::new(&OUTPUT, &ours, Output { private_data: 0, pc: pc_output() }) as usize
    }) as *mut c_void
}

/// The console DXGI device over the game's console device (made once).
pub fn device(d3d: *mut c_void) -> *mut c_void {
    static D: OnceLock<usize> = OnceLock::new();
    *D.get_or_init(|| {
        let ours = methods!(DXGIDevice2 {
            GetParent => get_parent,
            GetAdapter => get_adapter,
            SetGPUThreadPriority => set_gpu_thread_priority,
            GetGPUThreadPriority => get_gpu_thread_priority,
            SetMaximumFrameLatency => set_maximum_frame_latency,
            GetMaximumFrameLatency => get_maximum_frame_latency,
        });
        log::line("graphics: DXGI device, adapter and output");
        object::new(&DEVICE, &ours, Device { private_data: 0, device: d3d }) as usize
    }) as *mut c_void
}

extern "system" fn get_adapter(_this: *mut Object<Device>, out: *mut *mut c_void) -> i32 {
    guard("IDXGIDevice::GetAdapter", E_FAIL, || {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let a = adapter_object();
        object::retain(a);
        // SAFETY: the caller's out pointer.
        unsafe { *out = a };
        0
    })
}

extern "system" fn enum_outputs(_this: *mut Object<Adapter>, index: u32, out: *mut *mut c_void) -> i32 {
    guard("IDXGIAdapter::EnumOutputs", E_FAIL, || {
        if out.is_null() {
            return E_INVALIDARG;
        }
        if index > 0 {
            // SAFETY: the caller's out pointer.
            unsafe { *out = std::ptr::null_mut() };
            return DXGI_ERROR_NOT_FOUND.0;
        }
        let o = output_object();
        object::retain(o);
        // SAFETY: the caller's out pointer.
        unsafe { *out = o };
        0
    })
}

extern "system" fn adapter_get_desc1(_this: *mut Object<Adapter>, out: *mut DXGI_ADAPTER_DESC1) -> i32 {
    guard("IDXGIAdapter::GetDesc1", E_FAIL, || {
        let Some(g) = gpu() else { return E_FAIL };
        let Ok(a) = g.adapter.cast::<IDXGIAdapter1>() else { return E_FAIL };
        // SAFETY: a plain query and the caller's out pointer.
        match (unsafe { a.GetDesc1() }, unsafe { out.as_mut() }) {
            (Ok(d), Some(o)) => {
                *o = d;
                0
            }
            (Err(e), _) => e.code().0,
            _ => E_INVALIDARG,
        }
    })
}

extern "system" fn adapter_get_desc(_this: *mut Object<Adapter>, out: *mut DXGI_ADAPTER_DESC) -> i32 {
    guard("IDXGIAdapter::GetDesc", E_FAIL, || {
        let Some(g) = gpu() else { return E_FAIL };
        // SAFETY: a plain query and the caller's out pointer.
        match (unsafe { g.adapter.GetDesc() }, unsafe { out.as_mut() }) {
            (Ok(d), Some(o)) => {
                *o = d;
                0
            }
            (Err(e), _) => e.code().0,
            _ => E_INVALIDARG,
        }
    })
}

fn output<'a>(this: *mut Object<Output>) -> Option<&'a IDXGIOutput> {
    object::cast::<Output>(this as *mut c_void, &OUTPUT).and_then(|o| o.pc.as_ref())
}

extern "system" fn output_get_desc(this: *mut Object<Output>, out: *mut DXGI_OUTPUT_DESC) -> i32 {
    guard("IDXGIOutput::GetDesc", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        // SAFETY: a plain query.
        let mut d = output(this).and_then(|o| unsafe { o.GetDesc() }.ok()).unwrap_or_default();
        let (w, h) = display_size();
        d.DesktopCoordinates = windows::Win32::Foundation::RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        d.AttachedToDesktop = true.into();
        d.Rotation = DXGI_MODE_ROTATION_IDENTITY;
        *p = d;
        0
    })
}

/// The display size the game is told, and so renders at: `LARP_RENDER=WxH`, else the PC monitor's.
pub fn display_size() -> (u32, u32) {
    static S: OnceLock<(u32, u32)> = OnceLock::new();
    *S.get_or_init(|| {
        let asked = std::env::var("LARP_RENDER").ok().and_then(|v| {
            let (w, h) = v.split_once(['x', 'X'])?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        });
        // SAFETY: a plain query.
        let monitor = pc_output().and_then(|o| unsafe { o.GetDesc() }.ok()).map(|d| {
            let r = d.DesktopCoordinates;
            ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
        });
        let size = asked.or(monitor).unwrap_or((1920, 1080));
        log::line(&format!("graphics: the display is {}x{}", size.0, size.1));
        size
    })
}

const REFRESH: DXGI_RATIONAL = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };

extern "system" fn get_display_mode_list(this: *mut Object<Output>, format: DXGI_FORMAT, flags: u32, count: *mut u32, modes: *mut DXGI_MODE_DESC) -> i32 {
    guard("IDXGIOutput::GetDisplayModeList", E_FAIL, || {
        let Some(o) = output(this) else { return E_FAIL };
        // SAFETY: the PC output fills the caller's count and array.
        unsafe { o.GetDisplayModeList(format, DXGI_ENUM_MODES(flags), count, (!modes.is_null()).then_some(modes)) }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn find_closest_matching_mode(this: *mut Object<Output>, want: *const DXGI_MODE_DESC, out: *mut DXGI_MODE_DESC, _device: *mut c_void) -> i32 {
    guard("IDXGIOutput::FindClosestMatchingMode", E_FAIL, || {
        let (Some(o), false, false) = (output(this), want.is_null(), out.is_null()) else { return E_INVALIDARG };
        // SAFETY: the game's wish and result.
        unsafe { o.FindClosestMatchingMode(want, out, None) }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn wait_for_vblank(this: *mut Object<Output>) -> i32 {
    guard("IDXGIOutput::WaitForVBlank", E_FAIL, || {
        // SAFETY: a plain wait.
        if output(this).is_some_and(|o| unsafe { o.WaitForVBlank() }.is_ok()) {
            return 0;
        }
        std::thread::sleep(std::time::Duration::from_micros(16_667));
        0
    })
}

extern "system" fn get_frame_statistics(_this: *mut Object<Output>, out: *mut DXGI_FRAME_STATISTICS) -> i32 {
    guard("IDXGIOutput::GetFrameStatistics", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        *p = DXGI_FRAME_STATISTICS::default();
        0
    })
}

extern "system" fn get_refresh_rate(_this: *mut Object<Output>, out: *mut DXGI_RATIONAL) -> i32 {
    guard("IDXGIOutput::GetRefreshRate", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        *p = REFRESH;
        0
    })
}

extern "system" fn get_aspect_ratio(_this: *mut Object<Output>, out: *mut DXGI_RATIONAL) -> i32 {
    guard("IDXGIOutput::GetAspectRatio", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        let (w, h) = display_size();
        let g = gcd(w, h).max(1);
        *p = DXGI_RATIONAL { Numerator: w / g, Denominator: h / g };
        0
    })
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// `DXGIXBOX_MODE_DESC`: the console's mode with its flags word.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ModeX {
    width: u32,
    height: u32,
    refresh: DXGI_RATIONAL,
    format: DXGI_FORMAT,
    scanline: DXGI_MODE_SCANLINE_ORDER,
    scaling: DXGI_MODE_SCALING,
    flags: u32,
}

/// One mode: the display at 60 Hz in the format asked.
extern "system" fn get_display_mode_list_x(_this: *mut Object<Output>, format: DXGI_FORMAT, _flags: u32, count: *mut u32, modes: *mut ModeX) -> i32 {
    guard("IDXGIOutput::GetDisplayModeListX", E_FAIL, || {
        // SAFETY: the caller's count.
        let Some(n) = (unsafe { count.as_mut() }) else { return E_INVALIDARG };
        if modes.is_null() {
            *n = 1;
            return 0;
        }
        if *n == 0 {
            return DXGI_ERROR_MORE_DATA.0;
        }
        let (width, height) = display_size();
        // SAFETY: room for `*n` modes, at least one.
        unsafe { *modes = ModeX { width, height, refresh: REFRESH, format, scanline: DXGI_MODE_SCANLINE_ORDER_PROGRESSIVE, scaling: DXGI_MODE_SCALING_UNSPECIFIED, flags: 0 } };
        *n = 1;
        0
    })
}

extern "system" fn get_parent(this: *mut c_void, _iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
    guard("IDXGIObject::GetParent", E_FAIL, || {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let parent = if this == output_object() { adapter_object() } else { std::ptr::null_mut() };
        // SAFETY: the caller's out pointer.
        unsafe { *out = parent };
        if parent.is_null() {
            return object::E_NOINTERFACE;
        }
        object::retain(parent);
        0
    })
}

extern "system" fn set_gpu_thread_priority(_this: *mut Object<Device>, _priority: i32) -> i32 {
    0
}

extern "system" fn get_gpu_thread_priority(_this: *mut Object<Device>, out: *mut i32) -> i32 {
    guard("IDXGIDevice::GetGPUThreadPriority", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        *p = 0;
        0
    })
}

extern "system" fn set_maximum_frame_latency(_this: *mut Object<Device>, _frames: u32) -> i32 {
    0
}

extern "system" fn get_maximum_frame_latency(_this: *mut Object<Device>, out: *mut u32) -> i32 {
    guard("IDXGIDevice::GetMaximumFrameLatency", E_FAIL, || {
        // SAFETY: the caller's out pointer.
        let Some(p) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        *p = 2;
        0
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_xbox_mode_is_32_bytes() {
        assert_eq!(std::mem::size_of::<super::ModeX>(), 32);
        assert_eq!(std::mem::size_of::<super::DXGI_OUTPUT_DESC>(), 96);
    }
}
