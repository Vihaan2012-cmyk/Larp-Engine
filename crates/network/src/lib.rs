//! The network, offline: the game runs single-player and nothing it does reaches the network. Every call that
//! would fails the way its library says "no network", so the game takes its offline paths; each attempt
//! (names looked up, addresses, URLs) is logged.
//! - Winsock: starts, but makes no sockets and finds no hosts;
//! - WinHTTP: makes no sessions;
//! - libHttpClient (`libHttpClient.GDK.dll`): initialises, then every call fails.

pub mod http;
pub mod sockets;

pub fn install() {
    sockets::install();
}
