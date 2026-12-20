//! The gamepad's state now: controllers merged, then the keyboard and mouse.
//!
//! Keys: WASD left stick, the mouse right stick (its wheel up and down), Enter and Shift A, Backspace and R B,
//! Space X, F Y, Q and Tab LB, E RB, the right and left buttons the triggers, Ctrl and C (or the middle button)
//! the stick clicks, Esc and P Menu, V and M View, arrows the d-pad.
//! The mouse aims once the window is clicked; Alt lets the cursor go.

use std::ffi::c_void;
use std::sync::OnceLock;

pub const MENU: u32 = 0x1;
pub const VIEW: u32 = 0x2;
pub const A: u32 = 0x4;
pub const B: u32 = 0x8;
pub const X: u32 = 0x10;
pub const Y: u32 = 0x20;
pub const UP: u32 = 0x40;
pub const DOWN: u32 = 0x80;
pub const LEFT: u32 = 0x100;
pub const RIGHT: u32 = 0x200;
pub const LB: u32 = 0x400;
pub const RB: u32 = 0x800;
pub const LS: u32 = 0x1000;
pub const RS: u32 = 0x2000;

/// `GameInputGamepadState`: buttons, triggers 0..1, sticks -1..1 (up positive).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub buttons: u32,
    pub left_trigger: f32,
    pub right_trigger: f32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> usize;
    fn GetWindowThreadProcessId(window: usize, process: *mut u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const i8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
}

type XInputGetState = unsafe extern "system" fn(u32, *mut [u8; 16]) -> u32;

fn xinput() -> Option<XInputGetState> {
    static F: OnceLock<Option<usize>> = OnceLock::new();
    let f = (*F.get_or_init(|| {
        // SAFETY: plain loads with NUL-terminated names.
        unsafe {
            let m = [c"xinput1_4.dll", c"xinput9_1_0.dll"].iter().map(|n| LoadLibraryA(n.as_ptr())).find(|m| !m.is_null())?;
            let f = GetProcAddress(m, c"XInputGetState".as_ptr());
            (!f.is_null()).then_some(f as usize)
        }
    }))?;
    // SAFETY: XInputGetState's signature.
    Some(unsafe { std::mem::transmute::<usize, XInputGetState>(f) })
}

/// Whether one of this process's windows has the focus.
pub fn focused() -> bool {
    let mut pid = 0;
    // SAFETY: plain queries.
    unsafe {
        let w = GetForegroundWindow();
        w != 0 && GetWindowThreadProcessId(w, &mut pid) != 0 && pid == GetCurrentProcessId()
    }
}

fn down(key: u8) -> bool {
    // SAFETY: a plain query.
    unsafe { GetAsyncKeyState(key as i32) as u16 & 0x8000 != 0 }
}

fn stick(v: i16) -> f32 {
    const DEAD: f32 = 7849.0;
    let f = v as f32;
    if f.abs() < DEAD { 0.0 } else { (f.signum() * (f.abs() - DEAD) / (32767.0 - DEAD)).clamp(-1.0, 1.0) }
}

const KEY_BUTTONS: &[(u32, &[u8])] = &[
    (A, &[0x0D, 0x10]),
    (B, &[0x08, b'R']),
    (X, &[0x20]),
    (Y, &[b'F']),
    (LB, &[b'Q', 0x09]),
    (RB, &[b'E']),
    (LS, &[0x11]),
    (RS, &[b'C', 0x04]),
    (MENU, &[0x1B, b'P']),
    (VIEW, &[b'V', b'M']),
    (UP, &[0x26]),
    (DOWN, &[0x28]),
    (LEFT, &[0x25]),
    (RIGHT, &[0x27]),
];

/// The mouse's motion since the last sample turns the right stick (aiming and the camera): counts per second
/// times this, clamped to the stick's range (`LARP_MOUSE_SENSITIVITY`, default 0.0012).
fn sensitivity() -> f32 {
    static S: OnceLock<f32> = OnceLock::new();
    *S.get_or_init(|| std::env::var("LARP_MOUSE_SENSITIVITY").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0012))
}

/// The mouse's motion since the last call as stick deflection, and the wheel's notches.
fn mouse_motion() -> (f32, f32, i64) {
    use base::sync::Lock;
    static LAST: Lock<Option<(i64, i64, i64, std::time::Instant)>> = Lock::new(None);
    let m = crate::mouse::state();
    let now = std::time::Instant::now();
    let mut last = LAST.lock();
    let out = match *last {
        Some((x, y, w, t)) => {
            let dt = now.duration_since(t).as_secs_f32().clamp(0.004, 0.1);
            let k = sensitivity() / dt;
            (((m.x - x) as f32 * k).clamp(-1.0, 1.0), (-(m.y - y) as f32 * k).clamp(-1.0, 1.0), (m.wheel_y - w) / 120)
        }
        None => (0.0, 0.0, 0),
    };
    *last = Some((m.x, m.y, m.wheel_y, now));
    out
}

