//! What every part of the runtime shares: larp.log, guards that keep a failure of ours from taking the game
//! down, locks that survive them, hooks on the game's imports, stubs that name what is not written yet,
//! COM-shaped objects, the PC's D3D12 device, and
//! which input device the player uses.

pub mod com;
pub mod device;
pub mod error;
pub mod gpu;
pub mod guard;
pub mod hooks;
pub mod log;
pub mod place;
pub mod sync;
pub mod thunk;
pub mod window;

pub use guard::guard;
