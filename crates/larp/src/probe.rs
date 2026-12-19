//! Hardware breakpoints on the game, for finding out what runs (`LARP_BREAK=3c052d0,w:9166060,x:2350ff0:20`, up to four
//! RVAs, or addresses from 4 GiB up; `w:` watches writes to the 4 bytes there instead of running code; `x:RVA:OFF`
//! becomes, at its first hit, a write watch on the object its first argument points at, `OFF` bytes in; `x:RVA:PATH` with a
//! path such as `rdi+100>10` watches `[rdi+0x100]+0x10`): every thread's debug registers point at them
//! (threads made later are found once a second), and each hit is logged with its unwound callers at 1, 2, 4, 8,
//! ... hits and at each new direct caller, the game going on at once.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use base::{log, place};

use crate::crash::{AddVectoredExceptionHandler, Pointers};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
    fn Thread32First(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn Thread32Next(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
    fn SuspendThread(thread: *mut c_void) -> u32;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn GetThreadContext(thread: *mut c_void, context: *mut Context) -> i32;
    fn SetThreadContext(thread: *mut c_void, context: *const Context) -> i32;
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

#[repr(C, align(16))]
struct Context([u8; 0x4D0]);

const SNAPTHREAD: u32 = 4;
const THREAD_ACCESS: u32 = 0x0002 | 0x0008 | 0x0010;
const CONTEXT_DEBUG_REGISTERS: u32 = 0x0010_0010;
const SINGLE_STEP: u32 = 0x8000_0004;
const CONTINUE: i32 = -1;
const SEARCH: i32 = 0;
const FLAGS: usize = 0x30;
const EFLAGS: usize = 0x44;
const DR0: usize = 0x48;
const RCX: usize = 0x80;
const DR6: usize = 0x68;
const DR7: usize = 0x70;
const RESUME_FLAG: u32 = 1 << 16;

struct Points {
    count: usize,
    addresses: [AtomicUsize; 4],
    writes: [AtomicBool; 4],
    /// `x:` points not yet moved to their write watch.
    follow: [AtomicBool; 4],
    paths: [Option<Path>; 4],
    hits: [AtomicU64; 4],
    /// Bumped whenever a point moves: every thread is armed again.
    generation: AtomicU64,
}

impl Points {
    fn address(&self, k: usize) -> usize {
        self.addresses[k].load(Ordering::Relaxed)
    }

    fn write(&self, k: usize) -> bool {
        self.writes[k].load(Ordering::Relaxed)
    }

    fn dr7(&self) -> usize {
        let mut dr7 = 0usize;
        for k in 0..self.count {
            dr7 |= 1 << (2 * k);
            if self.write(k) {
                dr7 |= 0b1101 << (16 + 4 * k);
            }
        }
        dr7
    }
}

/// A register, an offset, then for each `>off` a pointer read there plus that offset.
#[derive(Clone)]
struct Path {
    register: usize,
    steps: Vec<usize>,
}

impl Path {
    fn parse(s: &str) -> Option<Path> {
        let hex = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
        let mut parts = s.split('>');
        let first = parts.next()?;
        let (reg, off) = first.split_once('+').unwrap_or((first, "0"));
        let (register, first) = match register(reg.trim()) {
            Some(r) => (r, hex(off)?),
            None => (RCX, hex(first)?),
        };
        let steps = std::iter::once(Some(first)).chain(parts.map(hex)).collect::<Option<Vec<_>>>()?;
        Some(Path { register, steps })
    }

    /// The address the path names in this context (None if a pointer on the way cannot be read).
    fn address(&self, c: *mut u8) -> Option<usize> {
        // SAFETY: the context Windows passed.
        let mut at = unsafe { (c.add(self.register) as *const usize).read() }.wrapping_add(self.steps[0]);
        for &step in &self.steps[1..] {
            let mut value = 0usize;
            // SAFETY: a checked read.
            if unsafe { ReadProcessMemory(-1, at, &mut value as *mut usize as *mut u8, 8, std::ptr::null_mut()) } == 0 {
                return None;
            }
            at = value.wrapping_add(step);
        }
        Some(at)
    }
}

fn register(name: &str) -> Option<usize> {
    Some(match name {
        "rax" => RCX - 8,
        "rcx" => RCX,
        "rdx" => RCX + 8,
        "rbx" => RCX + 16,
        "rsp" => RCX + 0x18,
        "rbp" => RCX + 0x20,
        "rsi" => RCX + 0x28,
        "rdi" => RCX + 0x30,
        "r8" => RCX + 0x38,
        "r9" => RCX + 0x40,
        "r10" => RCX + 0x48,
        "r11" => RCX + 0x50,
        "r12" => RCX + 0x58,
        "r13" => RCX + 0x60,
        "r14" => RCX + 0x68,
        "r15" => RCX + 0x70,
        _ => return None,
    })
}

static POINTS: OnceLock<Points> = OnceLock::new();
/// (point, direct caller and the first argument's vtable) seen: each new one is logged.
static CALLERS: base::sync::Lock<std::collections::BTreeSet<(usize, usize)>> = base::sync::Lock::new(std::collections::BTreeSet::new());

/// Diagnostics only: `LARP_POKE=rva=byte@seconds,...` writes each byte into the game's image that many seconds after
/// start (to try out what a flag the game waits on would change).
fn pokes() {
    let Ok(list) = std::env::var("LARP_POKE") else { return };
    let game = place::game();
    let parsed: Vec<(usize, u8, f64)> = list
        .split(',')
        .filter_map(|p| {
            let (at, rest) = p.split_once('=')?;
            let (value, when) = rest.split_once('@')?;
            Some((game + usize::from_str_radix(at.trim().trim_start_matches("0x"), 16).ok()?, u8::from_str_radix(value.trim().trim_start_matches("0x"), 16).ok()?, when.trim().parse().ok()?))
        })
        .collect();
    let _ = std::thread::Builder::new().name("larp poke".into()).spawn(move || {
        let start = std::time::Instant::now();
        for (at, value, when) in parsed {
            let left = when - start.elapsed().as_secs_f64();
            if left > 0.0 {
                std::thread::sleep(std::time::Duration::from_secs_f64(left));
            }
            // SAFETY: a byte of the game's own data the user named, written as the game would.
            unsafe { (at as *mut u8).write_volatile(value) };
            log::line(&format!("probe: poked {value:#x} into {}", place::name(at)));
        }
    });
}

/// Diagnostics only: `LARP_DUMP=rva:len@seconds,...` logs that many bytes of the game's image (as 8-byte words)
/// that many seconds after start, plus the 16 bytes each word that looks like an address points at.
fn dumps() {
    let Ok(list) = std::env::var("LARP_DUMP") else { return };
    let game = place::game();
    let parsed: Vec<(usize, usize, f64)> = list
        .split(',')
        .filter_map(|p| {
            let (at, rest) = p.split_once(':')?;
            let (len, when) = rest.split_once('@')?;
            Some((game + usize::from_str_radix(at.trim().trim_start_matches("0x"), 16).ok()?, usize::from_str_radix(len.trim().trim_start_matches("0x"), 16).ok()?, when.trim().parse().ok()?))
        })
        .collect();
    let _ = std::thread::Builder::new().name("larp dump".into()).spawn(move || {
        let start = std::time::Instant::now();
        let word = |at: usize| {
            let mut v = 0usize;
            // SAFETY: a checked read.
            let ok = unsafe { ReadProcessMemory(-1, at, &mut v as *mut usize as *mut u8, 8, std::ptr::null_mut()) } != 0;
            ok.then_some(v)
        };
        for (at, len, when) in parsed {
            let left = when - start.elapsed().as_secs_f64();
            if left > 0.0 {
                std::thread::sleep(std::time::Duration::from_secs_f64(left));
            }
            let mut lines = Vec::new();
            for off in (0..len).step_by(8) {
                let Some(v) = word(at + off) else { break };
                let pointed = (v > 0x10000 && v % 4 == 0).then(|| (word(v), word(v + 8))).filter(|(a, _)| a.is_some());
                lines.push(match pointed {
                    Some((a, b)) => format!("  +{off:#05x} {v:#018x} -> {:#x} {:#x}", a.unwrap_or(0), b.unwrap_or(0)),
                    None => format!("  +{off:#05x} {v:#018x}"),
                });
            }
            log::line(&format!("probe: dump of {}:\n{}", place::name(at), lines.join("\n")));
        }
    });
}

pub fn install() {
    pokes();
    dumps();
    let Ok(list) = std::env::var("LARP_BREAK") else { return };
    let game = place::game();
    let hex = |s: &str| usize::from_str_radix(s.trim_start_matches("0x"), 16).ok();
    let parsed: Vec<(usize, bool, Option<Path>)> = list
        .split(',')
        .filter_map(|s| {
            let s = s.trim();
            if let Some(x) = s.strip_prefix("x:") {
                let (at, path) = x.split_once(':')?;
                return Some((game + hex(at)?, false, Some(Path::parse(path)?)));
            }
            let (s, write) = s.strip_prefix("w:").map_or((s, false), |s| (s, true));
            hex(s).map(|n| (if n >= 1 << 32 { n } else { game + n }, write, None))
        })
        .take(4)
        .collect();
    if parsed.is_empty() {
        return;
    }
    log::line(&format!("probe: breakpoints at {}", parsed.iter().map(|&(a, _, _)| place::name(a)).collect::<Vec<_>>().join(", ")));
    let points = Points {
        count: parsed.len(),
        addresses: std::array::from_fn(|k| AtomicUsize::new(parsed.get(k).map_or(0, |p| p.0))),
        writes: std::array::from_fn(|k| AtomicBool::new(parsed.get(k).is_some_and(|p| p.1))),
        follow: std::array::from_fn(|k| AtomicBool::new(parsed.get(k).is_some_and(|p| p.2.is_some()))),
        paths: std::array::from_fn(|k| parsed.get(k).and_then(|p| p.2.clone())),
        hits: Default::default(),
        generation: AtomicU64::new(0),
    };
    let _ = POINTS.set(points);
    // SAFETY: our handler, first in line.
    unsafe { AddVectoredExceptionHandler(1, handler) };
    let _ = std::thread::Builder::new().name("larp probe".into()).spawn(|| {
        let mut armed = HashSet::new();
        let mut generation = 0;
        loop {
            let now = POINTS.get().map_or(0, |p| p.generation.load(Ordering::Relaxed));
            if now != generation {
                armed.clear();
                generation = now;
            }
            arm_new_threads(&mut armed);
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

fn arm_new_threads(armed: &mut HashSet<u32>) {
    let Some(points) = POINTS.get() else { return };
    let dr7 = points.dr7();
    // SAFETY: each thread of this process, held while its debug registers are set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(SNAPTHREAD, 0);
        if snap.is_null() || snap as isize == -1 {
            return;
        }
        let (me, us) = (GetCurrentThreadId(), GetCurrentProcessId());
        let mut e = Entry { size: size_of::<Entry>() as u32, usage: 0, thread: 0, owner: 0, base_priority: 0, delta_priority: 0, flags: 0 };
        let mut more = Thread32First(snap, &mut e) != 0;
        while more {
            if e.owner == us && e.thread != me && armed.insert(e.thread) {
                let t = OpenThread(THREAD_ACCESS, 0, e.thread);
                if !t.is_null() {
                    SuspendThread(t);
                    let mut c = Box::new(Context([0; 0x4D0]));
                    (c.0.as_mut_ptr().add(FLAGS) as *mut u32).write(CONTEXT_DEBUG_REGISTERS);
                    if GetThreadContext(t, &mut *c) != 0 {
                        for k in 0..points.count {
                            (c.0.as_mut_ptr().add(DR0 + 8 * k) as *mut usize).write(points.address(k));
                        }
                        (c.0.as_mut_ptr().add(DR7) as *mut usize).write(dr7);
                        SetThreadContext(t, &*c);
                    }
                    ResumeThread(t);
                    CloseHandle(t);
                }
            }
            more = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
}

/// `LARP_BREAK_DEREF=PATH` (as `x:`'s, e.g. `rdi+ac` or `rcx+100>10`): the 8 bytes at that address at every hit,
/// logged and counted as new whenever it is a new one.
fn deref(c: *mut u8) -> Option<usize> {
    static SPEC: OnceLock<Option<Path>> = OnceLock::new();
    let path = SPEC.get_or_init(|| Path::parse(&std::env::var("LARP_BREAK_DEREF").ok()?)).as_ref()?;
    let at = path.address(c)?;
    let mut value = 0usize;
    // SAFETY: a checked read.
    unsafe { ReadProcessMemory(-1, at, &mut value as *mut usize as *mut u8, 8, std::ptr::null_mut()) };
    Some(value)
}

extern "system" fn handler(p: *mut Pointers) -> i32 {
    let Some(points) = POINTS.get() else { return SEARCH };
    // SAFETY: Windows passes the exception's record and the thread's context.
    unsafe {
        let r = &*(*p).record;
        if r.code != SINGLE_STEP {
            return SEARCH;
        }
        let c = (*p).context;
        let dr6 = (c.add(DR6) as *const usize).read();
        let Some(k) = (0..points.count).find(|&k| dr6 & (1 << k) != 0 && (points.write(k) || points.address(k) == r.address)) else { return SEARCH };
        let target = if points.follow[k].load(Ordering::Relaxed) { points.paths[k].as_ref().and_then(|p| p.address(c)) } else { None };
        if let Some(at) = target {
            points.follow[k].store(false, Ordering::Relaxed);
            let at = at & !3;
            points.addresses[k].store(at, Ordering::Relaxed);
            points.writes[k].store(true, Ordering::Relaxed);
            points.generation.fetch_add(1, Ordering::Relaxed);
            (c.add(DR0 + 8 * k) as *mut usize).write(at);
            (c.add(DR7) as *mut usize).write(points.dr7());
            let mut value = 0u32;
            ReadProcessMemory(-1, at, &mut value as *mut u32 as *mut u8, 4, std::ptr::null_mut());
            base::error::kept(|| log::line(&format!("probe: {} first ran: watching writes at {at:#x} (now {value:#x})", place::name(r.address))));
            (c.add(DR6) as *mut usize).write(0);
            let flags = c.add(EFLAGS) as *mut u32;
            flags.write(flags.read() | RESUME_FLAG);
            return CONTINUE;
        }
        let n = points.hits[k].fetch_add(1, Ordering::Relaxed) + 1;
        let frames = crate::hang::unwound(c);
        let caller = frames.get(1).copied().unwrap_or(0);
        let mut table = 0usize;
        ReadProcessMemory(-1, (c.add(RCX) as *const usize).read(), &mut table as *mut usize as *mut u8, 8, std::ptr::null_mut());
        let deref = deref(c);
        let fresh = {
            let mut seen = CALLERS.lock();
            seen.len() < 4096 && seen.insert((k, caller.wrapping_mul(31) ^ table ^ deref.unwrap_or(0).wrapping_mul(1_000_003)))
        };
        if n.is_power_of_two() || fresh {
            let stack: Vec<String> = frames.into_iter().skip(1).take(24).map(place::name).collect();
            let what = if points.write(k) {
                let value = (points.address(k) as *const u32).read_volatile();
                format!("{} written ({value:#x}) at {}", place::name(points.address(k)), place::name(r.address))
            } else {
                let rcx = (c.add(RCX) as *const usize).read();
                let rdx = (c.add(RCX + 8) as *const usize).read();
                let mut second = 0usize;
                ReadProcessMemory(-1, rdx, &mut second as *mut usize as *mut u8, 8, std::ptr::null_mut());
                let (rsi, rdi) = ((c.add(RCX + 0x28) as *const usize).read(), (c.add(RCX + 0x30) as *const usize).read());
                let (r8, r9) = ((c.add(RCX + 0x38) as *const usize).read(), (c.add(RCX + 0x40) as *const usize).read());
                let mut payload = 0usize;
                ReadProcessMemory(-1, rcx + 8, &mut payload as *mut usize as *mut u8, 8, std::ptr::null_mut());
                let rax = (c.add(RCX - 8) as *const usize).read();
                format!("{} (rax {rax:#x}, rcx {} -> {} +8 {payload:#x}, rdx {} -> {}, r8 {r8:#x}, r9 {r9:#x}, rsi {rsi:#x}, rdi {rdi:#x})", place::name(r.address), place::name(rcx), place::name(table), place::name(rdx), place::name(second))
            };
            let what = match deref {
                Some(v) => format!("{what} [deref {}]", place::name(v)),
                None => what,
            };
            base::error::kept(|| log::line(&format!("probe: {what} hit {n} times, from {}", stack.join(" < "))));
        }
        (c.add(DR6) as *mut usize).write(0);
        let flags = c.add(EFLAGS) as *mut u32;
        flags.write(flags.read() | RESUME_FLAG);
        CONTINUE
    }
}
