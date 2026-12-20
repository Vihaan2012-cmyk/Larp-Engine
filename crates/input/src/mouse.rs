//! The mouse and keyboard as devices of their own: raw mouse motion (Windows raw input, read on a thread of
//! ours through a message-only window, so aiming gets the mouse's own counts, not cursor positions), its
//! buttons and wheel; the keys held. Nothing counts while the game's window is not focused.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::Once;

use base::log;

static X: AtomicI64 = AtomicI64::new(0);
static Y: AtomicI64 = AtomicI64::new(0);
static WHEEL: AtomicI64 = AtomicI64::new(0);
static WHEEL_X: AtomicI64 = AtomicI64::new(0);
static BUTTONS: AtomicU32 = AtomicU32::new(0);

/// `GameInputMouseButtons`.
pub const LEFT: u32 = 0x1;
pub const RIGHT: u32 = 0x2;
pub const MIDDLE: u32 = 0x4;
pub const BUTTON4: u32 = 0x8;
pub const BUTTON5: u32 = 0x10;
pub const WHEEL_TILT_LEFT: u32 = 0x20;
pub const WHEEL_TILT_RIGHT: u32 = 0x40;

/// `GameInputMouseState`: buttons, then motion and wheel totals since the start.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub buttons: u32,
    pub x: i64,
    pub y: i64,
    pub wheel_x: i64,
    pub wheel_y: i64,
}

pub fn state() -> State {
    State { buttons: BUTTONS.load(Ordering::Relaxed), x: X.load(Ordering::Relaxed), y: Y.load(Ordering::Relaxed), wheel_x: WHEEL_X.load(Ordering::Relaxed), wheel_y: WHEEL.load(Ordering::Relaxed) }
}

#[repr(C)]
struct RawInputDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: usize,
}

#[repr(C)]
struct Message {
    hwnd: usize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[repr(C)]
#[derive(Default)]
struct RawMouse {
    kind: u32,
    size: u32,
    device: usize,
    wparam: usize,
    flags: u16,
    _pad: u16,
    button_flags: u16,
    button_data: u16,
    raw_buttons: u32,
    last_x: i32,
    last_y: i32,
    extra: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: isize, menu: usize, instance: usize, param: usize) -> usize;
    fn RegisterRawInputDevices(devices: *const RawInputDevice, count: u32, size: u32) -> i32;
    fn GetMessageW(msg: *mut Message, hwnd: usize, min: u32, max: u32) -> i32;
    fn GetRawInputData(input: isize, command: u32, data: *mut RawMouse, size: *mut u32, header: u32) -> u32;
}

const HWND_MESSAGE: isize = -3;
const RIDEV_INPUTSINK: u32 = 0x100;
const RID_INPUT: u32 = 0x1000_0003;
const WM_INPUT: u32 = 0x00FF;
const RIM_TYPEMOUSE: u32 = 0;
const MOUSE_MOVE_ABSOLUTE: u16 = 1;
const RAW_HEADER: u32 = 24;

/// `RI_MOUSE_*` button transitions: (down flag, up flag, our bit).
const TRANSITIONS: [(u16, u16, u32); 5] = [(0x1, 0x2, LEFT), (0x4, 0x8, RIGHT), (0x10, 0x20, MIDDLE), (0x40, 0x80, BUTTON4), (0x100, 0x200, BUTTON5)];
const RI_MOUSE_WHEEL: u16 = 0x400;
const RI_MOUSE_HWHEEL: u16 = 0x800;

fn take(m: &RawMouse) {
    if m.kind != RIM_TYPEMOUSE || !crate::pad::focused() {
        return;
    }
    if m.flags & MOUSE_MOVE_ABSOLUTE == 0 {
        X.fetch_add(m.last_x as i64, Ordering::Relaxed);
        Y.fetch_add(m.last_y as i64, Ordering::Relaxed);
    }
    for (down, up, bit) in TRANSITIONS {
        if m.button_flags & down != 0 {
            BUTTONS.fetch_or(bit, Ordering::Relaxed);
        }
        if m.button_flags & up != 0 {
            BUTTONS.fetch_and(!bit, Ordering::Relaxed);
        }
    }
    if m.button_flags & RI_MOUSE_WHEEL != 0 {
        WHEEL.fetch_add(m.button_data as i16 as i64, Ordering::Relaxed);
    }
    if m.button_flags & RI_MOUSE_HWHEEL != 0 {
        WHEEL_X.fetch_add(m.button_data as i16 as i64, Ordering::Relaxed);
    }
}

