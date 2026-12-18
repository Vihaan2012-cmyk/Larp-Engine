//! A few bytes of code per thing not written yet, so each names itself: the thunk saves the call's four
//! register arguments, then calls `handler(n, &args, return address)` in a frame of its own and returns its
//! answer.
//!
//! ```text
//! sub rsp, 0x48            ; home space for the handler, the four arguments, alignment
//! mov [rsp+0x20], rcx
//! mov [rsp+0x28], rdx
//! mov [rsp+0x30], r8
//! mov [rsp+0x38], r9
//! lea rdx, [rsp+0x20]      ; the arguments
//! mov r8, [rsp+0x48]       ; the caller's return address
//! mov ecx, n
//! mov rax, handler
//! call rax
//! add rsp, 0x48
//! ret
//! ```

use std::ffi::c_void;

use crate::sync::Lock;

const SIZE: usize = 64;
const PAGE: usize = 1 << 16;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

pub type Handler = extern "C" fn(n: u32, args: *const [u64; 4], caller: u64) -> u64;

static PAGES: Lock<(usize, usize)> = Lock::new((0, PAGE));

fn code(n: u32, handler: Handler) -> Vec<u8> {
    let mut c = vec![0x48, 0x83, 0xEC, 0x48];
    c.extend_from_slice(&[0x48, 0x89, 0x4C, 0x24, 0x20]);
    c.extend_from_slice(&[0x48, 0x89, 0x54, 0x24, 0x28]);
    c.extend_from_slice(&[0x4C, 0x89, 0x44, 0x24, 0x30]);
    c.extend_from_slice(&[0x4C, 0x89, 0x4C, 0x24, 0x38]);
    c.extend_from_slice(&[0x48, 0x8D, 0x54, 0x24, 0x20]);
    c.extend_from_slice(&[0x4C, 0x8B, 0x44, 0x24, 0x48]);
    c.push(0xB9);
    c.extend_from_slice(&n.to_le_bytes());
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(handler as usize as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    c.extend_from_slice(&[0x48, 0x83, 0xC4, 0x48]);
    c.push(0xC3);
    c
}

/// A thunk passing `n` to `handler`; 0 if no executable memory could be had.
pub fn thunk(n: u32, handler: Handler) -> usize {
    let mut page = PAGES.lock();
    if page.0 == 0 || page.1 + SIZE > PAGE {
        // SAFETY: fresh memory for code.
        let fresh = unsafe { VirtualAlloc(std::ptr::null_mut(), PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) } as usize;
        if fresh == 0 {
            return 0;
        }
        *page = (fresh, 0);
    }
    let at = page.0 + page.1;
    page.1 += SIZE;
    let code = code(n, handler);
    debug_assert!(code.len() <= SIZE);
    // SAFETY: the thunk's bytes lie in our executable page.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn echo(n: u32, args: *const [u64; 4], caller: u64) -> u64 {
        // SAFETY: the thunk passes its saved arguments.
        let a = unsafe { *args };
        assert_ne!(caller, 0);
        n as u64 * 1000 + a[0] + a[1] * 10 + a[2] * 100 + a[3] * 1000_000
    }

    #[test]
    fn thunks_pass_number_arguments_and_answer() {
        let t = thunk(7, echo);
        let f: extern "system" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(t) };
        assert_eq!(f(1, 2, 3, 4), 7000 + 1 + 20 + 300 + 4_000_000);
    }
}
