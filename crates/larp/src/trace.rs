//! Step-by-step trace of a game function (`LARP_TRACE=rva@seconds+seconds`, `LARP_TRACE_STEPS=n`, default 4M):
//! from the first time on, every call of that function is single-stepped by the thread that makes it until it
//! returns, and the registers before each game instruction (rax..r15, rip) are kept. Tracing stops at the step
//! budget or at the end of the window, and `larp-trace.bin` is written beside larp.dll: a 32-byte head
//! (`LARPTRC1`, image base, record count, words per record) and then the records.

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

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
const SINGLE_STEP: u32 = 0x8000_0004;
const CONTINUE: i32 = -1;
const SEARCH: i32 = 0;
const EFLAGS: usize = 0x44;
const DR6: usize = 0x68;
const RAX: usize = 0x78;
const RSP: usize = 0x98;
const RIP: usize = 0xF8;
const TRAP_FLAG: u32 = 1 << 8;
const EXECUTE_READWRITE: u32 = 0x40;
const WORDS: usize = 17;

struct Trace {
    base: usize,
    size: usize,
    address: usize,
    original: u8,
    records: *mut u64,
    capacity: usize,
    count: AtomicUsize,
    /// The thread being stepped (0: none).
    thread: AtomicU32,
    entry_rsp: AtomicUsize,
    back: AtomicUsize,
    stop: AtomicBool,
}

// SAFETY: `records` is written only by the one thread being stepped, and read after tracing stopped.
unsafe impl Sync for Trace {}
unsafe impl Send for Trace {}

static TRACE: OnceLock<Trace> = OnceLock::new();

fn image_size(base: usize) -> usize {
    // SAFETY: the mapped executable's headers.
    unsafe { ((base + ((base + 0x3C) as *const u32).read_unaligned() as usize + 0x50) as *const u32).read_unaligned() as usize }
}

pub fn install() {
    let Ok(spec) = std::env::var("LARP_TRACE") else { return };
    let parse = || -> Option<(usize, f64, f64)> {
        let (rva, window) = spec.split_once('@')?;
        let (from, length) = window.split_once('+').unwrap_or((window, "10"));
        Some((usize::from_str_radix(rva.trim().trim_start_matches("0x"), 16).ok()?, from.trim().parse().ok()?, length.trim().parse().ok()?))
    };
    let Some((rva, from, length)) = parse() else {
        log::line("trace: LARP_TRACE is rva@seconds+seconds");
        return;
    };
    let capacity = std::env::var("LARP_TRACE_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(4_000_000usize);
    let base = place::game();
    let address = base + rva;
    let mut old = 0u32;
    // SAFETY: the page holding the traced function, writable for the run so its breakpoint can be put back.
    if unsafe { VirtualProtect(address as *mut c_void, 1, EXECUTE_READWRITE, &mut old) } == 0 {
        log::line("trace: the function's page could not be made writable");
        return;
    }
    let records = Box::leak(vec![0u64; capacity * WORDS].into_boxed_slice()).as_mut_ptr();
    // SAFETY: the function's first byte, readable.
    let original = unsafe { (address as *const u8).read_volatile() };
    let trace = Trace {
        base,
        size: image_size(base),
        address,
        original,
        records,
        capacity,
        count: AtomicUsize::new(0),
        thread: AtomicU32::new(0),
        entry_rsp: AtomicUsize::new(0),
        back: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
    };
    if TRACE.set(trace).is_err() {
        return;
    }
    // SAFETY: our handler, first in line.
    unsafe { AddVectoredExceptionHandler(1, handler) };
    log::line(&format!("trace: {} from {from} s for {length} s, up to {capacity} steps", place::name(address)));
    let _ = std::thread::Builder::new().name("larp trace".into()).spawn(move || {
        let start = std::time::Instant::now();
        std::thread::sleep(Duration::from_secs_f64(from));
        arm();
        let end = Duration::from_secs_f64(from + length);
        let Some(t) = TRACE.get() else { return };
        while start.elapsed() < end && t.count.load(Ordering::Relaxed) < t.capacity {
            std::thread::sleep(Duration::from_millis(100));
        }
        t.stop.store(true, Ordering::Relaxed);
        disarm();
        std::thread::sleep(Duration::from_millis(500));
        write();
    });
}

fn arm() {
    let Some(t) = TRACE.get() else { return };
    // SAFETY: writable above.
    unsafe {
        (t.address as *mut u8).write_volatile(0xCC);
        FlushInstructionCache(GetCurrentProcess(), t.address as *const c_void, 1);
    }
}

fn disarm() {
    let Some(t) = TRACE.get() else { return };
    // SAFETY: writable above.
    unsafe {
        (t.address as *mut u8).write_volatile(t.original);
        FlushInstructionCache(GetCurrentProcess(), t.address as *const c_void, 1);
    }
}

fn write() {
    let Some(t) = TRACE.get() else { return };
    let count = t.count.load(Ordering::Relaxed).min(t.capacity);
    let path = log::beside("larp-trace.bin");
    let result = (|| -> std::io::Result<()> {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path)?);
        file.write_all(b"LARPTRC1")?;
        for word in [t.base as u64, count as u64, WORDS as u64] {
            file.write_all(&word.to_le_bytes())?;
        }
        // SAFETY: the records written before tracing stopped.
        let bytes = unsafe { std::slice::from_raw_parts(t.records as *const u8, count * WORDS * 8) };
        for piece in bytes.chunks(16 << 20) {
            file.write_all(piece)?;
        }
        file.flush()
    })();
    match result {
        Ok(()) => log::line(&format!("trace: {count} steps written to larp-trace.bin")),
        Err(e) => log::line(&format!("trace: larp-trace.bin not written: {e}")),
    }
}

