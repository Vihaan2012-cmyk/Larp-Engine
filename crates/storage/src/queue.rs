//! `IDStorageQueueX`: requests, statuses, fence signals and events, run in order on the queue's own thread once
//! submitted (or when half the queue's capacity waits, as the console submits on its own).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};

use base::com::{self, Interface, Object};
use base::{guard, log};

use crate::request::{self, Request};
use crate::status::Status;

pub static QUEUE: Interface = Interface {
    name: "IDStorageQueueX",
    methods: &["EnqueueRequest", "EnqueueStatus", "EnqueueSignal", "Submit", "CancelRequestsWithTag", "Close", "GetErrorEvent", "RetrieveErrorRecord", "Query", "EnqueueSetEvent", "Query1"],
};

/// A console fence's `Signal` (its function table's slot 10), and any COM object's AddRef and Release.
const FENCE_SIGNAL: usize = 10;

fn call(object: usize, slot: usize) -> usize {
    // SAFETY: a COM object's function table.
    unsafe { *(*(object as *const *const usize)).add(slot) }
}

fn add_ref(object: usize) {
    // SAFETY: the object's AddRef.
    let f: extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(call(object, 1)) };
    f(object);
}

fn release(object: usize) {
    // SAFETY: the object's Release.
    let f: extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(call(object, 2)) };
    f(object);
}

enum Entry {
    Request(Request),
    Status(usize, u32),
    Signal(usize, u64),
    Event(usize),
}

#[derive(Default)]
struct Waiting {
    pending: Vec<Entry>,
    submitted: VecDeque<Entry>,
    closed: bool,
    failed: Option<(i32, String)>,
    /// Tags of requests cancelled: (mask, value).
    cancelled: Vec<(u64, u64)>,
}

pub struct Queue {
    shared: Arc<(Mutex<Waiting>, Condvar)>,
    desc: [u8; 24],
    capacity: u16,
    error_event: usize,
}

impl Drop for Queue {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        wake.notify_all();
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetEvent(event: usize) -> i32;
    fn CreateEventW(security: *const c_void, manual: i32, initial: i32, name: *const u16) -> usize;
}

/// What the queues did, for a line in the log every 10 s while they work: requests, bytes, failed, statuses,
/// signals, events, entries run without a submit.
static DONE: [std::sync::atomic::AtomicU64; 7] = [const { std::sync::atomic::AtomicU64::new(0) }; 7];

fn count(k: usize, n: u64) {
    use std::sync::atomic::Ordering;
    let total = DONE[k].fetch_add(n, Ordering::Relaxed) + n;
    static LAST: base::sync::Lock<Option<std::time::Instant>> = base::sync::Lock::new(None);
    let mut last = LAST.lock();
    let landmark = k != 1 && k != 0 && total.is_power_of_two() || k == 0 && total.is_power_of_two();
    if landmark || last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(10)) {
        *last = Some(std::time::Instant::now());
        let d: Vec<u64> = DONE.iter().map(|x| x.load(Ordering::Relaxed)).collect();
        log::line(&format!("storage: {} requests ({} MiB), {} failed, {} statuses, {} signals, {} events, {} run without a submit so far", d[0], d[1] >> 20, d[2], d[3], d[4], d[5], d[6]));
    }
}

