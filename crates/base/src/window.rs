//! The game's main window, for whoever draws into it (the swap chain).

use std::sync::atomic::{AtomicUsize, Ordering};

static MAIN: AtomicUsize = AtomicUsize::new(0);

pub fn set(hwnd: usize) {
    let _ = MAIN.compare_exchange(0, hwnd, Ordering::AcqRel, Ordering::Acquire);
}

pub fn get() -> usize {
    MAIN.load(Ordering::Acquire)
}
