//! `GameInput.dll` (`GameInputCreate`, ordinal 1), the GameInput v0 interfaces: `IGameInput`, three devices that
//! are always connected (the gamepad, the keyboard, the mouse) and readings of them. A reading is taken fresh
//! on each call for a current one; a reading's sequence number grows when its device's state changes.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use base::com::{self, Interface, Object};
use base::sync::Lock;
use base::{guard, log};

use crate::{mouse, pad};

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const DEVICE_NOT_FOUND: i32 = 0x838A_0002u32 as i32;
const READING_NOT_FOUND: i32 = 0x838A_0003u32 as i32;
const CONNECTED: u32 = 0x3;

/// `GameInputKind`.
pub const KEYBOARD: u32 = 0x10;
pub const MOUSE: u32 = 0x20;
pub const GAMEPAD: u32 = 0x4_0000;

static INPUT: Interface = Interface {
    name: "IGameInput",
    methods: &[
        "GetCurrentTimestamp", "GetCurrentReading", "GetNextReading", "GetPreviousReading", "GetTemporalReading", "RegisterReadingCallback",
        "RegisterDeviceCallback", "RegisterSystemButtonCallback", "RegisterKeyboardLayoutCallback", "StopCallback", "UnregisterCallback",
        "CreateDispatcher", "CreateAggregateDevice", "FindDeviceFromId", "FindDeviceFromObject", "FindDeviceFromPlatformHandle",
        "FindDeviceFromPlatformString", "EnableOemDeviceSupport", "SetFocusPolicy",
    ],
};

static DEVICE: Interface = Interface {
    name: "IGameInputDevice",
    methods: &[
        "GetDeviceInfo", "GetDeviceStatus", "GetBatteryState", "CreateForceFeedbackEffect", "IsForceFeedbackMotorPoweredOn", "SetForceFeedbackMotorGain",
        "SetHapticMotorState", "SetRumbleState", "SetInputSynchronizationState", "SendInputSynchronizationHint", "PowerOff", "CreateRawDeviceReport",
        "GetRawDeviceFeature", "SetRawDeviceFeature", "SendRawDeviceOutput", "SendRawDeviceOutputWithResponse", "ExecuteRawDeviceIoControl",
        "AcquireExclusiveRawDeviceAccess",
    ],
};

static READING: Interface = Interface {
    name: "IGameInputReading",
    methods: &[
        "GetInputKind", "GetSequenceNumber", "GetTimestamp", "GetDevice", "GetRawReport", "GetControllerAxisCount", "GetControllerAxisState",
        "GetControllerButtonCount", "GetControllerButtonState", "GetControllerSwitchCount", "GetControllerSwitchState", "GetKeyCount",
        "GetKeyState", "GetMouseState", "GetTouchCount", "GetTouchState", "GetMotionState", "GetArcadeStickState", "GetFlightStickState",
        "GetGamepadState", "GetRacingWheelState", "GetUiNavigationState",
    ],
};

/// `GameInputDeviceInfo` (the game reads the id at +0x20 and the supported input at +0x68).
#[repr(C)]
pub struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    rest: [u64; 26],
}

pub struct Device {
    info: DeviceInfo,
}

#[derive(Clone)]
enum Snapshot {
    Pad(pad::State),
    Mouse(mouse::State),
    Keys(Vec<mouse::Key>),
}

pub struct Reading {
    kind: u32,
    device: usize,
    sequence: u64,
    timestamp: u64,
    snapshot: Snapshot,
}

fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn device_object(kind: u32) -> usize {
    static DEVICES: OnceLock<[usize; 3]> = OnceLock::new();
    let all = DEVICES.get_or_init(|| {
        let ours = [
            ("GetDeviceInfo", get_device_info as *const () as usize),
            ("GetDeviceStatus", get_device_status as *const () as usize),
            ("SetRumbleState", set_rumble as *const () as usize),
        ];
        let make = |kind: u32, name: &[u8], usage: u16, product: u16| {
            let mut id = [0u8; 32];
            id[..name.len()].copy_from_slice(name);
            let info = DeviceInfo {
                size: size_of::<DeviceInfo>() as u32,
                vendor: 0x045E,
                product,
                revision: 0,
                interface: 0,
                collection: 0,
                usage: [1, usage],
                versions: [0; 8],
                id,
                root_id: id,
                family: if kind == GAMEPAD { 1 } else { 2 },
                capabilities: 0,
                supported_input: kind,
                rumble_motors: 0,
                rest: [0; 26],
            };
            com::object(&DEVICE, &ours, Device { info }) as usize
        };
        [make(GAMEPAD, b"larp-gamepad", 5, 0x0B12), make(KEYBOARD, b"larp-keyboard", 6, 0), make(MOUSE, b"larp-mouse", 2, 0)]
    });
    match kind {
        k if k & GAMEPAD != 0 => all[0],
        k if k & KEYBOARD != 0 => all[1],
        _ => all[2],
    }
}