fn work(shared: Arc<(Mutex<Waiting>, Condvar)>, error_event: usize) {
    let (lock, wake) = &*shared;
    loop {
        let entry = {
            let mut w = lock.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some(e) = w.submitted.pop_front() {
                    break e;
                }
                if w.closed {
                    return;
                }
                // Requests the game enqueued without a Submit run too once they have waited a moment (the
                // console's queue starts on its own; a game waiting on one it never submitted would wait forever).
                let (next, timeout) = wake.wait_timeout(w, std::time::Duration::from_millis(2)).unwrap_or_else(|p| p.into_inner());
                w = next;
                if timeout.timed_out() && w.submitted.is_empty() && !w.pending.is_empty() {
                    let p = std::mem::take(&mut w.pending);
                    count(6, p.len() as u64);
                    w.submitted.extend(p);
                }
            }
        };
        match entry {
            Entry::Request(r) => {
                let cancelled = lock.lock().unwrap_or_else(|p| p.into_inner()).cancelled.iter().any(|&(m, v)| r.cancellation_tag & m == v);
                if cancelled {
                    continue;
                }
                let hr = guard("DirectStorage request", 0x8000_4005u32 as i32, || request::run(&r));
                count(0, 1);
                count(1, r.destination_size as u64);
                if hr != 0 {
                    count(2, 1);
                    let mut w = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if w.failed.is_none() {
                        log::line(&format!("storage: a request failed ({hr:#x}): {}", r.describe()));
                        w.failed = Some((hr, r.describe()));
                        if error_event != 0 {
                            // SAFETY: our error event.
                            unsafe { SetEvent(error_event) };
                        }
                    }
                }
            }
            Entry::Status(s, index) => {
                let hr = lock.lock().unwrap_or_else(|p| p.into_inner()).failed.as_ref().map_or(0, |f| f.0);
                // SAFETY: the game's status array, ours, held since it was enqueued.
                if let Some(st) = unsafe { com::state(s as *mut Object<Status>) } {
                    st.set(index, hr);
                }
                count(3, 1);
                release(s);
            }
            Entry::Signal(f, value) => {
                // SAFETY: the game's fence's Signal, held since it was enqueued.
                let signal: extern "system" fn(usize, u64) -> i32 = unsafe { std::mem::transmute(call(f, FENCE_SIGNAL)) };
                signal(f, value);
                release(f);
                count(4, 1);
            }
            Entry::Event(e) => {
                // SAFETY: the game's event.
                unsafe { SetEvent(e) };
                count(5, 1);
            }
        }
    }
}

fn queue<'a>(this: *mut Object<Queue>) -> Option<&'a mut Queue> {
    // SAFETY: the game calls queue methods with our queues.
    unsafe { com::state(this) }
}

fn enqueue(this: *mut Object<Queue>, e: Entry) {
    let Some(q) = queue(this) else { return };
    let (lock, wake) = &*q.shared;
    let mut w = lock.lock().unwrap_or_else(|p| p.into_inner());
    w.pending.push(e);
    if w.pending.len() >= (q.capacity as usize / 2).max(1) {
        let p = std::mem::take(&mut w.pending);
        w.submitted.extend(p);
        wake.notify_one();
    }
}

extern "system" fn enqueue_request(this: *mut Object<Queue>, r: *const c_void) {
    guard("IDStorageQueueX::EnqueueRequest", (), || {
        if let Some(r) = request::copy(r) {
            enqueue(this, Entry::Request(r));
        }
    })
}

extern "system" fn enqueue_status(this: *mut Object<Queue>, status: *mut Object<Status>, index: u32) {
    guard("IDStorageQueueX::EnqueueStatus", (), || {
        // SAFETY: the game's status array, ours.
        let Some(s) = (unsafe { com::state(status) }) else { return };
        s.reset(index);
        add_ref(status as usize);
        enqueue(this, Entry::Status(status as usize, index));
    })
}

extern "system" fn enqueue_signal(this: *mut Object<Queue>, fence: usize, value: u64) {
    guard("IDStorageQueueX::EnqueueSignal", (), || {
        if fence == 0 {
            return;
        }
        add_ref(fence);
        enqueue(this, Entry::Signal(fence, value));
    })
}

extern "system" fn enqueue_set_event(this: *mut Object<Queue>, event: usize) {
    guard("IDStorageQueueX::EnqueueSetEvent", (), || enqueue(this, Entry::Event(event)))
}

