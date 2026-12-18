//! Input: the console's GameInput (`GameInputCreate`, ordinal 1) as one gamepad that is always connected. Its
//! state is every Xbox controller on the PC (XInput, the four slots merged) with the keyboard and mouse on top
//! while the game's window has the focus.

pub mod gameinput;
pub mod mouse;
pub mod pad;