/// Starts reading the mouse (once): a thread with a message-only window that receives raw input.
pub fn start() {
    static START: Once = Once::new();
    START.call_once(|| {
        let spawned = std::thread::Builder::new().name("larp mouse".into()).spawn(|| {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: a message-only window of a system class, registered for raw mouse input, then its messages.
            unsafe {
                let hwnd = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, 0, 0, 0);
                let device = RawInputDevice { usage_page: 1, usage: 2, flags: RIDEV_INPUTSINK, target: hwnd };
                if hwnd == 0 || RegisterRawInputDevices(&device, 1, size_of::<RawInputDevice>() as u32) == 0 {
                    log::line("input: raw mouse input unavailable (the mouse moves the right stick only through keys)");
                    return;
                }
                let mut msg: Message = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    if msg.message == WM_INPUT {
                        let mut m = RawMouse::default();
                        let mut size = size_of::<RawMouse>() as u32;
                        if GetRawInputData(msg.lparam, RID_INPUT, &mut m, &mut size, RAW_HEADER) != u32::MAX {
                            base::guard("raw mouse", (), || take(&m));
                        }
                    }
                }
            }
        });
        if spawned.is_err() {
            log::line("input: no mouse thread");
        }
    });
}

#[link(name = "user32")]
unsafe extern "system" {
    fn ClipCursor(rect: *const [i32; 4]) -> i32;
    fn GetClientRect(window: usize, rect: *mut [i32; 4]) -> i32;
    fn ClientToScreen(window: usize, point: *mut [i32; 2]) -> i32;
    fn ShowCursor(show: i32) -> i32;
    fn GetForegroundWindow() -> usize;
}

/// While the game's window has the focus the cursor stays inside it, hidden (the mouse aims); it is let go and
/// shown when the focus leaves.
pub fn capture(on: bool) {
    static CAPTURED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var_os("LARP_NO_MOUSE_CAPTURE").is_some() {
        return;
    }
    let was = CAPTURED.swap(on, Ordering::Relaxed);
    // SAFETY: plain cursor calls on our focused window.
    unsafe {
        if on {
            let w = GetForegroundWindow();
            let mut r = [0i32; 4];
            if w != 0 && GetClientRect(w, &mut r) != 0 {
                let mut a = [r[0], r[1]];
                let mut b = [r[2], r[3]];
                ClientToScreen(w, &mut a);
                ClientToScreen(w, &mut b);
                ClipCursor(&[a[0], a[1], b[0], b[1]]);
            }
            if !was {
                ShowCursor(0);
            }
        } else if was {
            ClipCursor(std::ptr::null());
            ShowCursor(1);
        }
    }
}

/// `GameInputKeyState`: scan code, Unicode code point, virtual key, dead key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Key {
    pub scan_code: u32,
    pub code_point: u32,
    pub virtual_key: u8,
    pub dead: bool,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
    fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
}

/// The keys held now (none while unfocused), at most `max`.
pub fn keys(max: usize) -> Vec<Key> {
    let mut out = scripted();
    if !crate::pad::focused() {
        return out;
    }
    for vk in 0x08u8..=0xFE {
        // Mouse buttons are the mouse's.
        if matches!(vk, 0x01 | 0x02 | 0x04 | 0x05 | 0x06) {
            continue;
        }
        // SAFETY: plain queries.
        unsafe {
            if GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 {
                let scan_code = MapVirtualKeyW(vk as u32, 0);
                let code_point = MapVirtualKeyW(vk as u32, 2) & 0xFFFF;
                out.push(Key { scan_code, code_point, virtual_key: vk, dead: false });
                if out.len() >= max {
                    break;
                }
            }
        }
    }
    out
}

/// Test runs (`LARP_KEYS=0x28@64,0x0D@66`): each virtual key held for a fifth of a second at that many seconds
/// after start, focused or not (to the keyboard and, through its bindings, the pad).
pub(crate) fn scripted() -> Vec<Key> {
    static PRESSES: std::sync::OnceLock<Vec<(u8, f64)>> = std::sync::OnceLock::new();
    let presses = PRESSES.get_or_init(|| {
        std::env::var("LARP_KEYS")
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| {
                let (vk, at) = p.trim().split_once('@')?;
                Some((u8::from_str_radix(vk.trim_start_matches("0x"), 16).ok()?, at.parse().ok()?))
            })
            .collect()
    });
    let now = base::log::since_start().as_secs_f64();
    presses
        .iter()
        .filter(|&&(_, at)| now >= at && now < at + 0.2)
        .map(|&(vk, _)| {
            base::log::once(&format!("key {vk} {now:.0}"), &format!("input: scripted key {vk:#x} read by the game"));
            // SAFETY: plain queries.
            let (scan_code, code_point) = unsafe { (MapVirtualKeyW(vk as u32, 0), MapVirtualKeyW(vk as u32, 2) & 0xFFFF) };
            Key { scan_code, code_point, virtual_key: vk, dead: false }
        })
        .collect()
}
