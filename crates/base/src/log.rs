//! larp.log beside larp.dll: every line with the time since start (ms) and the thread, written through at once
//! so a crash loses nothing. `once` lines appear the first time their key comes up; `missing` names a function
//! nothing provides yet, with its first call's arguments and caller.

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use crate::sync::Lock;

static FILE: Lock<Option<std::fs::File>> = Lock::new(None);
static LAST_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SEEN: Lock<Option<std::collections::HashSet<String>>> = Lock::new(None);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleFileNameW(module: usize, name: *mut u16, size: u32) -> u32;
    fn GetCurrentThreadId() -> u32;
}

fn start_time() -> Instant {
    static T: OnceLock<Instant> = OnceLock::new();
    *T.get_or_init(Instant::now)
}

/// Time since the log started (the times its lines carry).
pub fn since_start() -> std::time::Duration {
    start_time().elapsed()
}

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// A file beside larp.dll (and the log): `name` in the game's folder, whatever the game's current folder is.
pub fn beside(name: &str) -> PathBuf {
    DIR.get().map_or_else(|| PathBuf::from(name), |d| d.join(name))
}

pub fn start(module: *mut c_void) {
    start_time();
    let mut buffer = [0u16; 1024];
    // SAFETY: writes this DLL's path into the buffer.
    let n = unsafe { GetModuleFileNameW(module as usize, buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..n.min(buffer.len())])).with_file_name("larp.log");
    let _ = DIR.set(path.parent().map(PathBuf::from).unwrap_or_default());
    *FILE.lock() = std::fs::File::create(path).ok();
    line("larp.dll loaded");
}

static STDERR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lines also go to stderr (tests).
pub fn to_stderr() {
    STDERR.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn line(text: &str) {
    crate::error::kept(|| write_line(text));
}

fn write_line(text: &str) {
    if STDERR.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{text}");
    }
    let ms = start_time().elapsed().as_millis();
    LAST_MS.store(ms as u64, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: a plain query.
    let thread = unsafe { GetCurrentThreadId() };
    if let Some(f) = FILE.lock().as_mut() {
        let _ = writeln!(f, "{:>7}.{:03} {thread:>6} {text}", ms / 1000, ms % 1000);
    }
}

/// Milliseconds since the last line.
pub fn quiet_ms() -> u64 {
    (start_time().elapsed().as_millis() as u64).saturating_sub(LAST_MS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Logs `text` the first time `key` comes up; true that time.
pub fn once(key: &str, text: &str) -> bool {
    let fresh = SEEN.lock().get_or_insert_with(Default::default).insert(key.to_string());
    if fresh {
        line(text);
    }
    fresh
}

/// The game called a function nothing provides yet: logged the first time (with its first four arguments and
/// the caller), answered 0 (null, false, S_OK), so one run lists everything still missing.
pub fn missing(name: &str) -> u64 {
    once(&format!("missing {name}"), &format!("missing: {name}"));
    0
}

/// As `missing`, with the call's register arguments and return address.
pub fn missing_call(name: &str, args: [u64; 4], caller: u64) -> u64 {
    once(
        &format!("missing {name}"),
        &format!("missing: {name} ({:#x}, {:#x}, {:#x}, {:#x}) from {}", args[0], args[1], args[2], args[3], crate::place::name(caller as usize)),
    );
    0
}

/// A GUID as text (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) from its 16 bytes.
pub fn guid(b: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    format!("{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{}", b[8], b[9], b[10..16].iter().map(|x| format!("{x:02x}")).collect::<String>())
}