pub fn sample() -> State {
    let mut s = State::default();
    if let Some(get) = xinput() {
        for slot in 0..4 {
            let mut st = [0u8; 16];
            // SAFETY: a 16-byte XINPUT_STATE: packet number, then XINPUT_GAMEPAD.
            if unsafe { get(slot, &mut st) } != 0 {
                continue;
            }
            let w = u16::from_le_bytes([st[4], st[5]]);
            for (bit, b) in [(0x1, UP), (0x2, DOWN), (0x4, LEFT), (0x8, RIGHT), (0x10, MENU), (0x20, VIEW), (0x40, LS), (0x80, RS), (0x100, LB), (0x200, RB), (0x1000, A), (0x2000, B), (0x4000, X), (0x8000, Y)] {
                if w & bit != 0 {
                    s.buttons |= b;
                }
            }
            s.left_trigger = s.left_trigger.max(st[6] as f32 / 255.0);
            s.right_trigger = s.right_trigger.max(st[7] as f32 / 255.0);
            let i = |k: usize| i16::from_le_bytes([st[k], st[k + 1]]);
            let pick = |cur: f32, v: f32| if v.abs() > cur.abs() { v } else { cur };
            s.left_x = pick(s.left_x, stick(i(8)));
            s.left_y = pick(s.left_y, stick(i(10)));
            s.right_x = pick(s.right_x, stick(i(12)));
            s.right_y = pick(s.right_y, stick(i(14)));
        }
        if s != State::default() {
            base::device::used_keyboard(false);
        }
    }
    let pad = s;
    if focused() {
        let aiming = grabbed();
        for &(b, keys) in KEY_BUTTONS {
            if keys.iter().any(|&k| down(k)) {
                s.buttons |= b;
            }
        }
        if aiming && down(0x02) {
            s.left_trigger = 1.0;
        }
        if aiming && down(0x01) {
            s.right_trigger = 1.0;
        }
        let axis = |minus: u8, plus: u8| (down(plus) as i32 - down(minus) as i32) as f32;
        let (lx, ly) = (axis(b'A', b'D'), axis(b'S', b'W'));
        if lx != 0.0 || ly != 0.0 {
            (s.left_x, s.left_y) = (lx, ly);
        }
        let (mx, my, wheel) = mouse_motion();
        let (mx, my) = if aiming { (mx, my) } else { (0.0, 0.0) };
        let my = my + wheel_push(wheel);
        if mx != 0.0 || my != 0.0 {
            (s.right_x, s.right_y) = ((s.right_x + mx).clamp(-1.0, 1.0), (s.right_y + my).clamp(-1.0, 1.0));
        }
        if s != pad {
            base::device::used_keyboard(true);
        }
        crate::mouse::capture(GRAB.load(std::sync::atomic::Ordering::Relaxed) != FREE);
    } else {
        GRAB.store(FREE, std::sync::atomic::Ordering::Relaxed);
        crate::mouse::capture(false);
    }
    s.buttons |= scripted();
    let held: Vec<u8> = crate::mouse::scripted().iter().map(|k| k.virtual_key).collect();
    for &(b, keys) in KEY_BUTTONS {
        if keys.iter().any(|k| held.contains(k)) {
            s.buttons |= b;
        }
    }
    s
}

/// The mouse's hold on the cursor: free, taken by a click still held down, or aiming.
static GRAB: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(FREE);
const FREE: u8 = 0;
const TAKING: u8 = 1;
const AIMING: u8 = 2;

/// Whether the mouse aims (the cursor held in the window, hidden): from a click in the focused window (once its
/// buttons are let go, so the click is not passed on) until Alt is held or the focus leaves.
fn grabbed() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let clicked = down(0x01) || down(0x02);
    let next = match GRAB.load(Relaxed) {
        _ if down(0x12) => FREE,
        FREE if clicked => TAKING,
        TAKING if !clicked => AIMING,
        g => g,
    };
    GRAB.store(next, Relaxed);
    next == AIMING
}

/// The wheel's notches as the right stick pushed up or down, a twentieth of a second a notch.
fn wheel_push(notches: i64) -> f32 {
    use base::sync::Lock;
    static HELD: Lock<Option<(f32, std::time::Instant)>> = Lock::new(None);
    let now = std::time::Instant::now();
    let mut held = HELD.lock();
    if notches != 0 {
        let from = held.filter(|&(d, until)| d == notches.signum() as f32 && until > now).map_or(now, |(_, until)| until);
        *held = Some((notches.signum() as f32, from + std::time::Duration::from_millis(50 * notches.unsigned_abs())));
    }
    match *held {
        Some((d, until)) if until > now => d,
        _ => 0.0,
    }
}

/// Test runs (`LARP_PRESS=A@38,MENU@45.5`): each button held for a fifth of a second at that many seconds after
/// start, focused or not.
fn scripted() -> u32 {
    static PRESSES: std::sync::OnceLock<Vec<(u32, f64)>> = std::sync::OnceLock::new();
    let presses = PRESSES.get_or_init(|| {
        let names = [("A", A), ("B", B), ("X", X), ("Y", Y), ("MENU", MENU), ("VIEW", VIEW), ("UP", UP), ("DOWN", DOWN), ("LEFT", LEFT), ("RIGHT", RIGHT), ("LB", LB), ("RB", RB)];
        std::env::var("LARP_PRESS")
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| {
                let (name, at) = p.trim().split_once('@')?;
                Some((names.iter().find(|n| n.0.eq_ignore_ascii_case(name))?.1, at.parse().ok()?))
            })
            .collect()
    });
    let now = base::log::since_start().as_secs_f64();
    let held = presses.iter().filter(|&&(_, at)| now >= at && now < at + 0.2).fold(0, |b, &(button, _)| b | button);
    if held != 0 {
        base::log::once(&format!("press {now:.0}"), &format!("input: scripted buttons {held:#x} read by the game"));
    }
    held
}
