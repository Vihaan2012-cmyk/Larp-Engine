//! The game's memory the PC way: CPU memory is Windows memory; graphics memory is CPU-visible video memory
//! (D3D12 heaps the game writes through their mappings), seen by the GPU through memory windows; physical pages
//! are tiles of video memory mapped into the windows.

pub mod low;
pub mod pages;
pub mod regions;
pub mod views;
pub mod windows;
pub mod xmem;

/// A CPU pointer through which our code writes (or reads) console address `address`: the address itself in a
/// region, the page behind it in a page window, None where nothing is mapped.
pub fn resolve(address: u64) -> Option<u64> {
    if pages::window(address).is_some() {
        return pages::resolve(address);
    }
    if regions::find(address).is_some() || low::contains(address) {
        return Some(address);
    }
    None
}

pub fn install() {
    views::audit();
    xmem::install();
    faults::install();
}

/// Only the handler of touches of RAM copies of physical pages (tests).
pub fn install_faults() {
    faults::install();
}

/// The game's touches of RAM copies of physical pages that their views do not allow yet (`views`).
mod faults {
    use std::ffi::c_void;

    const ACCESS_VIOLATION: u32 = 0xC000_0005;
    const CONTINUE_EXECUTION: i32 = -1;
    const CONTINUE_SEARCH: i32 = 0;

    #[repr(C)]
    struct Record {
        code: u32,
        flags: u32,
        next: *mut Record,
        address: usize,
        count: u32,
        information: [usize; 15],
    }

    #[repr(C)]
    struct Pointers {
        record: *mut Record,
        context: *mut u8,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AddVectoredExceptionHandler(first: u32, handler: extern "system" fn(*mut Pointers) -> i32) -> *mut c_void;
    }

    extern "system" fn handler(p: *mut Pointers) -> i32 {
        // SAFETY: Windows passes the exception's record.
        let r = unsafe { &*(*p).record };
        if r.code != ACCESS_VIOLATION || r.count < 2 || crate::views::holding() {
            return CONTINUE_SEARCH;
        }
        let (write, address) = (r.information[0] == 1, r.information[1] as u64);
        base::error::kept(|| if crate::views::cpu(address) && crate::views::fault(address, write) { CONTINUE_EXECUTION } else { CONTINUE_SEARCH })
    }

    pub fn install() {
        // SAFETY: registers our handler ahead of the others.
        unsafe { AddVectoredExceptionHandler(1, handler) };
    }
}
