//! Diagnostics only (`LARP_SCREENS=seconds`, off by default): closes a screen whose scene (flow graph) has run to
//! its end without asking to close. The boot's start screen waits for A like that, by design; before the game's
//! GameInput import reached ours it never got one. Every screen's done check (`fn_31f7c0`, a slot of each screen
//! class's table) is wrapped: once a screen's scene has stopped, nothing is pending on it, no result was set and
//! its child task is done, and that has stayed so for the given time, the screen is asked to close through its own
//! exit slot, as its finish message would; the game's own done check then sees the scene's result and closes it.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base::{log, place, sync::Lock};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
}

const DONE_CHECK: usize = 0x31F7C0;
const GRAPH_RUNNING: usize = 0x45E630;
const CHILD_DONE: usize = 0x31F820;
const EXIT_SLOT: usize = 0x40;
/// How long a screen must look stopped for.
const SETTLED: u64 = 0;
const READWRITE: u32 = 0x04;

type DoneCheck = extern "system" fn(*mut u8) -> u8;
type Running = extern "system" fn(u32, *mut u8) -> u8;
type ChildDone = extern "system" fn(*mut u8) -> u8;
type Exit = extern "system" fn(*mut u8) -> u8;

static ORIGINAL: OnceLock<usize> = OnceLock::new();

fn settled() -> Duration {
    static WAIT: OnceLock<Duration> = OnceLock::new();
    *WAIT.get_or_init(|| Duration::from_secs(std::env::var("LARP_SCREENS").ok().and_then(|v| v.parse().ok()).unwrap_or(SETTLED)))
}
/// Per screen: since when it has looked stopped (None: already asked to close).
static STOPPED: Lock<Option<HashMap<usize, Option<Instant>>>> = Lock::new(None);

pub fn install() {
    if settled().is_zero() {
        return;
    }
    let game = place::game();
    let target = (game + DONE_CHECK) as u64;
    let mut slots = 0;
    for (start, size) in read_only_data(game) {
        let words = start as *mut u64;
        for k in 0..size / 8 {
            // SAFETY: inside the game's mapped read-only data.
            unsafe {
                if words.add(k).read() != target {
                    continue;
                }
                let at = words.add(k);
                let mut old = 0u32;
                if VirtualProtect(at as *mut c_void, 8, READWRITE, &mut old) != 0 {
                    at.write(done as *const () as usize as u64);
                    VirtualProtect(at as *mut c_void, 8, old, &mut old);
                    slots += 1;
                }
            }
        }
    }
    let _ = ORIGINAL.set(game + DONE_CHECK);
    log::line(&format!("screens: done check wrapped in {slots} screen tables"));
}

/// The image's `.rdata` section(s): (address, size).
fn read_only_data(game: usize) -> Vec<(usize, usize)> {
    // SAFETY: the mapped executable's headers.
    unsafe {
        let pe = game + ((game + 0x3C) as *const u32).read_unaligned() as usize;
        let count = ((pe + 6) as *const u16).read_unaligned() as usize;
        let optional = ((pe + 20) as *const u16).read_unaligned() as usize;
        (0..count)
            .map(|k| pe + 24 + optional + 40 * k)
            .filter(|&s| std::slice::from_raw_parts(s as *const u8, 8).starts_with(b".rdata"))
            .map(|s| (game + ((s + 12) as *const u32).read_unaligned() as usize, ((s + 8) as *const u32).read_unaligned() as usize))
            .collect()
    }
}

extern "system" fn done(screen: *mut u8) -> u8 {
    // SAFETY: the game's done check.
    let original: DoneCheck = unsafe { std::mem::transmute(ORIGINAL.get().copied().unwrap_or(place::game() + DONE_CHECK)) };
    if !screen.is_null() {
        base::error::kept(|| settle(screen));
    }
    original(screen)
}

fn stopped(screen: *mut u8) -> bool {
    let game = place::game();
    // SAFETY: the screen object the game passed and the scene it holds, read as the game's own code reads them.
    unsafe {
        let scene = (screen.add(0x50) as *const *mut u8).read();
        if scene.is_null() || screen.add(0x6C).read() != 0 {
            return false;
        }
        let running: Running = std::mem::transmute(game + GRAPH_RUNNING);
        if running((scene.add(0xFC) as *const u32).read(), (scene.add(0x100) as *const *mut u8).read()) != 0 {
            return false;
        }
        if !(scene.add(0x108) as *const *mut u8).read().is_null() || (scene.add(0x114) as *const u32).read() != 0 {
            return false;
        }
        let child: ChildDone = std::mem::transmute(game + CHILD_DONE);
        child((screen.add(0x10) as *const *mut u8).read()) != 0
    }
}

fn settle(screen: *mut u8) {
    let key = screen as usize;
    let stopped = stopped(screen);
    {
        let mut map = STOPPED.lock();
        let map = map.get_or_insert_with(HashMap::new);
        let since = match map.get(&key) {
            Some(None) => return,
            Some(Some(since)) if stopped => *since,
            _ => {
                if stopped {
                    map.insert(key, Some(Instant::now()));
                } else {
                    map.remove(&key);
                }
                return;
            }
        };
        if since.elapsed() < settled() {
            return;
        }
        map.insert(key, None);
    }
    // SAFETY: the screen's own table and its exit slot, called with the screen as the game calls it.
    unsafe {
        let table = (screen as *const *const usize).read();
        let exit: Exit = std::mem::transmute(table.add(EXIT_SLOT / 8).read());
        log::line(&format!("screens: {} (table {}) stopped without closing; asked to close", place::name(key), place::name(table as usize)));
        exit(screen);
    }
}
