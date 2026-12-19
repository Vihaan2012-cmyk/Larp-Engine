//! The Xbox's CPU has AMD's SSE4a (`extrq`, `insertq`); Intel CPUs do not, and run into an illegal-instruction fault
//! there. Each such fault is answered here: the instruction is decoded, done on the thread's saved registers, and
//! the thread goes on after it.

use std::sync::atomic::{AtomicU64, Ordering};

use base::{log, place};

use crate::crash::{AddVectoredExceptionHandler, Pointers};

const ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
const CONTINUE: i32 = -1;
const SEARCH: i32 = 0;
const RIP: usize = 0xF8;
const XMM: usize = 0x1A0;

static DONE: AtomicU64 = AtomicU64::new(0);

pub fn install() {
    // SAFETY: our handler, first in line.
    unsafe { AddVectoredExceptionHandler(1, handler) };
}

/// One decoded instruction: what to do, the registers it names, its immediates and its length.
struct Op {
    insert: bool,
    reg: usize,
    rm: usize,
    immediate: Option<(u32, u32)>,
    length: usize,
}

fn decode(code: &[u8; 16]) -> Option<Op> {
    let prefix = code[0];
    if prefix != 0x66 && prefix != 0xF2 {
        return None;
    }
    let mut at = 1;
    let rex = if code[at] & 0xF0 == 0x40 {
        at += 1;
        code[at - 1]
    } else {
        0
    };
    if code[at] != 0x0F || (code[at + 1] != 0x78 && code[at + 1] != 0x79) {
        return None;
    }
    let with_immediate = code[at + 1] == 0x78;
    let modrm = code[at + 2];
    if modrm >> 6 != 3 {
        return None;
    }
    at += 3;
    let reg = ((modrm >> 3) & 7) as usize | if rex & 4 != 0 { 8 } else { 0 };
    let rm = (modrm & 7) as usize | if rex & 1 != 0 { 8 } else { 0 };
    let immediate = with_immediate.then(|| (code[at] as u32 & 63, code[at + 1] as u32 & 63));
    if with_immediate {
        at += 2;
    }
    Some(Op { insert: prefix == 0xF2, reg, rm, immediate, length: at })
}

fn mask(bits: u32) -> u64 {
    if bits == 0 || bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 }
}

/// SAFETY: `c` is a thread context Windows passed.
unsafe fn xmm(c: *mut u8, k: usize) -> *mut [u64; 2] {
    unsafe { c.add(XMM + 16 * k) as *mut [u64; 2] }
}

fn run(op: &Op, c: *mut u8) {
    // SAFETY: the saved registers of the faulting thread.
    unsafe {
        if op.insert {
            // insertq xmm(reg), xmm(rm)[, length, index]
            let source = *xmm(c, op.rm);
            let (length, index) = op.immediate.unwrap_or(((source[1] & 63) as u32, ((source[1] >> 8) & 63) as u32));
            let length = if length == 0 { 64 } else { length };
            let field = mask(length) << index;
            let dest = &mut *xmm(c, op.reg);
            dest[0] = (dest[0] & !field) | ((source[0] << index) & field);
        } else if let Some((length, index)) = op.immediate {
            // extrq xmm(rm), length, index
            let dest = &mut *xmm(c, op.rm);
            dest[0] = (dest[0] >> index) & mask(length);
        } else {
            // extrq xmm(reg), xmm(rm)
            let control = (*xmm(c, op.rm))[0];
            let (length, index) = ((control & 63) as u32, ((control >> 8) & 63) as u32);
            let dest = &mut *xmm(c, op.reg);
            dest[0] = (dest[0] >> index) & mask(length);
        }
    }
}

extern "system" fn handler(p: *mut Pointers) -> i32 {
    // SAFETY: Windows passes the exception's record and the thread's context.
    unsafe {
        let r = &*(*p).record;
        if r.code != ILLEGAL_INSTRUCTION {
            return SEARCH;
        }
        let c = (*p).context;
        let rip = (c.add(RIP) as *const usize).read();
        let mut code = [0u8; 16];
        std::ptr::copy_nonoverlapping(rip as *const u8, code.as_mut_ptr(), 16);
        let Some(op) = decode(&code) else { return SEARCH };
        run(&op, c);
        (c.add(RIP) as *mut usize).write(rip + op.length);
        let n = DONE.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            base::error::kept(|| log::line(&format!("sse4a: {} {n} times so far, at {}", if op.insert { "insertq" } else { "extrq" }, place::name(rip))));
        }
        CONTINUE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_faulting_insertq() {
        let mut code = [0u8; 16];
        code[..6].copy_from_slice(&[0xF2, 0x0F, 0x78, 0xC1, 0x10, 0x10]);
        let op = decode(&code).unwrap();
        assert!(op.insert && op.reg == 0 && op.rm == 1 && op.immediate == Some((16, 16)) && op.length == 6);
    }

    #[test]
    fn inserts_and_extracts_fields() {
        let mut c = vec![0u8; 0x4D0];
        let p = c.as_mut_ptr();
        unsafe {
            *xmm(p, 0) = [0xAAAA_BBBB_CCCC_DDDD, 7];
            *xmm(p, 1) = [0x1234, 9];
        }
        run(&Op { insert: true, reg: 0, rm: 1, immediate: Some((16, 16)), length: 6 }, p);
        assert_eq!(unsafe { (*xmm(p, 0))[0] }, 0xAAAA_BBBB_1234_DDDD);
        run(&Op { insert: false, reg: 0, rm: 0, immediate: Some((16, 16)), length: 6 }, p);
        assert_eq!(unsafe { (*xmm(p, 0))[0] }, 0x1234);
    }
}
