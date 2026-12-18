//! Hooks on the game's imports: entries of the executable's import address table pointed at our functions, so
//! a call the game makes to Windows comes to us first.

use std::ffi::c_void;

const PAGE_READWRITE: u32 = 0x04;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> usize;
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
}

fn u32_at(base: usize, rva: usize) -> u32 {
    // SAFETY: reads inside the mapped executable image.
    unsafe { *((base + rva) as *const u32) }
}

fn c_string(at: usize) -> String {
    // SAFETY: a NUL-terminated name inside the mapped image.
    unsafe { std::ffi::CStr::from_ptr(at as *const std::ffi::c_char) }.to_string_lossy().into_owned()
}

/// Points every import of `function` (from any library) in the game's executable at `ours`; returns how many
/// entries were changed.
pub fn import(function: &str, ours: usize) -> usize {
    patch(|_, entry, base| entry >> 63 == 0 && c_string(base + (entry & 0x7FFF_FFFF) as usize + 2) == function, ours)
}

/// Points the game's import of ordinal `ordinal` from `library` at `ours`.
pub fn import_ordinal(library: &str, ordinal: u16, ours: usize) -> usize {
    patch(|lib, entry, _| entry >> 63 == 1 && entry as u16 == ordinal && lib.eq_ignore_ascii_case(library), ours)
}

fn patch(wanted: impl Fn(&str, u64, usize) -> bool, ours: usize) -> usize {
    // SAFETY: the process's executable, mapped by Windows.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) };
    let pe = base + u32_at(base, 0x3C) as usize;
    let imports = u32_at(base, pe - base + 0x18 + 0x70 + 8) as usize;
    let mut changed = 0;
    let mut d = imports;
    loop {
        let (names, library, table) = (u32_at(base, d) as usize, u32_at(base, d + 12), u32_at(base, d + 16) as usize);
        if library == 0 {
            return changed;
        }
        let names = if names == 0 { table } else { names };
        let lib = c_string(base + library as usize);
        for k in 0.. {
            // SAFETY: the import name and address tables of a mapped image.
            let entry = unsafe { *((base + names + 8 * k) as *const u64) };
            if entry == 0 {
                break;
            }
            if wanted(&lib, entry, base) {
                let slot = (base + table + 8 * k) as *mut usize;
                let mut old = 0;
                // SAFETY: the import address table entry, made writable for the store and restored.
                unsafe {
                    if VirtualProtect(slot as *mut c_void, 8, PAGE_READWRITE, &mut old) != 0 {
                        *slot = ours;
                        VirtualProtect(slot as *mut c_void, 8, old, &mut old);
                        changed += 1;
                    }
                }
            }
        }
        d += 20;
    }
}
