//! A logging stand-in for the PC runtime's interfaces: each interface the game gets from `QueryApiImpl` is
//! wrapped in an object whose every slot logs the call (interface, slot, two arguments, caller; the first few
//! times) and then jumps to the PC runtime's own method with every register as the game left it.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;

use base::{log, place};

/// Slots each wrapped interface forwards (more than any runtime interface has).
const SLOTS: usize = 96;
/// Calls of one slot logged before it goes quiet.
const LOGGED: u32 = 6;

#[repr(C)]
struct Proxy {
    table: *const usize,
    real: *mut c_void,
}

/// What a trampoline tells the logger: the interface's name and the slot.
struct Site {
    key: String,
    slot: usize,
}

static COUNTS: Mutex<Option<HashMap<(usize, usize), u32>>> = Mutex::new(None);

extern "system" fn note(site: *const Site, a: usize, b: usize, caller: usize) {
    // SAFETY: a site of ours, kept for good.
    let s = unsafe { &*site };
    let n = {
        let mut c = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let e = c.get_or_insert_with(HashMap::new).entry((site as usize, s.slot)).or_default();
        *e += 1;
        *e
    };
    if n <= LOGGED && s.slot > 2 {
        let name = crate::names::NAMES.iter().find(|(g, k, _)| *g == s.key && *k == s.slot).map_or("?", |(_, _, n)| n);
        log::line(&format!("runtime call {name} ({} slot {}) ({a:#x}, {b:#x}) from {}{}", s.key, s.slot, place::name(caller), if n == LOGGED { " (quiet from here)" } else { "" }));
    }
}

/// One trampoline: saves the argument registers, logs, restores them, then jumps to the real object's method.
fn trampoline(site: *const Site, slot: usize) -> Vec<u8> {
    let mut c: Vec<u8> = vec![0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xEC, 0x68];
    for (k, off) in [0x20u8, 0x30, 0x40, 0x50].iter().enumerate() {
        c.extend_from_slice(&[0x0F, 0x11, 0x44 | (k as u8) << 3, 0x24, *off]);
    }
    c.extend_from_slice(&[0x4C, 0x8B, 0x8C, 0x24, 0x88, 0, 0, 0]);
    c.extend_from_slice(&[0x48, 0xB9]);
    c.extend_from_slice(&(site as u64).to_le_bytes());
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(note as *const () as usize as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    for (k, off) in [0x20u8, 0x30, 0x40, 0x50].iter().enumerate() {
        c.extend_from_slice(&[0x0F, 0x10, 0x44 | (k as u8) << 3, 0x24, *off]);
    }
    c.extend_from_slice(&[0x48, 0x83, 0xC4, 0x68, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    c.extend_from_slice(&[0x48, 0x8B, 0x49, 0x08, 0x48, 0x8B, 0x01, 0xFF, 0xA0]);
    c.extend_from_slice(&((8 * slot) as u32).to_le_bytes());
    c
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
}

/// Tables already made, by interface name (one set of trampolines each).
static TABLES: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn table(key: &str) -> Option<*const usize> {
    let mut t = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let t = t.get_or_insert_with(HashMap::new);
    if let Some(&p) = t.get(key) {
        return Some(p as *const usize);
    }
    let codes: Vec<Vec<u8>> = (0..SLOTS)
        .map(|slot| {
            let site = Box::leak(Box::new(Site { key: key.to_string(), slot })) as *const Site;
            trampoline(site, slot)
        })
        .collect();
    let stride = codes.iter().map(Vec::len).max()?.next_multiple_of(16);
    // SAFETY: fresh executable memory, filled with our trampolines.
    let code = unsafe { VirtualAlloc(std::ptr::null_mut(), stride * SLOTS, 0x3000, 0x40) } as *mut u8;
    if code.is_null() {
        return None;
    }
    let entries: Vec<usize> = codes
        .iter()
        .enumerate()
        .map(|(k, c)| {
            // SAFETY: inside our block.
            unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), code.add(k * stride), c.len()) };
            code as usize + k * stride
        })
        .collect();
    let p = Box::leak(entries.into_boxed_slice()).as_ptr();
    t.insert(key.to_string(), p as usize);
    Some(p)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadProcessMemory(process: isize, from: usize, to: *mut u8, size: usize, read: *mut usize) -> i32;
}

fn read<T: Copy + Default>(at: usize) -> Option<T> {
    let mut v = T::default();
    let mut n = 0usize;
    // SAFETY: a checked read of our own process into a local.
    (unsafe { ReadProcessMemory(-1, at, &mut v as *mut T as *mut u8, std::mem::size_of::<T>(), &mut n) } != 0).then_some(v)
}

/// The C++ class behind an object, from its vtable's run-time type information (MSVC x64), if it has any.
pub fn class_of(object: *mut c_void) -> Option<String> {
    let vtable: usize = read(object as usize)?;
    let locator: usize = read(vtable.checked_sub(8)?)?;
    let signature: u32 = read(locator)?;
    let descriptor: u32 = read(locator + 12)?;
    let me: u32 = read(locator + 20)?;
    if signature != 1 {
        return None;
    }
    let base = locator.checked_sub(me as usize)?;
    let mut name = Vec::new();
    for k in 0..200 {
        let b: u8 = read(base + descriptor as usize + 16 + k)?;
        if b == 0 {
            break;
        }
        name.push(b);
    }
    Some(String::from_utf8_lossy(&name).into_owned())
}

/// The game's interface `real` (named `key`) behind a logging stand-in.
pub fn wrap(key: &str, real: *mut c_void) -> *mut c_void {
    if real.is_null() {
        return real;
    }
    base::log::once(&format!("class {key}"), &format!("runtime: interface {key} is {}", class_of(real).unwrap_or_else(|| "(no type information)".into())));
    match table(key) {
        Some(t) => Box::into_raw(Box::new(Proxy { table: t, real })) as *mut c_void,
        None => real,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;

    #[repr(C)]
    struct Real {
        table: *const usize,
        value: u64,
    }

    extern "system" fn add(this: *mut Real, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
        // SAFETY: our test object.
        unsafe { (*this).value + a + b + c + d + e }
    }

    /// A call through the stand-in reaches the real method with every argument, stack ones too.
    #[test]
    fn calls_go_through_with_their_arguments() {
        let methods: Vec<usize> = (0..super::SLOTS).map(|_| add as *const () as usize).collect();
        let mut real = Real { table: methods.as_ptr(), value: 1000 };
        let p = super::wrap("test", &mut real as *mut Real as *mut c_void);
        // SAFETY: the stand-in's slot 5, called as the real method would be.
        let r = unsafe {
            let table = *(p as *const *const usize);
            let f: extern "system" fn(*mut c_void, u64, u64, u64, u64, u64) -> u64 = std::mem::transmute(*table.add(5));
            f(p, 1, 20, 300, 4000, 50000)
        };
        assert_eq!(r, 1000 + 1 + 20 + 300 + 4000 + 50000);
    }
}
