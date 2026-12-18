//! The console system the game runs on, answered by Windows: the game runtime's services, the console's
//! drives, and the game's window.

pub mod console;
pub mod files;
mod names;
mod proxy;
pub mod services;
pub mod window;

pub fn install() {
    services::install();
    files::install();
    window::install();
}
