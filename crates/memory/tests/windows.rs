//! On the card: what the CPU writes into graphics memory and physical pages, the GPU reads at the same console
//! address through the memory windows.


use memory::{pages, regions, windows as win};

mod common;
use common::gpu_read;


#[test]
fn regions_are_seen_at_their_address() {
    let size = 16u64 << 20;
    let address = regions::commit(size, "test").expect("video memory");
    let words = unsafe { std::slice::from_raw_parts_mut(address as *mut u32, size as usize / 4) };
    for (k, w) in words.iter_mut().enumerate() {
        *w = k as u32 ^ 0xA5A5_0000;
    }
    let seen = gpu_read(address + 0x1_0000, 0x10_0000);
    assert!(seen.iter().enumerate().all(|(k, &w)| w == (k as u32 + 0x4000) ^ 0xA5A5_0000));
    assert_eq!(memory::resolve(address + 8), Some(address + 8));
    assert!(regions::release(address));
    assert_eq!(regions::find(address), None);
}

#[test]
fn cached_regions_are_cached_and_seen() {
    let size = 16u64 << 20;
    let address = regions::commit_cached(size, "test").expect("memory");
    assert_eq!(regions::kind(address), Some(regions::Kind::Cached));
    let words = unsafe { std::slice::from_raw_parts_mut(address as *mut u32, size as usize / 4) };
    for (k, w) in words.iter_mut().enumerate() {
        *w = k as u32 ^ 0x5A5A_0000;
    }
    let started = std::time::Instant::now();
    let sum = words.iter().fold(0u32, |a, &w| a.wrapping_add(w));
    let read = started.elapsed();
    let seen = gpu_read(address + 0x1_0000, 0x10_0000);
    assert!(seen.iter().enumerate().all(|(k, &w)| w == (k as u32 + 0x4000) ^ 0x5A5A_0000));
    println!("16 MiB CPU read in {read:?} (sum {sum:#x})");
    assert!(read < std::time::Duration::from_millis(50), "CPU reads are cached");
    assert_eq!(memory::resolve(address + 8), Some(address + 8));
    assert!(regions::release(address));
    let again = regions::commit_cached(size, "test").expect("memory");
    assert_eq!(again, address, "the window is free again");
    assert!(regions::release(again));
}

#[test]
fn pages_are_seen_where_mapped() {
    let window = pages::reserve(0, 1 << 30, false);
    assert_ne!(window, 0);
    let numbers = pages::allocate(8).expect("pages");
    assert!(numbers.iter().all(|n| n % 16 == 0));
    let at = window + 5 * win::TILE;
    assert!(pages::map(at, &numbers));
    for k in 0..8u64 {
        let p = memory::resolve(at + k * win::TILE + 4).expect("mapped") as *mut u32;
        unsafe { *p = 0x1000 + k as u32 };
    }
    let seen = gpu_read(at, 8 * win::TILE);
    for k in 0..8 {
        assert_eq!(seen[k * (win::TILE as usize / 4) + 1], 0x1000 + k as u32);
    }
    assert_eq!(memory::resolve(window), None, "nothing mapped there");
    assert!(pages::unmap(at, 8));
    assert_eq!(gpu_read(at, win::TILE)[1], 0, "unmapped tiles read zero");
    assert!(pages::free(&numbers));
    assert_eq!(pages::release_window(window), Some(false));
}

#[test]
fn low_memory_is_seen_from_its_base() {
    let Some(at) = memory::low::take(1 << 20) else { panic!("no low block") };
    assert!(at < 1 << 32, "below 4 GiB");
    unsafe { *((at + 0x100) as *mut u32) = 0xC0DE_1234 };
    let (_, offset) = win::locate(at).expect("window 0");
    assert_eq!(offset, at - memory::low::base());
    assert_eq!(gpu_read(at, 0x1000)[0x40], 0xC0DE_1234);
    memory::low::give(at, 1 << 20);
}


