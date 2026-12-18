//! The game's own movie objects, watched (`LARP_MOVIE_WATCH=1`): `BinkGetFrameBuffersInfo` is given a description
//! inside the object (`object + 0x58`, the same one `BinkRegisterFrameBuffers` gets), so each opened movie's object
//! is known; its playback fields, its slot in the game's movie table and what holds movies back are logged
//! whenever they change.

use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

/// The description's place in the game's movie object.
const DESCRIPTION: usize = 0x58;
/// Fields shown: (offset, name).
const FIELDS: [(usize, &str); 9] = [
    (0x1c4, "state"),
    (0x1c7, "shown"),
    (0x1b8, "buffers wanted"),
    (0x1b4, "1b4"),
    (0x1b6, "1b6"),
    (0x198, "198"),
    (0x1e4, "1e4"),
    (0x1e5, "1e5"),
    (0x1e8, "1e8"),
];

/// The game's movie slots: table, count (RVAs) and slot size; a slot's movie object is at +8.
const SLOTS: usize = 0x9165b98;
const SLOT_COUNT: usize = 0x9187418;
const SLOT_SIZE: usize = 0x940;
/// Slot fields shown: (offset, size, name).
const SLOT_FIELDS: [(usize, usize, &str); 8] = [
    (0x4f8, 4, "flags"),
    (0x4c8, 4, "id"),
    (0x4f0, 4, "synced to"),
    (0x50c, 1, "50c"),
    (0x50d, 1, "50d"),
    (0x5f2, 1, "5f2"),
    (0x8ae, 1, "8ae"),
    (0x571, 1, "571"),
];
/// Globals that hold a movie back from being shown (RVAs).
const GLOBALS: [usize; 4] = [0xabbe2e0, 0xabbe2e1, 0x7446278, 0xab42e38];

/// The tables a slot's movie target is looked up in: (count, first entry) RVAs; 0x90-byte entries, id at +0,
/// flags at +0x75, the target at +0x58.
const TARGETS: [(usize, usize); 2] = [(0x7660be4, 0x7660be8), (0x765f9dc, 0x765f9e0)];
const TARGET_SIZE: usize = 0x90;

fn targets() -> String {
    let base = game();
    TARGETS
        .iter()
        .map(|&(count, first)| {
            let n = read(base + count, 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or_default()) as usize);
            let entries: Vec<String> = (0..n.min(16))
                .filter_map(|k| {
                    let e = read(base + first + k * TARGET_SIZE, TARGET_SIZE)?;
                    let id = u32::from_le_bytes(e[0..4].try_into().ok()?);
                    let target = u64::from_le_bytes(e[0x58..0x60].try_into().ok()?);
                    Some(format!("{id:#x}/{:#x}/{target:#x}", e[0x75]))
                })
                .collect();
            format!("[{n}: {}]", entries.join(" "))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

static OBJECTS: Mutex<Vec<(usize, usize, Vec<u8>)>> = Mutex::new(Vec::new());

fn read(at: usize, size: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; size];
    // SAFETY: a checked read of our own process.
    unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, bytes.as_mut_ptr().cast(), size, None) }.ok()?;
    Some(bytes)
}

fn fields(object: usize) -> Option<Vec<u8>> {
    let bytes = read(object, 0x200)?;
    Some(FIELDS.iter().map(|&(o, _)| bytes[o]).collect())
}

/// The game described movie `handle` into `description`: its object is watched from here on.
pub fn described(handle: usize, description: usize) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("LARP_MOVIE_WATCH").is_ok_and(|v| v == "1")) {
        return;
    }
    let object = description.wrapping_sub(DESCRIPTION);
    let mut objects = OBJECTS.lock().unwrap_or_else(|p| p.into_inner());
    if objects.iter().any(|&(o, _, _)| o == object) {
        return;
    }
    let first = objects.is_empty();
    objects.push((object, handle, Vec::new()));
    drop(objects);
    base::log::line(&format!("movies: movie {handle:#x} is the game's object {object:#x}"));
    if first {
        let _ = std::thread::Builder::new().name("larp movie watch".into()).spawn(watch);
    }
}

fn game() -> usize {
    // SAFETY: the executable's own module.
    unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.map_or(0, |h| h.0 as usize)
}

/// The slot holding `object` and its fields, as text.
fn slot(object: usize) -> Option<String> {
    let base = game();
    let count = u32::from_le_bytes(read(base + SLOT_COUNT, 4)?.try_into().ok()?) as usize;
    for k in 0..count.min(64) {
        let at = base + SLOTS + k * SLOT_SIZE;
        let bytes = read(at, SLOT_SIZE)?;
        if usize::from_le_bytes(bytes[8..16].try_into().ok()?) != object {
            continue;
        }
        let fields: Vec<String> = SLOT_FIELDS
            .iter()
            .map(|&(o, n, name)| {
                let v = bytes[o..o + n].iter().rev().fold(0u64, |v, &b| v << 8 | b as u64);
                format!("{name} {v:#x}")
            })
            .collect();
        return Some(format!("slot {k}: {}", fields.join(", ")));
    }
    None
}

fn globals() -> String {
    let base = game();
    let flags = GLOBALS.iter().map(|&g| format!("{:#x}={}", g, read(base + g, 1).map_or(-1, |b| b[0] as i32))).collect::<Vec<_>>().join(" ");
    format!("{flags}; targets {}", targets())
}

fn watch() {
    let mut seen = String::new();
    let mut slots: Vec<String> = Vec::new();
    loop {
        let g = globals();
        if g != seen {
            base::log::line(&format!("movies: globals {g}"));
            seen = g;
        }
        std::thread::sleep(Duration::from_millis(50));
        let mut objects = OBJECTS.lock().unwrap_or_else(|p| p.into_inner());
        slots.resize(objects.len(), String::new());
        for (k, (object, _, _)) in objects.iter().enumerate() {
            let now = slot(*object).unwrap_or_else(|| "no slot".into());
            if now != slots[k] {
                base::log::line(&format!("movies: object {object:#x} {now}"));
                slots[k] = now;
            }
        }
        for (object, handle, last) in objects.iter_mut() {
            let Some(now) = fields(*object) else { continue };
            if now != *last {
                let text: Vec<String> = FIELDS.iter().zip(&now).map(|(&(_, name), v)| format!("{name} {v}")).collect();
                base::log::line(&format!("movies: object of {handle:#x}: {}", text.join(", ")));
                *last = now;
            }
        }
    }
}
