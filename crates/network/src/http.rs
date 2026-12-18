//! `libHttpClient.GDK.dll`, offline: it initialises, a call can be made and described (its URL is logged),
//! and performing it fails as with no network; responses are empty.

use std::ffi::{CStr, c_char, c_void};

use base::{guard, log};

const E_FAIL: i32 = 0x8000_4005u32 as i32;
/// `E_HC_NO_NETWORK`.
const E_HC_NO_NETWORK: i32 = 0x8923_5007u32 as i32;

fn text(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from the game.
    unsafe { CStr::from_ptr(p as *const c_char) }.to_string_lossy().into_owned()
}

#[unsafe(export_name = "HCInitialize")]
extern "system" fn initialize(_args: *const c_void) -> i32 {
    log::line("network: libHttpClient offline");
    0
}

#[unsafe(export_name = "HCTraceImplMessage")]
extern "system" fn trace_message(_area: *const c_void, _level: u32, _format: *const u8) {}

#[unsafe(export_name = "HCTraceSetEtwEnabled")]
extern "system" fn trace_etw(_on: bool) {}

#[unsafe(export_name = "HCSettingsGetTraceLevel")]
extern "system" fn trace_level(level: *mut u32) -> i32 {
    if let Some(l) = unsafe { level.as_mut() } {
        *l = 0;
    }
    0
}

#[unsafe(export_name = "HCHttpCallSetTracing")]
extern "system" fn set_tracing(_call: *mut c_void, _on: bool) -> i32 {
    0
}

/// A call handle: a word the game holds and passes back; never a live request.
static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x4C41_0000);

#[unsafe(export_name = "HCHttpCallCreate")]
extern "system" fn call_create(out: *mut usize) -> i32 {
    guard("HCHttpCallCreate", E_FAIL, || {
        // SAFETY: the game's handle pointer.
        let Some(o) = (unsafe { out.as_mut() }) else { return E_FAIL };
        *o = CALLS.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
        0
    })
}

#[unsafe(export_name = "HCHttpCallDuplicateHandle")]
extern "system" fn call_duplicate(call: usize) -> usize {
    call
}

#[unsafe(export_name = "HCHttpCallCloseHandle")]
extern "system" fn call_close(_call: usize) -> i32 {
    0
}

#[unsafe(export_name = "HCHttpCallRequestSetUrl")]
extern "system" fn set_url(_call: usize, method: *const u8, url: *const u8) -> i32 {
    guard("HCHttpCallRequestSetUrl", 0, || {
        log::line(&format!("network: HTTP {} {} (offline)", text(method), text(url)));
        0
    })
}

#[unsafe(export_name = "HCHttpCallPerformAsync")]
extern "system" fn perform(_call: usize, _async_block: *mut c_void) -> i32 {
    E_HC_NO_NETWORK
}

#[unsafe(export_name = "HCCleanupAsync")]
extern "system" fn cleanup(_async_block: *mut c_void) -> i32 {
    E_FAIL
}

#[unsafe(export_name = "HCHttpCallResponseGetNetworkErrorCode")]
extern "system" fn network_error(_call: usize, error: *mut i32, platform: *mut u32) -> i32 {
    // SAFETY: the game's out pointers.
    unsafe {
        if let Some(e) = error.as_mut() {
            *e = E_HC_NO_NETWORK;
        }
        if let Some(p) = platform.as_mut() {
            *p = 0;
        }
    }
    0
}

#[unsafe(export_name = "HCHttpCallResponseGetStatusCode")]
extern "system" fn status(_call: usize, code: *mut u32) -> i32 {
    if let Some(c) = unsafe { code.as_mut() } {
        *c = 0;
    }
    0
}

#[unsafe(export_name = "HCHttpCallResponseGetResponseBodyBytesSize")]
extern "system" fn body_size(_call: usize, size: *mut usize) -> i32 {
    if let Some(s) = unsafe { size.as_mut() } {
        *s = 0;
    }
    0
}

#[unsafe(export_name = "HCHttpCallResponseGetNumHeaders")]
extern "system" fn response_headers(_call: usize, count: *mut u32) -> i32 {
    if let Some(c) = unsafe { count.as_mut() } {
        *c = 0;
    }
    0
}

#[unsafe(export_name = "HCHttpCallRequestGetNumHeaders")]
extern "system" fn request_headers(_call: usize, count: *mut u32) -> i32 {
    if let Some(c) = unsafe { count.as_mut() } {
        *c = 0;
    }
    0
}

#[unsafe(export_name = "HCHttpCallResponseGetResponseString")]
extern "system" fn response_string(_call: usize, out: *mut *const u8) -> i32 {
    if let Some(o) = unsafe { out.as_mut() } {
        *o = c"".as_ptr() as *const u8;
    }
    0
}

/// The setters the game uses to describe a request succeed (nothing is sent); the other getters fail.
macro_rules! accepted {
    ($($name:literal => $f:ident),* $(,)?) => {$(
        #[unsafe(export_name = $name)]
        extern "system" fn $f(_call: usize, _a: usize, _b: usize) -> i32 {
            0
        }
    )*};
}

accepted! {
    "HCHttpCallRequestSetHeader" => set_header,
    "HCHttpCallRequestSetRequestBodyBytes" => set_body_bytes,
    "HCHttpCallRequestSetRequestBodyString" => set_body_string,
    "HCHttpCallRequestSetRetryAllowed" => set_retry_allowed,
    "HCHttpCallRequestSetRetryCacheId" => set_retry_cache,
    "HCHttpCallRequestSetRetryDelay" => set_retry_delay,
    "HCHttpCallRequestSetTimeout" => set_timeout,
    "HCHttpCallRequestSetTimeoutWindow" => set_timeout_window,
}

macro_rules! refused {
    ($($name:literal => $f:ident),* $(,)?) => {$(
        #[unsafe(export_name = $name)]
        extern "system" fn $f(_call: usize, _a: usize, _b: usize, _c: usize) -> i32 {
            E_FAIL
        }
    )*};
}

refused! {
    "HCHttpCallGetRequestUrl" => get_request_url,
    "HCHttpCallRequestGetHeaderAtIndex" => get_request_header,
    "HCHttpCallRequestGetRequestBodyBytes" => get_body_bytes,
    "HCHttpCallRequestGetRetryAllowed" => get_retry_allowed,
    "HCHttpCallRequestGetRetryCacheId" => get_retry_cache,
    "HCHttpCallRequestGetRetryDelay" => get_retry_delay,
    "HCHttpCallRequestGetTimeout" => get_timeout,
    "HCHttpCallRequestGetTimeoutWindow" => get_timeout_window,
    "HCHttpCallRequestGetUrl" => get_url,
    "HCHttpCallResponseGetHeader" => get_response_header,
    "HCHttpCallResponseGetHeaderAtIndex" => get_response_header_at,
    "HCHttpCallResponseGetPlatformNetworkErrorMessage" => get_error_message,
    "HCHttpCallResponseGetResponseBodyBytes" => get_response_body,
}
