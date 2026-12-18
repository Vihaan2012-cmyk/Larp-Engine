//! Code addresses as places: `game+<rva>` inside the game (the `fn_<rva>` names of the decompile), else
//! `<module>+<offset>`.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> usize;
    fn GetModuleHandleExW(flags: u32, address: usize, module: *mut usize) -> i32;
    fn GetModuleFileNameW(module: usize, name: *mut u16, size: u32) -> u32;
    fn ReadProcessMemory(process: isize, from: usize, to: *mut u8, size: usize, read: *mut usize) -> i32;
}

const FROM_ADDRESS: u32 = 4;
const UNCHANGED_REFCOUNT: u32 = 2;
/// The game image's size in memory, with room to spare.
const GAME_SIZE: usize = 0x0B00_0000;
/// Where the game's code ends (its text sections).
pub const GAME_CODE: std::ops::Range<usize> = 0x1000..0x5F41000;

/// The game executable's base.
pub fn game() -> usize {
    // SAFETY: the process's executable module.
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

pub fn name(address: usize) -> String {
    let base = game();
    if (base..base + GAME_SIZE).contains(&address) {
        return format!("game+{:#x}", address - base);
    }
    let mut module = 0usize;
    let mut name = [0u16; 260];
    // SAFETY: looks up which module holds `address`, and its file name.
    let n = unsafe {
        if GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, address, &mut module) == 0 {
            return format!("{address:#x}");
        }
        GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize
    };
    let path = String::from_utf16_lossy(&name[..n.min(name.len())]);
    format!("{}+{:#x}", path.rsplit('\\').next().unwrap_or(&path), address - module)
}

/// Whether `address` is in the game's code.
pub fn in_game_code(address: usize) -> bool {
    let base = game();
    address >= base && GAME_CODE.contains(&(address - base))
}

/// Words on the stack from `rsp` up that point into the game's code: the likely return addresses, innermost
/// first, at most `count`.
pub fn callers(rsp: usize, count: usize) -> String {
    let found: Vec<String> = stack(rsp)
        .into_iter()
        .filter(|&w| in_game_code(w))
        .take(count)
        .map(name)
        .collect();
    found.join(" < ")
}

/// Up to 256 words of a stack from `rsp`, as far as they can be read (a stack's top ends the reading).
fn stack(rsp: usize) -> Vec<usize> {
    let mut words = Vec::with_capacity(256);
    for piece in 0..8 {
        let mut buf = [0usize; 32];
        let mut read = 0usize;
        // SAFETY: a checked read of our own process's memory into our buffer.
        let ok = unsafe { ReadProcessMemory(-1, rsp + piece * 256, buf.as_mut_ptr() as *mut u8, 256, &mut read) } != 0;
        if !ok {
            break;
        }
        words.extend_from_slice(&buf);
    }
    words
}

/// The game code that called us (a few frames), read from the stack above our own frame.
#[inline(never)]
pub fn here(count: usize) -> String {
    let marker = 0usize;
    callers(std::hint::black_box(&marker) as *const usize as usize, count)
}
