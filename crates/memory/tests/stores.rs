//! On the card: a physical page moved between its stores keeps its bytes, for the CPU and for the GPU at every
//! place it is mapped.

use memory::pages::{self, Store};
use memory::windows as win;

mod common;
use common::gpu_read;

const T: u64 = win::TILE;

fn pattern(seed: u32) -> Vec<u8> {
    (0..T as u32 / 4).flat_map(|k| (k.wrapping_mul(2654435761) ^ seed).to_le_bytes()).collect()
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

#[test]
fn moved_pages_keep_their_bytes() {
    base::log::to_stderr();
    let w = pages::reserve(0, 8 * T, false);
    assert_ne!(w, 0);
    let numbers = pages::allocate(2).expect("pages");
    assert!(pages::map(w, &numbers));
    assert!(pages::map(w + 4 * T, &numbers[..1]), "an alias of the first page");
    let first = pattern(0x1234_5678);
    assert!(pages::write(numbers[0], 0, &first));
    let was = pages::store_of(numbers[0]).unwrap();

    assert!(pages::relocate(numbers[0], Store::Readable));
    assert_eq!(pages::store_of(numbers[0]), Some(Store::Readable));
    let cpu = pages::resolve(w).unwrap();
    assert_eq!(unsafe { std::slice::from_raw_parts(cpu as *const u8, T as usize) }, &first[..], "the CPU reads the moved bytes");
    assert_eq!(gpu_read(w, T), words(&first), "the GPU reads them at the page's place");
    assert_eq!(gpu_read(w + 4 * T, T), words(&first), "and at its alias");

    let second = pattern(0x0BAD_F00D);
    assert!(pages::store_at(w + 4 * T + 256, Some(&second[..1024]), 0, 1024));
    let mut expect = first.clone();
    expect[256..1280].copy_from_slice(&second[..1024]);
    assert_eq!(gpu_read(w, T), words(&expect), "a write after the move reaches the new tile");

    assert!(pages::relocate(numbers[0], was));
    assert_eq!(pages::store_of(numbers[0]), Some(was));
    assert_eq!(gpu_read(w + 4 * T, T), words(&expect), "moved back, still the same bytes");
    assert!(pages::free(&numbers));
}
