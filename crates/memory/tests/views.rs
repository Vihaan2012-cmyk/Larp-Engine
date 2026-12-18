//! RAM copies of physical pages in a page window the CPU may touch, against the GPU's view of the same pages.

use memory::views::{self, State};
use memory::{pages, windows as win};

mod common;
use common::gpu_read;

const T: u64 = win::TILE;

fn word(at: u64) -> u32 {
    unsafe { (at as *const u32).read_volatile() }
}

fn put(at: u64, v: u32) {
    unsafe { (at as *mut u32).write_volatile(v) }
}

#[test]
fn ram_copies_follow_video_memory() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(30));
        eprintln!("views test hung");
        std::process::exit(3);
    });
    base::log::to_stderr();
    memory::install_faults();
    let w = pages::reserve(0, 64 * T, true);
    assert_ne!(w, 0);
    let numbers = pages::allocate(2).expect("pages");
    let page = (numbers[0] / 16) as u32;
    assert!(pages::map(w, &numbers));
    assert!(pages::map(w + 8 * T, &numbers[..1]), "an alias of the first page");

    assert_eq!(word(w + 16), 0, "first touch reads video memory");
    assert_eq!(views::state(page), State::Synced);
    put(w + 16, 0xAB);
    assert_eq!(views::state(page), State::Dirty);
    assert_eq!(word(w + 8 * T + 16), 0xAB, "aliases share bytes");
    assert_eq!(gpu_read(w, T)[4], 0, "not sent yet");

    let gpu_side = pages::resolve(w + 64).unwrap();
    put(gpu_side, 0x5151);
    views::flush();
    assert_eq!(views::state(page), State::Synced);
    let seen = gpu_read(w, T);
    assert_eq!(seen[4], 0xAB, "the game's write reached video memory");
    assert_eq!(seen[16], 0x5151, "bytes the game did not change stay as video memory has them");

    put(pages::resolve(w + 32).unwrap(), 0x77);
    pages::wrote(w + 32, 4);
    assert_eq!(views::state(page), State::Stale);
    assert_eq!(word(w + 32), 0x77, "a stale page is read again from video memory");
    assert_eq!(word(w + 8 * T + 16), 0xAB);

    let file = std::env::temp_dir().join("larp-views-read.bin");
    std::fs::write(&file, [0x5Au8; 64]).unwrap();
    let pinned = views::pin(w + 8 * T + 64, 64);
    views::flush();
    let read = std::fs::File::open(&file).and_then(|mut f| std::io::Read::read(&mut f, unsafe { std::slice::from_raw_parts_mut((w + 8 * T + 64) as *mut u8, 64) }));
    let _ = std::fs::remove_file(&file);
    assert_eq!(read.ok(), Some(64), "Windows reads a file into a view once it is touched");
    assert_eq!(word(w + 64), 0x5A5A_5A5A);
    assert_eq!(views::state(page), State::Dirty, "a submission during the read leaves the page dirty");
    drop(pinned);
    views::flush();
    assert_eq!(gpu_read(w, T)[16], 0x5A5A_5A5A, "the file's bytes reach video memory after the read");

    assert!(pages::unmap(w + 8 * T, 1));
    assert_eq!(pages::release_window(w), Some(true));
}

#[test]
fn a_large_file_read_lands_in_pinned_views() {
    base::log::to_stderr();
    memory::install_faults();
    let w = pages::reserve(0, 64 * T, true);
    let numbers = pages::allocate(32).expect("pages");
    assert!(pages::map(w, &numbers));
    put(w + 3 * T, 1);
    put(pages::resolve(w + 5 * T).unwrap(), 2);
    pages::wrote(w + 5 * T, 4);
    let _ = word(w + 7 * T);
    let bytes: Vec<u8> = (0..32 * T).map(|k| (k / T) as u8 + 1).collect();
    let file = std::env::temp_dir().join("larp-views-large.bin");
    std::fs::write(&file, &bytes).unwrap();
    let pinned = views::pin(w, 32 * T);
    views::flush();
    let unbuffered = std::os::windows::fs::OpenOptionsExt::custom_flags(std::fs::OpenOptions::new().read(true), 0x2000_0000).open(&file);
    let read = unbuffered.and_then(|mut f| std::io::Read::read(&mut f, unsafe { std::slice::from_raw_parts_mut(w as *mut u8, (32 * T) as usize) }));
    let _ = std::fs::remove_file(&file);
    assert_eq!(read.map_err(|e| e.to_string()), Ok((32 * T) as usize), "{}", views::describe(w, 32 * T));
    drop(pinned);
    assert_eq!(word(w + 5 * T), 0x0606_0606);
    assert!(pages::unmap(w, 32));
    assert_eq!(pages::release_window(w), Some(true));
}