/// The device a reading of `kind` comes from, if `asked` (0: any) allows it.
fn device_for(kind: u32, asked: usize) -> Option<(u32, usize)> {
    let k = [GAMEPAD, KEYBOARD, MOUSE].into_iter().find(|k| kind & k != 0)?;
    let d = device_object(k);
    (asked == 0 || asked == d).then_some((k, d))
}

/// Each device's last state and its sequence number.
static LATEST: Lock<Vec<(u32, u64, String)>> = Lock::new(Vec::new());

fn reading(kind: u32, device: usize) -> *mut Object<Reading> {
    let snapshot = match kind {
        GAMEPAD => Snapshot::Pad(pad::sample()),
        KEYBOARD => Snapshot::Keys(mouse::keys(16)),
        _ => Snapshot::Mouse(mouse::state()),
    };
    let text = format!("{:?}", match &snapshot {
        Snapshot::Pad(s) => format!("{s:?}"),
        Snapshot::Mouse(s) => format!("{s:?}"),
        Snapshot::Keys(k) => format!("{:?}", k.iter().map(|k| k.virtual_key).collect::<Vec<_>>()),
    });
    let sequence = {
        let mut l = LATEST.lock();
        match l.iter_mut().find(|(k, _, _)| *k == kind) {
            Some((_, seq, last)) => {
                if *last != text {
                    *seq += 1;
                    *last = text;
                }
                *seq
            }
            None => {
                l.push((kind, 1, text));
                1
            }
        }
    };
    let ours = [
        ("GetInputKind", get_input_kind as *const () as usize),
        ("GetSequenceNumber", get_sequence_number as *const () as usize),
        ("GetTimestamp", get_timestamp as *const () as usize),
        ("GetDevice", get_device as *const () as usize),
        ("GetKeyCount", get_key_count as *const () as usize),
        ("GetKeyState", get_key_state as *const () as usize),
        ("GetMouseState", get_mouse_state as *const () as usize),
        ("GetGamepadState", get_gamepad_state as *const () as usize),
    ];
    com::object(&READING, &ours, Reading { kind, device, sequence, timestamp: now_us(), snapshot })
}

fn reading_of<'a>(this: *mut Object<Reading>) -> Option<&'a Reading> {
    // SAFETY: the game calls reading methods with our readings.
    unsafe { com::state(this) }.map(|r| &*r)
}

fn note_kind(what: &str, kind: u32) {
    log::once(&format!("gameinput {what} {kind:#x}"), &format!("input: the game asks for {what} of kind {kind:#x}"));
}

extern "system" fn get_current_timestamp(_this: *mut c_void) -> u64 {
    now_us()
}

extern "system" fn get_current_reading(_this: *mut c_void, kind: u32, device: usize, out: *mut *mut c_void) -> i32 {
    guard("IGameInput::GetCurrentReading", E_INVALIDARG, || {
        // SAFETY: the caller's out pointer.
        let Some(o) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        note_kind("readings", kind);
        match device_for(kind, device) {
            Some((k, d)) => {
                *o = reading(k, d) as *mut c_void;
                0
            }
            None => {
                *o = std::ptr::null_mut();
                READING_NOT_FOUND
            }
        }
    })
}

