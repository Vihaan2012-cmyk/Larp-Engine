//! What the game's code does that a PC process cannot take as is: its soft asserts (`int3`) are stepped over
//! as on a console with no debugger, so is its hang watchdog's deliberate crash, `clzero`, `monitorx` and `mwaitx` (AMD only) are done by hand, and faults are logged with the game
//! address (`game+<rva>`, the `fn_<rva>` names of the decompile) before Windows ends the process.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use base::{log, place};

const BREAKPOINT: u32 = 0x8000_0003;
const DEBUG_PRINT: u32 = 0x4001_0006;
const DEBUG_PRINT_WIDE: u32 = 0x4001_000A;
const ACCESS_VIOLATION: u32 = 0xC000_0005;
const ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
const PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
const STACK_OVERFLOW: u32 = 0xC000_00FD;
const CONTINUE_EXECUTION: i32 = -1;
const CONTINUE_SEARCH: i32 = 0;
/// Soft asserts logged before they are only counted.
const ASSERTS_LOGGED: u32 = 64;

#[repr(C)]
pub(crate) struct Record {
    pub(crate) code: u32,
    flags: u32,
    next: *mut Record,
    pub(crate) address: usize,
    count: u32,
    information: [usize; 15],
}

#[repr(C)]
pub(crate) struct Pointers {
    pub(crate) record: *mut Record,
    pub(crate) context: *mut u8,
}

/// `CONTEXT` offsets (x64): Rax, Rsp, Rip.
const RAX: usize = 0x78;
const RSP: usize = 0x98;
const RIP: usize = 0xF8;

#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn AddVectoredExceptionHandler(first: u32, handler: extern "system" fn(*mut Pointers) -> i32) -> *mut c_void;
    fn ExitProcess(code: u32) -> !;
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
}

static ASSERTS: AtomicU32 = AtomicU32::new(0);

extern "system" fn handler(p: *mut Pointers) -> i32 {
    base::error::kept(|| handle(p))
}

fn handle(p: *mut Pointers) -> i32 {
    // SAFETY: Windows passes the exception's record and the thread's context.
    unsafe {
        let r = &*(*p).record;
        let context = (*p).context;
        let rip = context.add(RIP) as *mut usize;
        match r.code {
            DEBUG_PRINT => {
                let text = std::slice::from_raw_parts(r.information[1] as *const u8, r.information[0].saturating_sub(1));
                log::line(&format!("game: {}", String::from_utf8_lossy(text).trim_end()));
                CONTINUE_SEARCH
            }
            DEBUG_PRINT_WIDE => {
                let text = std::slice::from_raw_parts(r.information[1] as *const u16, r.information[0].saturating_sub(1));
                log::line(&format!("game: {}", String::from_utf16_lossy(text).trim_end()));
                CONTINUE_SEARCH
            }
            BREAKPOINT => {
                let n = ASSERTS.fetch_add(1, Ordering::Relaxed);
                if n < ASSERTS_LOGGED {
                    log::line(&format!("soft assert at {} (stepped over)", place::name(*rip)));
                }
                *rip += 1;
                CONTINUE_EXECUTION
            }
            ILLEGAL_INSTRUCTION | PRIVILEGED_INSTRUCTION if let Some(wait) = amd_wait(*rip) => {
                // Rewritten in place, so the game's spin loops do not come here again: `monitorx` becomes a nop,
                // `mwaitx` (wait for a store, or a while) a `pause`.
                let with: [u8; 3] = if wait { [0xF3, 0x90, 0x90] } else { [0x0F, 0x1F, 0x00] };
                let mut old = 0u32;
                if VirtualProtect(*rip as *mut c_void, 3, 0x40, &mut old) != 0 {
                    std::ptr::copy_nonoverlapping(with.as_ptr(), *rip as *mut u8, 3);
                    VirtualProtect(*rip as *mut c_void, 3, old, &mut old);
                    FlushInstructionCache(-1isize as *mut c_void, *rip as *const c_void, 3);
                } else {
                    *rip += 3;
                }
                CONTINUE_EXECUTION
            }
            ILLEGAL_INSTRUCTION | PRIVILEGED_INSTRUCTION if is_clzero(*rip) => {
                let line = *(context.add(RAX) as *const usize) & !63;
                std::ptr::write_bytes(line as *mut u8, 0, 64);
                *rip += 3;
                CONTINUE_EXECUTION
            }
            ACCESS_VIOLATION if is_hang_crash(*rip) => {
                let n = HANGS.fetch_add(1, Ordering::Relaxed);
                if n % 30 == 0 {
                    log::line(&format!("the game's hang watchdog at {} found a thread late ({} times; stepped over)", place::name(*rip), n + 1));
                }
                *rip += HANG_CRASH.len() + 4;
                CONTINUE_EXECUTION
            }
            ACCESS_VIOLATION | ILLEGAL_INSTRUCTION | PRIVILEGED_INSTRUCTION | STACK_OVERFLOW => {
                let detail = if r.code == ACCESS_VIOLATION { format!(" ({} {:#x})", if r.information[0] == 1 { "writing" } else { "reading" }, r.information[1]) } else { String::new() };
                let callers = game_callers(*(context.add(RSP) as *const usize));
                log::line(&format!("fault {:#x} at {}{detail}, called from {callers}", r.code, place::name(*rip)));
                // The game's own crash reporter writes a dump to the console's temporary drive and can hang
                // there with its window up: the run ends here instead.
                ExitProcess(r.code)
            }
            _ => CONTINUE_SEARCH,
        }
    }
}

/// Words on the stack that point into the game's code: the likely return addresses, innermost first.
pub(crate) fn game_callers(rsp: usize) -> String {
    place::callers(rsp, 8)
}

static HANGS: AtomicU32 = AtomicU32::new(0);

/// The game's watchdog ends the game when a thread misses its check-ins for a while, by `mov dword [0], code`
/// (the code below). On PC a frame can be that late while the driver builds pipelines or pages memory; the
/// write is stepped over and the game goes on.
const HANG_CRASH: [u8; 7] = [0xC7, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00];
const HANG_CODE: u32 = 0x4D8B_D421;

fn is_hang_crash(at: usize) -> bool {
    // SAFETY: the faulting instruction's bytes are readable code.
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, HANG_CRASH.len() + 4) };
    bytes[..HANG_CRASH.len()] == HANG_CRASH && u32::from_le_bytes(bytes[HANG_CRASH.len()..].try_into().unwrap_or_default()) == HANG_CODE
}

/// `monitorx` (`0F 01 FA`: Some(false)) or `mwaitx` (`0F 01 FB`: Some(true)), AMD only.
fn amd_wait(at: usize) -> Option<bool> {
    // SAFETY: the faulting instruction's bytes are readable code.
    match unsafe { std::slice::from_raw_parts(at as *const u8, 3) } {
        [0x0F, 0x01, 0xFA] => Some(false),
        [0x0F, 0x01, 0xFB] => Some(true),
        _ => None,
    }
}

/// `clzero` is `0F 01 FC`.
fn is_clzero(at: usize) -> bool {
    // SAFETY: the faulting instruction's bytes are readable code.
    unsafe { std::slice::from_raw_parts(at as *const u8, 3) == [0x0F, 0x01, 0xFC] }
}

pub fn install() {
    // SAFETY: registers our handler ahead of the game's own.
    unsafe { AddVectoredExceptionHandler(1, handler) };
}
