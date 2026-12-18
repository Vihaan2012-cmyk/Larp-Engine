//! The game's `clzero`s (AMD only) rewritten as jumps to code of ours that zeroes the same 64-byte line, so a
//! loop clearing memory with them runs at full speed instead of trapping once a line (the crash handler still
//! catches any this table does not know). Each site's moved instructions are checked before it is patched.

use std::ffi::c_void;

use base::{log, place};

mod sites {
    include!("clzero_sites.rs");
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
}

const MEM_COMMIT_RESERVE: u32 = 0x3000;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// Zeroes the line holding `[rax]`, keeping every register and flag: pushfq; push rcx; mov rcx, rax;
/// and rcx, -64; eight `mov qword [rcx+8k], 0`; pop rcx; popfq.
fn zero_line() -> Vec<u8> {
    let mut c = vec![0x9C, 0x51, 0x48, 0x89, 0xC1, 0x48, 0x83, 0xE1, 0xC0];
    for k in 0..8u8 {
        c.extend_from_slice(&[0x48, 0xC7, 0x41, 8 * k, 0, 0, 0, 0]);
    }
    c.extend_from_slice(&[0x59, 0x9D]);
    c
}

/// Executable memory within ±2 GiB of `near`, for rel32 jumps both ways.
fn near_alloc(near: usize, size: usize) -> Option<usize> {
    let step = 64 << 10;
    for k in 1..(1usize << 14) {
        for at in [near.checked_sub(k * step), near.checked_add(0x0B00_0000 + k * step)].into_iter().flatten() {
            let at = at & !(step - 1);
            // SAFETY: fresh memory at a free address, or nothing.
            let p = unsafe { VirtualAlloc(at as *mut c_void, size, MEM_COMMIT_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
            if p != 0 {
                return Some(p);
            }
        }
    }
    None
}

fn rel32(from_end: usize, to: usize) -> Option<[u8; 4]> {
    i32::try_from(to as i64 - from_end as i64).ok().map(i32::to_le_bytes)
}

pub fn install() {
    let game = place::game();
    let body = zero_line();
    let Some(mut tramp) = near_alloc(game, 64 << 10) else {
        log::line("patch: no memory near the game for clzero trampolines (they trap instead)");
        return;
    };
    let mut done = 0;
    for &(rva, moved) in sites::SITES {
        let site = game + rva as usize;
        let len = 3 + moved.len();
        // SAFETY: the game's code at a site from our table, read and (when it matches) rewritten.
        unsafe {
            let here = std::slice::from_raw_parts(site as *const u8, len);
            if here[..3] != [0x0F, 0x01, 0xFC] || &here[3..] != moved || len < 5 {
                log::once(&format!("clzero {rva:#x}"), &format!("patch: clzero site game+{rva:#x} is not as expected (left to trap)"));
                continue;
            }
            let mut code = body.clone();
            code.extend_from_slice(moved);
            code.push(0xE9);
            let back_from = tramp + code.len() + 4;
            let Some(back) = rel32(back_from, site + len) else { continue };
            code.extend_from_slice(&back);
            let Some(to) = rel32(site + 5, tramp) else { continue };
            std::ptr::copy_nonoverlapping(code.as_ptr(), tramp as *mut u8, code.len());
            let mut old = 0u32;
            if VirtualProtect(site as *mut c_void, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                continue;
            }
            let mut patch = vec![0xE9];
            patch.extend_from_slice(&to);
            patch.resize(len, 0x90);
            std::ptr::copy_nonoverlapping(patch.as_ptr(), site as *mut u8, len);
            VirtualProtect(site as *mut c_void, len, old, &mut old);
            FlushInstructionCache(-1isize as *mut c_void, site as *const c_void, len);
            tramp += code.len().next_multiple_of(16);
            done += 1;
        }
    }
    log::line(&format!("patch: {done} of {} clzero sites jump to our line zeroing", sites::SITES.len()));
}

#[cfg(test)]
mod tests {
    /// The trampoline body zeroes exactly the 64-byte line holding `[rax]` and keeps rcx.
    #[test]
    fn the_line_is_zeroed_and_registers_kept() {
        let mut code = super::zero_line();
        code.push(0xC3);
        // SAFETY: executable memory of ours holding the body and a ret, called with rax pointing into a buffer.
        unsafe {
            let exec = super::VirtualAlloc(std::ptr::null_mut(), 4096, super::MEM_COMMIT_RESERVE, super::PAGE_EXECUTE_READWRITE) as *mut u8;
            std::ptr::copy_nonoverlapping(code.as_ptr(), exec, code.len());
            #[repr(align(64))]
            struct Lines([u8; 192]);
            let mut buf = Lines([0xFF; 192]);
            let target = buf.0.as_mut_ptr().add(64 + 8);
            let mut rcx: u64 = 0x1234_5678;
            std::arch::asm!("call {f}", f = in(reg) exec, in("rax") target, inout("rcx") rcx, clobber_abi("C"));
            assert_eq!(rcx, 0x1234_5678);
            assert!(buf.0[..64].iter().all(|&b| b == 0xFF));
            assert!(buf.0[64..128].iter().all(|&b| b == 0));
            assert!(buf.0[128..].iter().all(|&b| b == 0xFF));
        }
    }
}
