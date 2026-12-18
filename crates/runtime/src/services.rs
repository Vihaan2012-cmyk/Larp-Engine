//! The Xbox game runtime (`xgameruntime.dll`). The game loads it at run time and reaches every runtime function
//! (task queues, users, saves, packages, store, …) through interfaces looked up by provider and API GUID
//! (`QueryApiImpl`). Ours answers instead of the PC runtime, which does not know the console's GUIDs. Each
//! interface is recorded call by call (GUIDs, slot, arguments) until its slots are written.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;

use base::{hooks, log};

type Slot = extern "system" fn(*mut Recorder, usize, usize, usize) -> i32;

include!(concat!(env!("OUT_DIR"), "/slots.rs"));

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
/// What `LoadLibrary` gives for our runtime: odd, so Windows never hands out the same value.
const RUNTIME_HANDLE: usize = 0x7A00_0001;

#[repr(C)]
struct Recorder {
    table: *const usize,
    key: String,
}

static RECORDERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static SLOTS_WRITTEN: Mutex<Option<HashMap<(String, usize), usize>>> = Mutex::new(None);

extern "system" fn slot<const N: usize>(this: *mut Recorder, a: usize, b: usize, c: usize) -> i32 {
    // SAFETY: one of our recorders.
    let key = unsafe { &(*this).key };
    log::line(&format!("runtime {key} slot {N} ({a:#x}, {b:#x}, {c:#x})"));
    0
}

