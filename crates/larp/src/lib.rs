//! larp.dll: the game's Xbox libraries answered the PC way. The Xbox-named DLLs installed beside the game only
//! forward here. The work is done by the subsystem crates (runtime, memory, graphics, storage, …); this crate
//! starts them and exports their functions. Functions not written yet name themselves in larp.log once and
//! answer 0.

mod cover;
mod crash;
mod patch;
mod hang;
mod kick;
mod probe;
mod screens;
mod sse4a;
mod trace;

pub use audio;
pub use graphics;
pub use input;
pub use memory;
pub use movies;
pub use network;
pub use storage;

include!(concat!(env!("OUT_DIR"), "/missing.rs"));

const PROCESS_ATTACH: u32 = 1;

#[unsafe(no_mangle)]
extern "system" fn DllMain(module: *mut std::ffi::c_void, reason: u32, _reserved: *mut std::ffi::c_void) -> i32 {
    if reason == PROCESS_ATTACH {
        base::log::start(module);
        crash::install();
        sse4a::install();
        patch::install();
        screens::install();
        kick::install();
        cover::install();
        hang::install();
        hang::profile();
        probe::install();
        trace::install();
        runtime::install();
        input::install();
        memory::install();
        network::install();
    }
    1
}
