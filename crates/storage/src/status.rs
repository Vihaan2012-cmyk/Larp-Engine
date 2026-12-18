//! `IDStorageStatusArrayX`: an entry per status the game enqueues, complete once everything enqueued before it
//! is done, with the first failure among them.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use base::com::{self, Interface, Object};

pub static STATUS: Interface = Interface { name: "IDStorageStatusArrayX", methods: &["IsComplete", "GetHResult"] };

pub struct Status {
    pub entries: Vec<(AtomicBool, AtomicI32)>,
}

impl Status {
    pub fn reset(&self, index: u32) {
        if let Some((done, hr)) = self.entries.get(index as usize) {
            done.store(false, Ordering::Release);
            hr.store(0, Ordering::Release);
        }
    }

    pub fn set(&self, index: u32, result: i32) {
        if let Some((done, hr)) = self.entries.get(index as usize) {
            hr.store(result, Ordering::Release);
            done.store(true, Ordering::Release);
        }
    }
}

extern "system" fn is_complete(this: *mut Object<Status>, index: u32) -> bool {
    // SAFETY: one of our status arrays.
    unsafe { com::state(this) }.and_then(|s| s.entries.get(index as usize)).is_none_or(|(d, _)| d.load(Ordering::Acquire))
}

extern "system" fn get_hresult(this: *mut Object<Status>, index: u32) -> i32 {
    // SAFETY: one of our status arrays.
    unsafe { com::state(this) }.and_then(|s| s.entries.get(index as usize)).map_or(0, |(_, h)| h.load(Ordering::Acquire))
}

pub fn create(capacity: u32) -> *mut Object<Status> {
    let entries = (0..capacity.min(1 << 20)).map(|_| (AtomicBool::new(true), AtomicI32::new(0))).collect();
    let ours = [("IsComplete", is_complete as *const () as usize), ("GetHResult", get_hresult as *const () as usize)];
    com::object(&STATUS, &ours, Status { entries })
}
