//! Page windows below 4 GiB, alone in their process: window 0 is then a window like the others.

use memory::{pages, windows as win};

mod common;
use common::gpu_read;

#[test]
fn page_windows_in_low_address_space_are_seen() {
    let space = memory::low::reserve(0xb90_0000).expect("low address space");
    assert!(space < 1 << 32);
    pages::contain(space, 0xb90_0000);
    assert_eq!(pages::reserve(space, 0xa0_0000, false), space);
    let numbers = pages::allocate(2).expect("pages");
    assert!(pages::map(space + win::TILE, &numbers));
    let p = memory::resolve(space + win::TILE + 8).expect("mapped") as *mut u32;
    unsafe { *p = 0xC0FF_EE00 };
    let seen = gpu_read(space + win::TILE, win::TILE);
    assert_eq!(seen[2], 0xC0FF_EE00);
    assert!(pages::release_container(space));
    assert!(pages::window(space).is_none());
}
