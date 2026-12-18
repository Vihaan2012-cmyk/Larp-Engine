//! The console's drives on this PC: `G:\` (the game's package) is the game folder, `D:\` (local storage) and
//! `T:\` (temporary) are folders under `%LOCALAPPDATA%\LarpEngine`. Every path the game opens is logged with
//! where it went and whether it was there.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

use base::{hooks, log};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32, template: *mut c_void) -> isize;
    fn FindFirstFileW(name: *const u16, data: *mut c_void) -> isize;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFileAttributesExW(name: *const u16, level: u32, data: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn GetModuleFileNameW(module: usize, name: *mut u16, size: u32) -> u32;
}

const INVALID: isize = -1;
const NO_ATTRIBUTES: u32 = u32::MAX;

struct Drives {
    game: PathBuf,
    local: PathBuf,
    temp: PathBuf,
}

fn drives() -> &'static Drives {
    static D: OnceLock<Drives> = OnceLock::new();
    D.get_or_init(|| {
        let mut buffer = [0u16; 1024];
        // SAFETY: the executable's own path.
        let n = unsafe { GetModuleFileNameW(0, buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        let game = PathBuf::from(String::from_utf16_lossy(&buffer[..n])).parent().map(PathBuf::from).unwrap_or_default();
        let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| game.clone()).join("LarpEngine");
        let (local, temp) = (root.join("d"), root.join("t"));
        let _ = std::fs::create_dir_all(&local);
        let _ = std::fs::create_dir_all(&temp);
        Drives { game, local, temp }
    })
}

/// The game's folder (`G:\`) and where local storage lives (`D:\`).
pub fn folders() -> (PathBuf, PathBuf) {
    let d = drives();
    (d.game.clone(), d.local.clone())
}

/// The PC path for a console path (unchanged when it is not on a console drive).
pub fn map(path: &str) -> String {
    let d = drives();
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/') {
        let rest = path[2..].trim_start_matches(['\\', '/']);
        let root = match b[0].to_ascii_uppercase() {
            b'G' => &d.game,
            b'D' => &d.local,
            b'T' => &d.temp,
            _ => return path.to_string(),
        };
        return root.join(rest).to_string_lossy().into_owned();
    }
    path.to_string()
}

fn wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated UTF-16 string from the caller.
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn note(call: &str, asked: &str, used: &str, found: bool, error: u32) {
    let at = if asked == used { String::new() } else { format!(" -> {used}") };
    let result = if found { "ok".to_string() } else { format!("error {error}") };
    log::line(&format!("file {call} {asked}{at}: {result}"));
}

extern "system" fn create_file_w(name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32, template: *mut c_void) -> isize {
    let asked = wide(name);
    let used = map(&asked);
    let w = to_wide(&used);
    // SAFETY: Windows' own call on the mapped path.
    let (h, error) = unsafe {
        let h = CreateFileW(w.as_ptr(), access, share, security, disposition, flags, template);
        (h, GetLastError())
    };
    note("open", &asked, &used, h != INVALID, error);
    // SAFETY: the game reads the error right after the call.
    unsafe { SetLastError(error) };
    h
}

extern "system" fn find_first_file_w(name: *const u16, data: *mut c_void) -> isize {
    let asked = wide(name);
    let used = map(&asked);
    let w = to_wide(&used);
    // SAFETY: Windows' own call on the mapped path.
    let (h, error) = unsafe {
        let h = FindFirstFileW(w.as_ptr(), data);
        (h, GetLastError())
    };
    note("find", &asked, &used, h != INVALID, error);
    // SAFETY: as above.
    unsafe { SetLastError(error) };
    h
}

extern "system" fn get_file_attributes_w(name: *const u16) -> u32 {
    let asked = wide(name);
    let used = map(&asked);
    let w = to_wide(&used);
    // SAFETY: Windows' own call on the mapped path.
    let (a, error) = unsafe {
        let a = GetFileAttributesW(w.as_ptr());
        (a, GetLastError())
    };
    note("attributes", &asked, &used, a != NO_ATTRIBUTES, error);
    // SAFETY: as above.
    unsafe { SetLastError(error) };
    a
}

extern "system" fn get_file_attributes_a(name: *const i8) -> u32 {
    // SAFETY: a NUL-terminated name from the caller.
    let asked = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let w = to_wide(&asked);
    get_file_attributes_w(w.as_ptr())
}

extern "system" fn get_file_attributes_ex_w(name: *const u16, level: u32, data: *mut c_void) -> i32 {
    let asked = wide(name);
    let used = map(&asked);
    let w = to_wide(&used);
    // SAFETY: Windows' own call on the mapped path.
    let (ok, error) = unsafe {
        let ok = GetFileAttributesExW(w.as_ptr(), level, data);
        (ok, GetLastError())
    };
    note("attributes", &asked, &used, ok != 0, error);
    // SAFETY: as above.
    unsafe { SetLastError(error) };
    ok
}

pub fn install() {
    hooks::import("CreateFileW", create_file_w as *const () as usize);
    hooks::import("FindFirstFileW", find_first_file_w as *const () as usize);
    hooks::import("GetFileAttributesW", get_file_attributes_w as *const () as usize);
    hooks::import("GetFileAttributesA", get_file_attributes_a as *const () as usize);
    hooks::import("GetFileAttributesExW", get_file_attributes_ex_w as *const () as usize);
}