extern "system" fn get_next_reading(this: *mut c_void, reference: *mut Object<Reading>, kind: u32, device: usize, out: *mut *mut c_void) -> i32 {
    guard("IGameInput::GetNextReading", E_INVALIDARG, || {
        // SAFETY: the caller's out pointer.
        let Some(o) = (unsafe { out.as_mut() }) else { return E_INVALIDARG };
        *o = std::ptr::null_mut();
        let Some(r) = reading_of(reference) else { return E_INVALIDARG };
        let before = r.sequence;
        let hr = get_current_reading(this, kind, device, out);
        if hr == 0 && reading_of(*o as *mut Object<Reading>).is_some_and(|n| n.sequence <= before) {
            // SAFETY: the reading just made, released through its own table.
            unsafe {
                let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*(*(*o as *const *const usize)).add(2));
                release(*o);
            }
            *o = std::ptr::null_mut();
            return READING_NOT_FOUND;
        }
        hr
    })
}

extern "system" fn no_reading(_this: *mut c_void, _a: usize, _b: usize, _c: usize, out: *mut *mut c_void) -> i32 {
    // SAFETY: the caller's out pointer.
    if let Some(o) = unsafe { out.as_mut() } {
        *o = std::ptr::null_mut();
    }
    READING_NOT_FOUND
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

extern "system" fn register_reading_callback(_this: *mut c_void, _device: usize, _kind: u32, _threshold: f32, _context: usize, _callback: usize, token: *mut u64) -> i32 {
    // SAFETY: the caller's token.
    if let Some(t) = unsafe { token.as_mut() } {
        *t = TOKENS.fetch_add(1, Ordering::Relaxed);
    }
    0
}

type DeviceCallback = extern "system" fn(u64, usize, usize, u64, u32, u32);

extern "system" fn register_device_callback(_this: *mut c_void, device: usize, kind: u32, status: u32, _enumeration: u32, context: usize, callback: usize, token: *mut u64) -> i32 {
    guard("IGameInput::RegisterDeviceCallback", E_INVALIDARG, || {
        if callback == 0 {
            return E_INVALIDARG;
        }
        note_kind("device callbacks", kind);
        let t = TOKENS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's token.
        if let Some(o) = unsafe { token.as_mut() } {
            *o = t;
        }
        if status & CONNECTED != 0 {
            // SAFETY: the game's callback, with GameInputDeviceCallback's signature.
            let cb: DeviceCallback = unsafe { std::mem::transmute(callback) };
            for k in [GAMEPAD, KEYBOARD, MOUSE] {
                if kind & k != 0 && (device == 0 || device == device_object(k)) {
                    cb(t, context, device_object(k), now_us(), CONNECTED, 0);
                }
            }
        }
        0
    })
}

extern "system" fn register_other(_this: *mut c_void, _a: usize, _b: usize, _c: usize, _d: usize, token: *mut u64) -> i32 {
    // SAFETY: the caller's token.
    if let Some(t) = unsafe { token.as_mut() } {
        *t = TOKENS.fetch_add(1, Ordering::Relaxed);
    }
    0
}

extern "system" fn stop_callback(_this: *mut c_void, _token: u64) {}

extern "system" fn unregister_callback(_this: *mut c_void, _token: u64, _timeout: u64) -> bool {
    true
}

extern "system" fn not_implemented(_this: *mut c_void) -> i32 {
    E_NOTIMPL
}

extern "system" fn find_device(_this: *mut c_void, _a: usize, out: *mut usize) -> i32 {
    // SAFETY: the caller's out pointer.
    if let Some(o) = unsafe { out.as_mut() } {
        *o = 0;
    }
    DEVICE_NOT_FOUND
}

extern "system" fn ok(_this: *mut c_void) -> i32 {
    0
}

extern "system" fn set_focus_policy(_this: *mut c_void, _policy: u32) {}

extern "system" fn get_device_info(this: *mut Object<Device>) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { com::state(this) }.map_or(std::ptr::null(), |d| &d.info as *const DeviceInfo)
}

extern "system" fn get_device_status(_this: *mut Object<Device>) -> u32 {
    CONNECTED
}

extern "system" fn set_rumble(_this: *mut Object<Device>, _state: *const c_void) {}

extern "system" fn get_input_kind(this: *mut Object<Reading>) -> u32 {
    reading_of(this).map_or(0, |r| r.kind)
}

extern "system" fn get_sequence_number(this: *mut Object<Reading>, _kind: u32) -> u64 {
    reading_of(this).map_or(0, |r| r.sequence)
}

extern "system" fn get_timestamp(this: *mut Object<Reading>) -> u64 {
    reading_of(this).map_or(0, |r| r.timestamp)
}