fn guid(g: *const u8) -> String {
    // SAFETY: the caller passes a 16-byte GUID.
    let b = unsafe { std::slice::from_raw_parts(g, 16) };
    let d1 = u32::from_le_bytes(b[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(b[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(b[6..8].try_into().unwrap());
    format!("{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{}", b[8], b[9], b[10..16].iter().map(|x| format!("{x:02x}")).collect::<String>())
}

fn recorder(key: String) -> *mut c_void {
    let table = SLOTS.as_ptr() as *const usize;
    let r = Box::into_raw(Box::new(Recorder { table, key }));
    RECORDERS.lock().unwrap().push(r as usize);
    let _ = &SLOTS_WRITTEN;
    r as *mut c_void
}

type QueryApi = extern "system" fn(*const u8, *const u8, *mut *mut c_void) -> i32;

/// What the PC's own game runtime answers for the same interface (it may serve it as is).
fn pc_answer(provider: *const u8, api: *const u8) -> String {
    static PC: Mutex<Option<usize>> = Mutex::new(None);
    let mut pc = PC.lock().unwrap();
    if pc.is_none() {
        let name: Vec<u16> = "C:\\Windows\\System32\\xgameruntime.dll\0".encode_utf16().collect();
        // SAFETY: loads the PC runtime and finds its QueryApiImpl.
        let f = unsafe {
            let h = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), 0);
            if h == 0 { 0 } else {
                if let Some(init) = std::ptr::NonNull::new(GetProcAddress(h, c"InitializeApiImpl".as_ptr()) as *mut c_void) {
                    let init: extern "system" fn(u64, u64) -> i32 = std::mem::transmute(init.as_ptr());
                    log::line(&format!("pc runtime: InitializeApiImpl -> {:#x}", init(0, 0)));
                }
                GetProcAddress(h, c"QueryApiImpl".as_ptr())
            }
        };
        *pc = Some(f);
    }
    match pc.unwrap() {
        0 => "no PC runtime".into(),
        f => {
            // SAFETY: the PC runtime's QueryApiImpl.
            let q: QueryApi = unsafe { std::mem::transmute(f) };
            let mut out = std::ptr::null_mut();
            format!("PC runtime {:#010x}", q(provider, api, &mut out))
        }
    }
}

extern "system" fn query_api_impl(provider: *const u8, api: *const u8, out: *mut *mut c_void) -> i32 {
    let key = format!("{} {}", guid(provider), guid(api));
    if out.is_null() {
        return E_NOINTERFACE;
    }
    if std::env::var("LARP_RUNTIME").is_ok_and(|v| v == "record") {
        log::line(&format!("runtime: QueryApiImpl {key} ({})", pc_answer(provider, api)));
        // SAFETY: the caller's out pointer.
        unsafe { *out = recorder(key) };
        return 0;
    }
    ready();
    // SAFETY: the caller's out pointer.
    unsafe { *out = crate::console::runtime_api::object(&key) as *mut c_void };
    0
}

/// Sets up the console runtime once: the title from the game's config, storage and saves under local storage.
fn ready() {
    static READY: std::sync::Once = std::sync::Once::new();
    READY.call_once(|| {
        let (game, local) = crate::files::folders();
        crate::console::services::set_title(&game, "D:\\LocalStorage\\");
        crate::console::gamesave::set_root(local.join("saves"));
        crate::console::runtime_api::register_known();
        log::line("runtime: ours (one local user, offline; LARP_RUNTIME=pc for the PC's)");
    });
}

extern "system" fn initialize_api_impl(_a: usize, _b: usize) -> i32 {
    ready();
    0
}

extern "system" fn uninitialize_api_impl() -> i32 {
    0
}

extern "system" fn error_report(hr: i32, message: *const c_char) -> i32 {
    let m = if message.is_null() { String::new() } else { unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned() };
    log::line(&format!("runtime: XErrorReport {hr:#010x} {m}"));
    0
}

fn export(name: &str) -> Option<usize> {
    Some(match name {
        "QueryApiImpl" => query_api_impl as *const () as usize,
        "InitializeApiImpl" | "InitializeApiImplEx" | "InitializeApiImplEx2" => initialize_api_impl as *const () as usize,
        "UninitializeApiImpl" => uninitialize_api_impl as *const () as usize,
        "XErrorReport" => error_report as *const () as usize,
        _ => return None,
    })
}

/// Whether the game's request is for the runtime and ours should answer (the PC's own runtime serves the
/// console's interfaces, so it answers unless `LARP_RUNTIME=ours`).
fn is_runtime(path: &str) -> bool {
    std::env::var("LARP_RUNTIME").map_or(true, |v| v != "pc")
        && path.rsplit(['\\', '/']).next().is_some_and(|n| n.eq_ignore_ascii_case("xgameruntime.dll") || n.eq_ignore_ascii_case("xgameruntime"))
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> usize;
    fn LoadLibraryExA(name: *const c_char, file: *mut c_void, flags: u32) -> usize;
    fn GetProcAddress(module: usize, name: *const c_char) -> usize;
    fn FreeLibrary(module: usize) -> i32;
}

fn wide(p: *const u16) -> String {
    // SAFETY: a NUL-terminated UTF-16 string from the caller.
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

extern "system" fn load_library_ex_w(name: *const u16, file: *mut c_void, flags: u32) -> usize {
    let n = wide(name);
    if is_runtime(&n) {
        log::line(&format!("game loads {n}: ours"));
        return RUNTIME_HANDLE;
    }
    // SAFETY: Windows' own call with the game's arguments.
    let h = unsafe { LoadLibraryExW(name, file, flags) };
    let e = base::error::get();
    log::line(&format!("game loads {n} -> {h:#x}"));
    note_pc_runtime(&n, h);
    base::error::set(e);
    h
}

/// The PC runtime's module, once the game loaded it (its interfaces are then wrapped to log their calls).
static PC_RUNTIME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PC_QUERY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn note_pc_runtime(name: &str, h: usize) {
    if h != 0 && name.rsplit(['\\', '/']).next().is_some_and(|n| n.to_ascii_lowercase().starts_with("xgameruntime")) {
        PC_RUNTIME.store(h, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The PC runtime's `QueryApiImpl`, its interface wrapped (`proxy`) so every call is logged.
extern "system" fn logged_query(provider: *const u8, api: *const u8, out: *mut *mut c_void) -> i32 {
    let f = PC_QUERY.load(std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the PC runtime's QueryApiImpl.
    let q: QueryApi = unsafe { std::mem::transmute(f) };
    let hr = q(provider, api, out);
    let key = format!("{}", guid(api));
    log::line(&format!("runtime: QueryApiImpl {} {key} -> {hr:#010x}", guid(provider)));
    // SAFETY: the caller's out pointer, just filled.
    if hr >= 0 && !out.is_null() && unsafe { !(*out).is_null() } {
        unsafe { *out = crate::proxy::wrap(&key, *out) };
    }
    hr
}

extern "system" fn load_library_w(name: *const u16) -> usize {
    load_library_ex_w(name, std::ptr::null_mut(), 0)
}

extern "system" fn load_library_ex_a(name: *const c_char, file: *mut c_void, flags: u32) -> usize {
    // SAFETY: a NUL-terminated name from the caller.
    let n = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    if is_runtime(&n) {
        log::line(&format!("game loads {n}: ours"));
        return RUNTIME_HANDLE;
    }
    // SAFETY: Windows' own call with the game's arguments.
    let h = unsafe { LoadLibraryExA(name, file, flags) };
    let e = base::error::get();
    log::line(&format!("game loads {n} -> {h:#x}"));
    note_pc_runtime(&n, h);
    base::error::set(e);
    h
}

extern "system" fn load_library_a(name: *const c_char) -> usize {
    load_library_ex_a(name, std::ptr::null_mut(), 0)
}

extern "system" fn get_proc_address(module: usize, name: *const c_char) -> usize {
    if module == RUNTIME_HANDLE {
        if (name as usize) < 0x10000 {
            return 0;
        }
        // SAFETY: a NUL-terminated export name from the caller.
        let n = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
        let f = export(&n);
        if f.is_none() {
            log::line(&format!("runtime: GetProcAddress {n}: not provided"));
        }
        return f.unwrap_or(0);
    }
    // SAFETY: Windows' own call.
    let f = unsafe { GetProcAddress(module, name) };
    let e = base::error::get();
    if f != 0
        && module == PC_RUNTIME.load(std::sync::atomic::Ordering::Relaxed)
        && (name as usize) >= 0x10000
        && std::env::var("LARP_RUNTIME_LOG").map_or(true, |v| v != "0")
        // SAFETY: a NUL-terminated export name from the caller.
        && unsafe { CStr::from_ptr(name) }.to_bytes() == b"QueryApiImpl"
    {
        PC_QUERY.store(f, std::sync::atomic::Ordering::Relaxed);
        base::error::set(e);
        return logged_query as *const () as usize;
    }
    base::error::set(e);
    f
}

extern "system" fn free_library(module: usize) -> i32 {
    if module == RUNTIME_HANDLE {
        return 1;
    }
    // SAFETY: Windows' own call.
    unsafe { FreeLibrary(module) }
}

pub fn install() {
    let hooks = [
        ("LoadLibraryExW", load_library_ex_w as *const () as usize),
        ("LoadLibraryW", load_library_w as *const () as usize),
        ("LoadLibraryExA", load_library_ex_a as *const () as usize),
        ("LoadLibraryA", load_library_a as *const () as usize),
        ("GetProcAddress", get_proc_address as *const () as usize),
        ("FreeLibrary", free_library as *const () as usize),
    ];
    for (name, f) in hooks {
        hooks::import(name, f);
    }
}