/// SAFETY: `c` is the context Windows passed for the stepped thread.
unsafe fn record(t: &Trace, c: *mut u8) {
    let rip = unsafe { (c.add(RIP) as *const usize).read() };
    if rip < t.base || rip >= t.base + t.size {
        return;
    }
    let k = t.count.fetch_add(1, Ordering::Relaxed);
    if k < t.capacity {
        unsafe { std::ptr::copy_nonoverlapping(c.add(RAX) as *const u64, t.records.add(k * WORDS), WORDS) };
    }
}

extern "system" fn handler(p: *mut Pointers) -> i32 {
    let Some(t) = TRACE.get() else { return SEARCH };
    // SAFETY: Windows passes the exception's record and the thread's context.
    unsafe {
        let r = &*(*p).record;
        let c = (*p).context;
        let me = GetCurrentThreadId();
        let flags = c.add(EFLAGS) as *mut u32;
        if r.code == BREAKPOINT && r.address == t.address {
            disarm();
            (c.add(RIP) as *mut usize).write(t.address);
            if t.stop.load(Ordering::Relaxed) || t.thread.compare_exchange(0, me, Ordering::Relaxed, Ordering::Relaxed).is_err() {
                return CONTINUE;
            }
            let rsp = (c.add(RSP) as *const usize).read();
            t.entry_rsp.store(rsp, Ordering::Relaxed);
            t.back.store((rsp as *const usize).read(), Ordering::Relaxed);
            record(t, c);
            flags.write(flags.read() | TRAP_FLAG);
            return CONTINUE;
        }
        if r.code != SINGLE_STEP || t.thread.load(Ordering::Relaxed) != me {
            return SEARCH;
        }
        (c.add(DR6) as *mut usize).write(0);
        let rip = (c.add(RIP) as *const usize).read();
        let rsp = (c.add(RSP) as *const usize).read();
        let returned = rip == t.back.load(Ordering::Relaxed) && rsp > t.entry_rsp.load(Ordering::Relaxed);
        if returned || t.stop.load(Ordering::Relaxed) || t.count.load(Ordering::Relaxed) >= t.capacity {
            flags.write(flags.read() & !TRAP_FLAG);
            t.thread.store(0, Ordering::Relaxed);
            if !t.stop.load(Ordering::Relaxed) && t.count.load(Ordering::Relaxed) < t.capacity {
                arm();
            }
            return CONTINUE;
        }
        record(t, c);
        flags.write(flags.read() | TRAP_FLAG);
        CONTINUE
    }
}
