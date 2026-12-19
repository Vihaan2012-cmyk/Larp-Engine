//! Input: the console's GameInput (`GameInputCreate`, ordinal 1) as one gamepad that is always connected. Its
//! state is every Xbox controller on the PC (XInput, the four slots merged) with the keyboard and mouse on top
//! while the game's window has the focus.
//!
//! Windows keeps `GameInput.dll` among its known libraries, so the loader gives the game the system's copy and
//! never our forwarder of that name: `install` points the game's import of it at ours.

pub mod gameinput;
pub mod mouse;
pub mod pad;

/// Points the game's `GameInputCreate` import (GameInput.dll, ordinal 1) at ours.
pub fn install() {
    let hooked = base::hooks::import_ordinal("GameInput.dll", 1, gameinput::create_address());
    base::log::line(&format!("input: GameInputCreate import {}", if hooked > 0 { "pointed at ours" } else { "not found" }));
}
