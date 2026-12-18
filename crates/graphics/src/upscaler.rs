//! `amd_fidelityfx_loader_xbox.dll` (AMD's FidelityFX API): no provider yet, so the game keeps its own
//! upscaling path. PC FSR, DLSS or XeSS behind the same calls come later.

use std::ffi::c_void;

use base::log;

/// `FFX_API_RETURN_NO_PROVIDER`.
const NO_PROVIDER: u32 = 4;

/// The header every FidelityFX description starts with: its type, the next in the chain.
#[repr(C)]
struct Header {
    kind: u64,
    next: *const Header,
}

fn kind(h: *const Header) -> u64 {
    // SAFETY: the caller's description, if any.
    unsafe { h.as_ref() }.map_or(0, |h| h.kind)
}

#[unsafe(export_name = "ffxCreateContext")]
extern "system" fn create_context(context: *mut *mut c_void, desc: *const Header, _memory: *const c_void) -> u32 {
    log::once(&format!("ffx {:#x}", kind(desc)), &format!("upscaler: FidelityFX context of type {:#x} asked: no provider (the game upscales itself)", kind(desc)));
    // SAFETY: the caller's context pointer.
    if let Some(c) = unsafe { context.as_mut() } {
        *c = std::ptr::null_mut();
    }
    NO_PROVIDER
}

#[unsafe(export_name = "ffxDestroyContext")]
extern "system" fn destroy_context(_context: *mut *mut c_void, _memory: *const c_void) -> u32 {
    0
}

#[unsafe(export_name = "ffxDispatch")]
extern "system" fn dispatch(_context: *mut *mut c_void, _desc: *const Header) -> u32 {
    NO_PROVIDER
}

#[unsafe(export_name = "ffxQuery")]
extern "system" fn query(_context: *mut *mut c_void, _desc: *mut Header) -> u32 {
    NO_PROVIDER
}
