//! The game's window on this PC: its top-level window covers the primary monitor (the console sizes it for a
//! 3840x2160 output, which spans both screens here).

use std::ffi::c_void;

use base::{hooks, log};

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

const MONITOR_DEFAULTTOPRIMARY: u32 = 1;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void, instance: *mut c_void, param: *mut c_void) -> *mut c_void;
    fn CreateWindowExA(ex: u32, class: *const i8, name: *const i8, style: u32, x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void, instance: *mut c_void, param: *mut c_void) -> *mut c_void;
    fn MonitorFromPoint(point: u64, flags: u32) -> *mut c_void;
    fn SetWindowPos(window: *mut c_void, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
}

/// The primary monitor's rectangle: x, y, width, height.
fn primary() -> (i32, i32, i32, i32) {
    let mut info = MonitorInfo { size: size_of::<MonitorInfo>() as u32, monitor: Rect { left: 0, top: 0, right: 1920, bottom: 1080 }, work: Rect { left: 0, top: 0, right: 0, bottom: 0 }, flags: 0 };
    // SAFETY: plain monitor queries.
    unsafe { GetMonitorInfoW(MonitorFromPoint(0, MONITOR_DEFAULTTOPRIMARY), &mut info) };
    let m = info.monitor;
    (m.left, m.top, m.right - m.left, m.bottom - m.top)
}

/// Test runs (`LARP_BACKGROUND=1`): the game's windows never take the focus and stay behind the others.
fn background() -> bool {
    std::env::var("LARP_BACKGROUND").is_ok_and(|v| v == "1")
}

const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const HWND_BOTTOM: isize = 1;
const SWP_NOMOVE: u32 = 0x2;
const SWP_NOSIZE: u32 = 0x1;
const SWP_NOACTIVATE: u32 = 0x10;

fn behind(hwnd: *mut c_void) {
    if background() && !hwnd.is_null() {
        // SAFETY: the game's new window, sent to the back without activating it.
        unsafe { SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

fn placed(parent: *mut c_void, place: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    if !parent.is_null() {
        return place;
    }
    let p = primary();
    log::line(&format!("window: {}x{} at ({}, {}) placed on the primary monitor, {}x{}", place.2, place.3, place.0, place.1, p.2, p.3));
    p
}

#[allow(clippy::too_many_arguments)]
extern "system" fn create_window_ex_w(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void, instance: *mut c_void, param: *mut c_void) -> *mut c_void {
    let (x, y, w, h) = placed(parent, (x, y, w, h));
    let ex = if background() { ex | WS_EX_NOACTIVATE } else { ex };
    // SAFETY: Windows' own call with the game's arguments and our placement.
    let hwnd = unsafe { CreateWindowExW(ex, class, name, style, x, y, w, h, parent, menu, instance, param) };
    behind(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        base::window::set(hwnd as usize);
    }
    hwnd
}

#[allow(clippy::too_many_arguments)]
extern "system" fn create_window_ex_a(ex: u32, class: *const i8, name: *const i8, style: u32, x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void, instance: *mut c_void, param: *mut c_void) -> *mut c_void {
    let (x, y, w, h) = placed(parent, (x, y, w, h));
    let ex = if background() { ex | WS_EX_NOACTIVATE } else { ex };
    // SAFETY: as above.
    let hwnd = unsafe { CreateWindowExA(ex, class, name, style, x, y, w, h, parent, menu, instance, param) };
    behind(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        base::window::set(hwnd as usize);
    }
    hwnd
}

pub fn install() {
    hooks::import("CreateWindowExW", create_window_ex_w as *const () as usize);
    hooks::import("CreateWindowExA", create_window_ex_a as *const () as usize);
}
