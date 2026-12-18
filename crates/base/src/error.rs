//! The game's thread's last error, kept across work of ours: a hook or an exception handler that calls Windows
//! (or writes the log) between the game's call and its `GetLastError` must give back what the game would see
//! (one lost `ERROR_IO_PENDING` once left the game waiting forever).

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

/// The last error now.
pub fn get() -> u32 {
    // SAFETY: a plain query of this thread's value.
    unsafe { GetLastError() }
}

/// Puts back a last error taken with `get`.
pub fn set(code: u32) {
    // SAFETY: sets this thread's value.
    unsafe { SetLastError(code) }
}

/// Runs `f`, keeping this thread's last error as it was before.
pub fn kept<R>(f: impl FnOnce() -> R) -> R {
    let e = get();
    let r = f();
    set(e);
    r
}
