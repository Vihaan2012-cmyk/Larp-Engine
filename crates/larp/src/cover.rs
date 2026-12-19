//! Which game functions ever run (`LARP_COVER=1`), for finding where execution stops: every function start the
//! executable's exception table lists gets a one-shot `int3` before the game starts; the first time a function
//! runs its time, thread and caller (the return address at entry) are recorded and its first byte is put back,
//! so each function costs one exception and then runs as it was. `larp-cover.tsv` beside larp.dll is rewritten
//! every two seconds: `rva  milliseconds  thread  caller rva`, one line per function that ran.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use base::{log, place};

use crate::crash::{AddVectoredExceptionHandler, Pointers};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetCurrentThreadId() -> u32;
}

const BREAKPOINT: u32 = 0x8000_0003;
const CONTINUE: i32 = -1;
const SEARCH: i32 = 0;
const RIP: usize = 0xF8;
const RSP: usize = 0x98;
const EXECUTE_READWRITE: u32 = 0x40;

struct Table {
    base: usize,
    starts: Vec<u32>,
    originals: Vec<u8>,
    /// Per function: milliseconds since install + 1 when it first ran (0: not yet).
    first: Vec<AtomicU32>,
    /// Per function: thread id << 32 | caller rva.
    who: Vec<AtomicU64>,
    since: Instant,
}

static TABLE: OnceLock<Table> = OnceLock::new();

fn u32_at(at: usize) -> u32 {
    // SAFETY: inside the mapped executable image.
    unsafe { (at as *const u32).read_unaligned() }
}

/// The function starts of the executable's exception table, sorted and unique.
fn starts(base: usize) -> Vec<u32> {
    let pe = base + u32_at(base + 0x3C) as usize;
    let directory = pe + 0x18 + 0x70 + 3 * 8;
    let (rva, size) = (u32_at(directory) as usize, u32_at(directory + 4) as usize);
    let mut out: Vec<u32> = (0..size / 12).map(|k| u32_at(base + rva + k * 12)).filter(|&s| s != 0).collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn install() {
    if !std::env::var("LARP_COVER").is_ok_and(|v| v == "1") {
        return;
    }
    let base = place::game();
    let starts = starts(base);
    let (low, high) = match (starts.first(), starts.last()) {
        (Some(&l), Some(&h)) => (l as usize, h as usize + 1),
        _ => return,
    };
    let mut old = 0u32;
    // SAFETY: the game's code, writable for the run so breakpoints can be put back from the handler.
    if unsafe { VirtualProtect((base + low) as *mut c_void, high - low, EXECUTE_READWRITE, &mut old) } == 0 {
        log::line("cover: the game's code could not be made writable");
        return;
    }
    let originals: Vec<u8> = starts
        .iter()
        .map(|&s| {
            let at = (base + s as usize) as *mut u8;
            // SAFETY: a function's first byte, writable above.
            unsafe {
                let byte = at.read_volatile();
                at.write_volatile(0xCC);
                byte
            }
        })
        .collect();
    // SAFETY: the code just changed.
    unsafe { FlushInstructionCache(GetCurrentProcess(), (base + low) as *const c_void, high - low) };
    let count = starts.len();
    let table = Table {
        base,
        originals,
        first: (0..count).map(|_| AtomicU32::new(0)).collect(),
        who: (0..count).map(|_| AtomicU64::new(0)).collect(),
        starts,
        since: Instant::now(),
    };
    if TABLE.set(table).is_err() {
        return;
    }
    // SAFETY: our handler, first in line (ahead of the crash handler, which steps over the game's own int3s).
    unsafe { AddVectoredExceptionHandler(1, handler) };
    log::line(&format!("cover: {count} function starts watched; larp-cover.tsv every 2 s"));
    let _ = std::thread::Builder::new().name("larp cover".into()).spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        write();
    });
}

fn write() {
    let Some(t) = TABLE.get() else { return };
    let mut text = String::with_capacity(1 << 20);
    for (k, &s) in t.starts.iter().enumerate() {
        let first = t.first[k].load(Ordering::Relaxed);
        if first == 0 {
            continue;
        }
        let who = t.who[k].load(Ordering::Relaxed);
        text.push_str(&format!("{s:x}\t{}\t{}\t{:x}\n", first - 1, who >> 32, who as u32));
    }
    let path = log::beside("larp-cover.tsv");
    let temporary = path.with_extension("tsv.part");
    if std::fs::write(&temporary, text).is_ok() {
        let _ = std::fs::rename(&temporary, &path);
    }
}

extern "system" fn handler(p: *mut Pointers) -> i32 {
    let Some(t) = TABLE.get() else { return SEARCH };
    // SAFETY: Windows passes the exception's record and the thread's context.
    unsafe {
        let r = &*(*p).record;
        if r.code != BREAKPOINT || r.address < t.base {
            return SEARCH;
        }
        let rva = r.address - t.base;
        let Ok(k) = t.starts.binary_search(&(rva as u32)) else { return SEARCH };
        let at = r.address as *mut u8;
        if at.read_volatile() == 0xCC {
            at.write_volatile(t.originals[k]);
            FlushInstructionCache(GetCurrentProcess(), at as *const c_void, 1);
        }
        let ms = t.since.elapsed().as_millis() as u32 + 1;
        if t.first[k].compare_exchange(0, ms, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            let c = (*p).context;
            let ret = ((c.add(RSP) as *const usize).read() as *const usize).read();
            let caller = if ret >= t.base { (ret - t.base).min(u32::MAX as usize) as u32 } else { 0 };
            t.who[k].store((GetCurrentThreadId() as u64) << 32 | caller as u64, Ordering::Relaxed);
        }
        let c = (*p).context;
        (c.add(RIP) as *mut usize).write(r.address);
        CONTINUE
    }
}