extern "system" fn get_device(this: *mut Object<Reading>, out: *mut usize) {
    // SAFETY: the caller's out pointer.
    if let Some(o) = unsafe { out.as_mut() } {
        *o = reading_of(this).map_or(0, |r| r.device);
    }
}

extern "system" fn get_key_count(this: *mut Object<Reading>) -> u32 {
    match reading_of(this).map(|r| &r.snapshot) {
        Some(Snapshot::Keys(k)) => k.len() as u32,
        _ => 0,
    }
}

extern "system" fn get_key_state(this: *mut Object<Reading>, count: u32, out: *mut mouse::Key) -> u32 {
    guard("IGameInputReading::GetKeyState", 0, || {
        let (Some(Snapshot::Keys(k)), false) = (reading_of(this).map(|r| &r.snapshot), out.is_null()) else { return 0 };
        let n = k.len().min(count as usize);
        // SAFETY: the caller's array of `count` key states.
        unsafe { std::ptr::copy_nonoverlapping(k.as_ptr(), out, n) };
        n as u32
    })
}

extern "system" fn get_mouse_state(this: *mut Object<Reading>, out: *mut mouse::State) -> bool {
    // SAFETY: the caller's out pointer.
    match (reading_of(this).map(|r| &r.snapshot), unsafe { out.as_mut() }) {
        (Some(Snapshot::Mouse(s)), Some(o)) => {
            *o = *s;
            true
        }
        _ => false,
    }
}

extern "system" fn get_gamepad_state(this: *mut Object<Reading>, out: *mut pad::State) -> bool {
    // SAFETY: the caller's out pointer.
    match (reading_of(this).map(|r| &r.snapshot), unsafe { out.as_mut() }) {
        (Some(Snapshot::Pad(s)), Some(o)) => {
            *o = *s;
            true
        }
        _ => false,
    }
}

/// `GameInputCreate`'s address, for the import hook.
pub fn create_address() -> usize {
    game_input_create as *const () as usize
}

#[unsafe(export_name = "GameInput_1")]
extern "system" fn game_input_create(out: *mut *mut c_void) -> i32 {
    guard("GameInputCreate", E_INVALIDARG, || {
        if out.is_null() {
            return E_INVALIDARG;
        }
        mouse::start();
        static INPUT_OBJECT: OnceLock<usize> = OnceLock::new();
        let o = *INPUT_OBJECT.get_or_init(|| {
            let f = |p: *const ()| p as usize;
            let ours = [
                ("GetCurrentTimestamp", f(get_current_timestamp as *const ())),
                ("GetCurrentReading", f(get_current_reading as *const ())),
                ("GetNextReading", f(get_next_reading as *const ())),
                ("GetPreviousReading", f(no_reading as *const ())),
                ("GetTemporalReading", f(no_reading as *const ())),
                ("RegisterReadingCallback", f(register_reading_callback as *const ())),
                ("RegisterDeviceCallback", f(register_device_callback as *const ())),
                ("RegisterSystemButtonCallback", f(register_other as *const ())),
                ("RegisterKeyboardLayoutCallback", f(register_other as *const ())),
                ("StopCallback", f(stop_callback as *const ())),
                ("UnregisterCallback", f(unregister_callback as *const ())),
                ("CreateDispatcher", f(not_implemented as *const ())),
                ("CreateAggregateDevice", f(not_implemented as *const ())),
                ("FindDeviceFromId", f(find_device as *const ())),
                ("FindDeviceFromObject", f(find_device as *const ())),
                ("FindDeviceFromPlatformHandle", f(find_device as *const ())),
                ("FindDeviceFromPlatformString", f(find_device as *const ())),
                ("EnableOemDeviceSupport", f(ok as *const ())),
                ("SetFocusPolicy", f(set_focus_policy as *const ())),
            ];
            com::object(&INPUT, &ours, ()) as usize
        });
        log::once("gameinput", "input: GameInput: gamepad (controllers, keys), keyboard and mouse (raw input)");
        // SAFETY: the caller's out pointer; the object lives for the run (its references are not counted down
        // to zero by anything of ours).
        unsafe { *out = o as *mut c_void };
        0
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_info_fields_are_where_the_game_reads_them() {
        assert_eq!(std::mem::offset_of!(super::DeviceInfo, id), 0x20);
        assert_eq!(std::mem::offset_of!(super::DeviceInfo, supported_input), 0x68);
    }
}
