//! Which the player used last, the keyboard and mouse or a pad: what the button prompts should show.

use std::sync::atomic::{AtomicBool, Ordering};

static KEYBOARD: AtomicBool = AtomicBool::new(true);

pub fn keyboard() -> bool {
    KEYBOARD.load(Ordering::Relaxed)
}

pub fn used_keyboard(yes: bool) {
    KEYBOARD.store(yes, Ordering::Relaxed);
}
