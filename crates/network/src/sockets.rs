//! Winsock and WinHTTP as the game imports them (Winsock by ordinal), offline.

use std::ffi::{CStr, c_char};

use base::{guard, hooks, log};

const WSASYSNOTREADY: i32 = 10091;
const WSAHOST_NOT_FOUND: i32 = 11001;
const WSADATA_SIZE: usize = 408;

fn narrow(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from the game.
    unsafe { CStr::from_ptr(p as *const c_char) }.to_string_lossy().into_owned()
}

fn wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated UTF-16 string from the game.
    unsafe {
        let n = (0..4096).take_while(|&k| *p.add(k) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn address(a: *const u8, len: i32) -> String {
    if a.is_null() || len < 8 {
        return "?".into();
    }
    // SAFETY: the game's socket address of `len` bytes.
    let b = unsafe { std::slice::from_raw_parts(a, 8) };
    let (family, port) = (u16::from_le_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]]));
    if family == 2 { format!("{}.{}.{}.{}:{port}", b[4], b[5], b[6], b[7]) } else { format!("family {family} port {port}") }
}

extern "system" fn zero() -> usize {
    0
}

extern "system" fn minus_one() -> isize {
    -1
}

extern "system" fn not_ready() -> i32 {
    WSASYSNOTREADY
}

extern "system" fn invalid_address(_text: *const u8) -> u32 {
    u32::MAX
}

extern "system" fn swap16(x: u16) -> u16 {
    x.swap_bytes()
}

extern "system" fn swap32(x: u32) -> u32 {
    x.swap_bytes()
}

extern "system" fn wsa_startup(version: u16, data: *mut u8) -> i32 {
    guard("WSAStartup", 0, || {
        if !data.is_null() {
            // SAFETY: the game's WSADATA.
            unsafe {
                std::ptr::write_bytes(data, 0, WSADATA_SIZE);
                (data as *mut u16).write_unaligned(version);
                (data as *mut u16).add(1).write_unaligned(0x0202);
                let desc = b"LarpEngine offline sockets";
                std::ptr::copy_nonoverlapping(desc.as_ptr(), data.add(16), desc.len());
            }
        }
        0
    })
}

extern "system" fn getaddrinfo(node: *const u8, service: *const u8, _hints: *const u8, out: *mut usize) -> i32 {
    guard("getaddrinfo", WSAHOST_NOT_FOUND, || {
        log::line(&format!("network: name lookup {}:{} (offline)", narrow(node), narrow(service)));
        if !out.is_null() {
            // SAFETY: the game's result pointer.
            unsafe { *out = 0 };
        }
        WSAHOST_NOT_FOUND
    })
}

extern "system" fn gethostbyname(name: *const u8) -> usize {
    guard("gethostbyname", 0, || {
        log::line(&format!("network: name lookup {} (offline)", narrow(name)));
        0
    })
}

extern "system" fn connect(_s: usize, a: *const u8, len: i32) -> i32 {
    guard("connect", -1, || {
        log::line(&format!("network: connect {} (offline)", address(a, len)));
        -1
    })
}

extern "system" fn sendto(_s: usize, _buf: *const u8, n: i32, _flags: i32, a: *const u8, len: i32) -> i32 {
    guard("sendto", -1, || {
        log::line(&format!("network: send {n} bytes to {} (offline)", address(a, len)));
        -1
    })
}

extern "system" fn winhttp_open(agent: *const u16) -> usize {
    guard("WinHttpOpen", 0, || {
        log::line(&format!("network: HTTP session \"{}\" (offline)", wide(agent)));
        0
    })
}

extern "system" fn winhttp_connect(_session: usize, server: *const u16, port: u16) -> usize {
    guard("WinHttpConnect", 0, || {
        log::line(&format!("network: HTTP connect {}:{port} (offline)", wide(server)));
        0
    })
}

pub fn install() {
    let f = |p: *const ()| p as usize;
    let named = [
        ("WSAStartup", f(wsa_startup as *const ())),
        ("WSAGetLastError", f(not_ready as *const ())),
        ("WSACleanup", f(zero as *const ())),
        ("__WSAFDIsSet", f(zero as *const ())),
        ("getaddrinfo", f(getaddrinfo as *const ())),
        ("freeaddrinfo", f(zero as *const ())),
        ("gethostbyname", f(gethostbyname as *const ())),
        ("connect", f(connect as *const ())),
        ("sendto", f(sendto as *const ())),
        ("inet_addr", f(invalid_address as *const ())),
        ("htons", f(swap16 as *const ())),
        ("ntohs", f(swap16 as *const ())),
        ("htonl", f(swap32 as *const ())),
        ("ntohl", f(swap32 as *const ())),
        ("socket", f(minus_one as *const ())),
        ("accept", f(minus_one as *const ())),
        ("WinHttpOpen", f(winhttp_open as *const ())),
        ("WinHttpConnect", f(winhttp_connect as *const ())),
        ("WinHttpOpenRequest", f(zero as *const ())),
        ("WinHttpCrackUrl", f(zero as *const ())),
    ];
    let failing = ["bind", "closesocket", "gethostname", "getsockname", "getpeername", "getsockopt", "ioctlsocket", "listen", "recv", "recvfrom", "select", "send", "setsockopt", "shutdown"];
    let nothing = ["WinHttpAddRequestHeaders", "WinHttpCloseHandle", "WinHttpQueryDataAvailable", "WinHttpQueryHeaders", "WinHttpReadData", "WinHttpReceiveResponse", "WinHttpSendRequest", "WinHttpSetOption", "WinHttpSetStatusCallback", "WinHttpSetTimeouts", "WinHttpWriteData"];
    let mut table: Vec<(&str, usize)> = named.to_vec();
    table.extend(failing.iter().map(|&n| (n, f(minus_one as *const ()))));
    table.extend(nothing.iter().map(|&n| (n, f(zero as *const ()))));
    let mut hooked = 0;
    for &(name, func) in &table {
        hooked += hooks::import(name, func);
    }
    // Winsock's standard ordinals (the game imports it by ordinal).
    let ordinals: [(u16, &str); 29] = [
        (1, "accept"), (2, "bind"), (3, "closesocket"), (4, "connect"), (5, "getpeername"), (6, "getsockname"), (7, "getsockopt"), (8, "htonl"), (9, "htons"), (10, "ioctlsocket"),
        (11, "inet_addr"), (12, "inet_ntoa"), (13, "listen"), (14, "ntohl"), (15, "ntohs"), (16, "recv"), (17, "recvfrom"), (18, "select"), (19, "send"), (20, "sendto"),
        (21, "setsockopt"), (22, "shutdown"), (23, "socket"), (52, "gethostbyname"), (57, "gethostname"), (111, "WSAGetLastError"), (115, "WSAStartup"), (116, "WSACleanup"), (151, "__WSAFDIsSet"),
    ];
    for (o, name) in ordinals {
        let func = table.iter().find(|(n, _)| *n == name).map_or(f(minus_one as *const ()), |&(_, p)| p);
        hooked += hooks::import_ordinal("ws2_32.dll", o, func);
    }
    log::line(&format!("network: offline ({hooked} imports answered)"));
}
