//! Our code never takes the game down. Every function the game calls (an export, a console method, a hook)
//! runs inside `guard`: a panic in it is logged with where it happened and the call answers its fallback (an
//! error code the game handles, or nothing), and the game goes on.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::log;

static PANICS: AtomicU32 = AtomicU32::new(0);
/// Panics logged in full; later ones are counted.
const LOGGED: u32 = 256;

/// `f()`, or `fallback` if it panics.
pub fn guard<R>(name: &str, fallback: R, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            if PANICS.fetch_add(1, Ordering::Relaxed) < LOGGED {
                log::line(&format!("guard: {name} failed (answered its fallback; the game goes on)"));
            }
            fallback
        }
    }
}

/// Logs every panic's message and place (before `guard` catches it).
pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        if PANICS.load(Ordering::Relaxed) < LOGGED {
            let place = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
            let message = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
            log::line(&format!("panic{place}: {message}"));
        }
    }));
}
