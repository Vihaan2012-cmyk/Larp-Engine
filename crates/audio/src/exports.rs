//! `xapu.dll`: connections to the decoder. Each command runs when it is enqueued (a 20 ms Opus packet decodes
//! in microseconds), its result queued for `XApuDequeueResult`.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;

use base::sync::Lock;
use base::{guard, log};

use crate::xapu::{self, ApuResult, Command, ConnectParams, Guest, Streams};

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_PENDING: i32 = 0x8000_000Au32 as i32;
/// `XApuConnectOptions::EnableResultReadyEvent`.
const RESULT_EVENT: u32 = 8;

struct Connection {
    streams: Streams,
    block: Vec<u8>,
    results: VecDeque<[u8; ApuResult::SIZE]>,
    event: usize,
}

static CONNECTIONS: Lock<Option<HashMap<usize, Connection>>> = Lock::new(None);
static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0xA9_0001);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(security: *const c_void, manual: i32, initial: i32, name: *const u16) -> usize;
    fn SetEvent(event: usize) -> i32;
}

/// The game's own memory, read and written where its commands point.
struct Memory;

impl Guest for Memory {
    fn read(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        if address < 0x10000 || len > 1 << 20 {
            return None;
        }
        // SAFETY: the game's input buffer of `len` bytes.
        Some(unsafe { std::slice::from_raw_parts(address as *const u8, len) }.to_vec())
    }

    fn write_f32(&self, address: u64, samples: &[f32]) {
        if address >= 0x10000 {
            // SAFETY: the game's output buffer, its room checked against the command.
            unsafe { std::ptr::copy_nonoverlapping(samples.as_ptr(), address as *mut f32, samples.len()) };
        }
    }
}

/// `XApuConnectOutputParameters`: the connection's memory block and its result event.
#[repr(C)]
struct Output {
    base: *mut u8,
    event: usize,
}

#[unsafe(export_name = "XApuConnect")]
extern "system" fn connect(params: *const u8, out: *mut Output, handle: *mut usize) -> i32 {
    guard("XApuConnect", E_INVALIDARG, || {
        if params.is_null() || handle.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: the game's 24-byte parameters.
        let p = ConnectParams::read(unsafe { std::slice::from_raw_parts(params, ConnectParams::SIZE) });
        let mut block = vec![0u8; (p.base_len as usize).min(256 << 20)];
        // SAFETY: an unnamed auto-reset event.
        let event = if p.options & RESULT_EVENT != 0 { unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) } } else { 0 };
        // SAFETY: the caller's out pointers.
        unsafe {
            if let Some(o) = out.as_mut() {
                o.base = block.as_mut_ptr();
                o.event = event;
            }
        }
        let h = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        log::line(&format!("audio: decoder connected: {p:?}"));
        CONNECTIONS.lock().get_or_insert_with(HashMap::new).insert(h, Connection { streams: Streams::new(p), block, results: VecDeque::new(), event });
        // SAFETY: the caller's handle.
        unsafe { *handle = h };
        0
    })
}

#[unsafe(export_name = "XApuDisconnect")]
extern "system" fn disconnect(handle: usize) -> i32 {
    guard("XApuDisconnect", 0, || {
        CONNECTIONS.lock().as_mut().and_then(|c| c.remove(&handle));
        0
    })
}

#[unsafe(export_name = "XApuEnqueueCommand")]
extern "system" fn enqueue(handle: usize, command: *const u8, total: *mut u32) -> i32 {
    guard("XApuEnqueueCommand", E_INVALIDARG, || {
        if command.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: the game's command: its type first, then as many bytes as that type takes.
        let kind = unsafe { (command as *const u32).read_unaligned() };
        let bytes = unsafe { std::slice::from_raw_parts(command, Command::size(kind)) };
        let Some(cmd) = Command::read(bytes) else { return xapu::INVALID_COMMAND };
        let mut all = CONNECTIONS.lock();
        let Some(c) = all.as_mut().and_then(|m| m.get_mut(&handle)) else { return E_INVALIDARG };
        let r = c.streams.execute(&cmd, &Memory);
        c.results.push_back(r.to_bytes());
        if c.event != 0 {
            // SAFETY: our event.
            unsafe { SetEvent(c.event) };
        }
        // SAFETY: the caller's count.
        if let Some(t) = unsafe { total.as_mut() } {
            *t = c.results.len() as u32;
        }
        let _ = &c.block;
        0
    })
}

#[unsafe(export_name = "XApuGetResultCount")]
extern "system" fn result_count(handle: usize, total: *mut u32) -> u32 {
    guard("XApuGetResultCount", 0, || {
        let n = CONNECTIONS.lock().as_ref().and_then(|m| m.get(&handle)).map_or(0, |c| c.results.len() as u32);
        // SAFETY: the caller's count.
        if let Some(t) = unsafe { total.as_mut() } {
            *t = n;
        }
        n
    })
}

#[unsafe(export_name = "XApuDequeueResult")]
extern "system" fn dequeue(handle: usize, result: *mut u8) -> i32 {
    guard("XApuDequeueResult", E_INVALIDARG, || {
        if result.is_null() {
            return E_INVALIDARG;
        }
        let r = CONNECTIONS.lock().as_mut().and_then(|m| m.get_mut(&handle)).and_then(|c| c.results.pop_front());
        match r {
            Some(bytes) => {
                // SAFETY: the caller's XApuResult.
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), result, bytes.len()) };
                0
            }
            None => E_PENDING,
        }
    })
}