extern "system" fn submit(this: *mut Object<Queue>) {
    guard("IDStorageQueueX::Submit", (), || {
        let Some(q) = queue(this) else { return };
        let (lock, wake) = &*q.shared;
        let mut w = lock.lock().unwrap_or_else(|p| p.into_inner());
        let p = std::mem::take(&mut w.pending);
        w.submitted.extend(p);
        wake.notify_one();
    })
}

extern "system" fn cancel(this: *mut Object<Queue>, mask: u64, value: u64) {
    guard("IDStorageQueueX::CancelRequestsWithTag", (), || {
        if let Some(q) = queue(this) {
            q.shared.0.lock().unwrap_or_else(|p| p.into_inner()).cancelled.push((mask, value));
        }
    })
}

extern "system" fn close(_this: *mut Object<Queue>) {}

extern "system" fn get_error_event(this: *mut Object<Queue>) -> usize {
    queue(this).map_or(0, |q| q.error_event)
}

/// `DSTORAGE_ERROR_RECORD`'s first fields: the count of failures, then the first one's result.
extern "system" fn retrieve_error_record(this: *mut Object<Queue>, record: *mut u32) {
    guard("IDStorageQueueX::RetrieveErrorRecord", (), || {
        let (Some(q), false) = (queue(this), record.is_null()) else { return };
        let failed = q.shared.0.lock().unwrap_or_else(|p| p.into_inner()).failed.clone();
        // SAFETY: the game's record: its failure count and first failure's result first.
        unsafe {
            *record = failed.is_some() as u32;
            *record.add(1) = failed.map_or(0, |f| f.0 as u32);
        }
    })
}

extern "system" fn query(this: *mut Object<Queue>, info: *mut u8) {
    guard("IDStorageQueueX::Query", (), || {
        let (Some(q), false) = (queue(this), info.is_null()) else { return };
        let used = {
            let w = q.shared.0.lock().unwrap_or_else(|p| p.into_inner());
            w.pending.len() + w.submitted.len()
        };
        // SAFETY: the game's DSTORAGE_QUEUE_INFO: its description, then the free slots and the requests until
        // the next automatic submit.
        unsafe {
            std::ptr::copy_nonoverlapping(q.desc.as_ptr(), info, 24);
            *(info.add(24) as *mut u16) = q.capacity.saturating_sub(used as u16);
            *(info.add(26) as *mut u16) = (q.capacity / 2).saturating_sub(used as u16);
        }
    })
}

/// A queue from `DSTORAGE_QUEUE_DESC` (source type, capacity, priority, name).
pub fn create(desc: *const u8) -> Option<*mut Object<Queue>> {
    if desc.is_null() {
        return None;
    }
    let mut d = [0u8; 24];
    // SAFETY: the game's description.
    unsafe { std::ptr::copy_nonoverlapping(desc, d.as_mut_ptr(), 24) };
    let capacity = u16::from_le_bytes([d[8], d[9]]).clamp(0x80, 0x2000);
    // SAFETY: an unnamed auto-reset event.
    let error_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    let shared = Arc::new((Mutex::new(Waiting::default()), Condvar::new()));
    let worker = shared.clone();
    std::thread::Builder::new().name("larp storage".into()).spawn(move || work(worker, error_event)).ok()?;
    let ours = [
        ("EnqueueRequest", enqueue_request as *const () as usize),
        ("EnqueueStatus", enqueue_status as *const () as usize),
        ("EnqueueSignal", enqueue_signal as *const () as usize),
        ("Submit", submit as *const () as usize),
        ("CancelRequestsWithTag", cancel as *const () as usize),
        ("Close", close as *const () as usize),
        ("GetErrorEvent", get_error_event as *const () as usize),
        ("RetrieveErrorRecord", retrieve_error_record as *const () as usize),
        ("Query", query as *const () as usize),
        ("EnqueueSetEvent", enqueue_set_event as *const () as usize),
        ("Query1", query as *const () as usize),
    ];
    Some(com::object(&QUEUE, &ours, Queue { shared, desc: d, capacity, error_event }))
}
