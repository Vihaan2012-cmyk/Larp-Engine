//! When the log goes quiet the game may be stuck: the thread that loaded us (the game's main thread) is looked
//! at every few seconds of silence and where it is logged (`game+<rva>` and its likely callers). `LARP_HANG_MS`
//! sets the silence (default 8000; 0 turns this off).

use std::ffi::c_void;
use std::time::Duration;

use base::{log, place};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn DuplicateHandle(from: *mut c_void, handle: *mut c_void, to: *mut c_void, out: *mut *mut c_void, access: u32, inherit: i32, options: u32) -> i32;
    fn SuspendThread(thread: *mut c_void) -> u32;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn GetThreadContext(thread: *mut c_void, context: *mut Context) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
    fn Thread32First(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn Thread32Next(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn ReadProcessMemory(process: isize, from: usize, to: *mut u8, size: usize, read: *mut usize) -> i32;
}

/// `THREADENTRY32`.
#[repr(C)]
struct Entry {
    size: u32,
    usage: u32,
    thread: u32,
    owner: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

const SNAPTHREAD: u32 = 4;
const THREAD_ACCESS: u32 = 0x0002 | 0x0008 | 0x0040;

const DUPLICATE_SAME_ACCESS: u32 = 2;
const CONTEXT_CONTROL_INTEGER: u32 = 0x0010_0003;
const FLAGS: usize = 0x30;
const RSP: usize = 0x98;
const RIP: usize = 0xF8;

#[repr(C, align(16))]
struct Context([u8; 0x4D0]);

struct Thread(*mut c_void);
// SAFETY: a thread handle, used from the sampler only.
unsafe impl Send for Thread {}

pub fn install() {
    let silence = std::env::var("LARP_HANG_MS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(8000);
    if silence == 0 {
        return;
    }
    let mut handle = std::ptr::null_mut();
    // SAFETY: a real handle to this (the loading) thread.
    if unsafe { DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut handle, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
        return;
    }
    let main = Thread(handle);
    let _ = std::thread::Builder::new().name("larp-hang".into()).spawn(move || {
        let main = main;
        loop {
            std::thread::sleep(Duration::from_millis(silence.min(5000)));
            if std::fs::remove_file(log::beside("larp-threads.request")).is_ok() {
                log::line("threads on request:");
                every_thread();
            }
            if let Ok(asked) = std::fs::read_to_string(log::beside("larp-peek.request")) {
                let _ = std::fs::remove_file(log::beside("larp-peek.request"));
                for line in asked.lines().filter(|l| !l.trim().is_empty()) {
                    log::line(&format!("peek {}: {}", line.trim(), peek(line)));
                }
            }
            if log::quiet_ms() >= silence {
                if let Some((rip, rsp)) = where_is(main.0) {
                    log::line(&format!("quiet {} s: main thread at {}, called from {}", log::quiet_ms() / 1000, place::name(rip), crate::crash::game_callers(rsp)));
                }
                every_thread();
            }
        }
    });
}

/// `LARP_PROFILE=1`: every 20 ms each thread's instruction is sampled; every 10 s the places most sampled
/// outside waits are logged (code in 256-byte pieces: `larp.DLL+..` resolves with addr2line).
pub fn profile() {
    if std::env::var("LARP_PROFILE").map_or(true, |v| v != "1") {
        return;
    }
    let _ = std::thread::Builder::new().name("larp-profile".into()).spawn(|| {
        let mut counts: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
        let (mut total, mut waiting) = (0u32, 0u32);
        let mut since = std::time::Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(20));
            // SAFETY: as `every_thread`.
            unsafe {
                let snap = CreateToolhelp32Snapshot(SNAPTHREAD, 0);
                if snap.is_null() || snap as isize == -1 {
                    continue;
                }
                let (me, us) = (GetCurrentThreadId(), GetCurrentProcessId());
                let mut e = Entry { size: std::mem::size_of::<Entry>() as u32, usage: 0, thread: 0, owner: 0, base_priority: 0, delta_priority: 0, flags: 0 };
                let mut more = Thread32First(snap, &mut e) != 0;
                while more {
                    if e.owner == us && e.thread != me {
                        let t = OpenThread(THREAD_ACCESS, 0, e.thread);
                        if !t.is_null() {
                            if let Some((rip, _)) = where_is(t) {
                                total += 1;
                                if place::name(rip).starts_with("ntdll") || place::name(rip).starts_with("win32u") {
                                    waiting += 1;
                                } else {
                                    *counts.entry(rip & !0xFF).or_default() += 1;
                                }
                            }
                            CloseHandle(t);
                        }
                    }
                    more = Thread32Next(snap, &mut e) != 0;
                }
                CloseHandle(snap);
            }
            if since.elapsed() >= Duration::from_secs(10) {
                let mut top: Vec<(usize, u32)> = counts.drain().collect();
                top.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
                let busy = total - waiting;
                let lines: Vec<String> = top.iter().take(30).map(|&(a, n)| format!("  {:5.1}% {}", 100.0 * n as f64 / busy.max(1) as f64, place::name(a))).collect();
                log::line(&format!("profile: {busy} of {total} thread samples busy; busiest places:\n{}", lines.join("\n")));
                (total, waiting) = (0, 0);
                since = std::time::Instant::now();
            }
        }
    });
}

/// Where every other thread of the game is (those with the game's code on their stack), once a quiet spell.
fn every_thread() {
    // SAFETY: a snapshot of this process's threads, each looked at while held.
    unsafe {
        let snap = CreateToolhelp32Snapshot(SNAPTHREAD, 0);
        if snap.is_null() || snap as isize == -1 {
            return;
        }
        let (me, us) = (GetCurrentThreadId(), GetCurrentProcessId());
        let mut e = Entry { size: std::mem::size_of::<Entry>() as u32, usage: 0, thread: 0, owner: 0, base_priority: 0, delta_priority: 0, flags: 0 };
        let mut lines = Vec::new();
        let mut more = Thread32First(snap, &mut e) != 0;
        while more {
            if e.owner == us && e.thread != me {
                let t = OpenThread(THREAD_ACCESS, 0, e.thread);
                if !t.is_null() {
                    let walked = frames(t);
                    if walked.iter().any(|&a| place::in_game_code(a)) {
                        let names: Vec<String> = walked.iter().map(|&a| place::name(a)).collect();
                        lines.push(format!("  thread {}: {}", e.thread, names.join(" < ")));
                    }
                    CloseHandle(t);
                }
            }
            more = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        log::line(&format!("threads in the game's code:\n{}", lines.join("\n")));
    }
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *mut c_void;
    fn RtlVirtualUnwind(kind: u32, base: u64, pc: u64, entry: *mut c_void, context: *mut Context, data: *mut *mut c_void, frame: *mut u64, pointers: *mut c_void) -> *mut c_void;
}

/// The thread's call stack (return addresses, innermost first, up to 24), walked with the modules' unwind data
/// from a context read while it was held. Meant for waiting threads (their stacks hold still).
fn frames(thread: *mut c_void) -> Vec<usize> {
    let mut c = Box::new(Context([0; 0x4D0]));
    c.0[FLAGS..FLAGS + 4].copy_from_slice(&CONTEXT_CONTROL_INTEGER.to_le_bytes());
    // SAFETY: the thread is held only around the context read.
    let ok = unsafe {
        if SuspendThread(thread) == u32::MAX {
            return Vec::new();
        }
        let ok = GetThreadContext(thread, &mut *c) != 0;
        ResumeThread(thread);
        ok
    };
    if !ok {
        return Vec::new();
    }
    unwind(c)
}

/// The call stack from a full x64 `CONTEXT` (0x4D0 bytes at `context`): return addresses, innermost first.
pub(crate) fn unwound(context: *const u8) -> Vec<usize> {
    let mut c = Box::new(Context([0; 0x4D0]));
    // SAFETY: Windows' CONTEXT of an exception, copied.
    unsafe { std::ptr::copy_nonoverlapping(context, c.0.as_mut_ptr(), 0x4D0) };
    unwind(c)
}

fn unwind(mut c: Box<Context>) -> Vec<usize> {
    let word = |c: &Context, at: usize| u64::from_le_bytes(c.0[at..at + 8].try_into().unwrap());
    let mut out = Vec::new();
    for _ in 0..24 {
        let pc = word(&c, RIP);
        if pc == 0 {
            break;
        }
        out.push(pc as usize);
        let mut base = 0u64;
        // SAFETY: unwind data lookups and a virtual unwind of our copy of the context.
        unsafe {
            let entry = RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut());
            if entry.is_null() {
                let rsp = word(&c, RSP);
                let mut ret = 0u64;
                let mut n = 0usize;
                if ReadProcessMemory(-1, rsp as usize, &mut ret as *mut u64 as *mut u8, 8, &mut n) == 0 {
                    break;
                }
                c.0[RIP..RIP + 8].copy_from_slice(&ret.to_le_bytes());
                c.0[RSP..RSP + 8].copy_from_slice(&(rsp + 8).to_le_bytes());
            } else {
                let mut data = std::ptr::null_mut();
                let mut frame = 0u64;
                RtlVirtualUnwind(0, base, pc, entry, &mut *c, &mut data, &mut frame, std::ptr::null_mut());
            }
        }
    }
    out
}

/// `larp-peek.request`, one look a line: a start (`g+<hex>` in the game, or `<hex>`), then `*` (follow the
/// pointer there), `+<hex>` or `-<hex>`, and `#<count>` (bytes shown, default 64, at most 4096).
fn peek(line: &str) -> String {
    let mut at = 0usize;
    let mut count = 64usize;
    let read = |at: usize, out: &mut [u8]| {
        let mut n = 0usize;
        // SAFETY: a checked read of this process's memory.
        unsafe { ReadProcessMemory(-1, at, out.as_mut_ptr(), out.len(), &mut n) != 0 }
    };
    for word in line.split_whitespace() {
        let hex = |w: &str| usize::from_str_radix(w.trim_start_matches("0x"), 16).ok();
        if let Some(rest) = word.strip_prefix("g+") {
            at = place::game() + hex(rest).unwrap_or(0);
        } else if word == "*" {
            let mut b = [0u8; 8];
            if !read(at, &mut b) {
                return format!("{at:#x} unreadable");
            }
            at = usize::from_le_bytes(b);
        } else if let Some(rest) = word.strip_prefix('+') {
            at = at.wrapping_add(hex(rest).unwrap_or(0));
        } else if let Some(rest) = word.strip_prefix('-') {
            at = at.wrapping_sub(hex(rest).unwrap_or(0));
        } else if let Some(rest) = word.strip_prefix('#') {
            count = rest.parse().unwrap_or(64).min(4096);
        } else if let Some(v) = hex(word) {
            at = v;
        }
    }
    let mut bytes = vec![0u8; count];
    if !read(at, &mut bytes) {
        return format!("{at:#x} unreadable");
    }
    let rows: Vec<String> = bytes.chunks(16).enumerate().map(|(k, row)| {
        let words: Vec<String> = row.chunks(8).map(|w| { let mut b = [0u8; 8]; b[..w.len()].copy_from_slice(w); format!("{:016x}", u64::from_le_bytes(b)) }).collect();
        format!("  +{:03x}: {}", k * 16, words.join(" "))
    }).collect();
    format!("{at:#x}\n{}", rows.join("\n"))
}

/// The thread's instruction and stack pointers, read while it is held (nothing that can lock in between).
fn where_is(thread: *mut c_void) -> Option<(usize, usize)> {
    let mut c = Box::new(Context([0; 0x4D0]));
    c.0[FLAGS..FLAGS + 4].copy_from_slice(&CONTEXT_CONTROL_INTEGER.to_le_bytes());
    // SAFETY: the thread is held only around the context read.
    let ok = unsafe {
        if SuspendThread(thread) == u32::MAX {
            return None;
        }
        let ok = GetThreadContext(thread, &mut *c) != 0;
        ResumeThread(thread);
        ok
    };
    let word = |at: usize| usize::from_le_bytes(c.0[at..at + 8].try_into().unwrap());
    ok.then(|| (word(RIP), word(RSP)))
}
