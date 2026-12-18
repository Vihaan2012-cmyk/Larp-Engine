//! `DStorageGetFactory` and `IDStorageFactoryX` (X1, X2).

use std::ffi::c_void;

use base::com::{self, Interface};
use base::{guard, log};

use crate::{file, queue, status};

const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`.
const NOT_FOUND: i32 = 0x8007_0002u32 as i32;

pub static FACTORY: Interface = Interface {
    name: "IDStorageFactoryX",
    methods: &["CreateQueue", "OpenFile", "CreateStatusArray", "SetCpuAffinity", "SetDebugFlags", "SetStagingBufferSize", "GetStats", "CreateQueue1"],
};

extern "system" fn create_queue(_this: *mut c_void, desc: *const u8, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    guard("IDStorageFactoryX::CreateQueue", E_FAIL, || match queue::create(desc) {
        // SAFETY: the caller's out pointer.
        Some(q) => unsafe { com::give(q, out) },
        None => E_INVALIDARG,
    })
}

extern "system" fn open_file(_this: *mut c_void, path: *const u16, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    guard("IDStorageFactoryX::OpenFile", E_FAIL, || {
        if path.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: the game's NUL-terminated path.
        let p = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(path, (0..32768).take_while(|&k| *path.add(k) != 0).count())) };
        match file::open(&p) {
            Some(f) => {
                log::line(&format!("storage: open {p}"));
                // SAFETY: the caller's out pointer.
                unsafe { com::give(f, out) }
            }
            None => {
                log::line(&format!("storage: open {p}: not found"));
                NOT_FOUND
            }
        }
    })
}

extern "system" fn create_status_array(_this: *mut c_void, capacity: u32, _name: *const u8, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    // SAFETY: the caller's out pointer.
    guard("IDStorageFactoryX::CreateStatusArray", E_FAIL, || unsafe { com::give(status::create(capacity), out) })
}

extern "system" fn set_cpu_affinity(_this: *mut c_void, _affinity: u64) -> i32 {
    0
}

extern "system" fn set_debug_flags(_this: *mut c_void, _flags: u32) {}

extern "system" fn set_staging_buffer_size(_this: *mut c_void, _size: u32) -> i32 {
    0
}

extern "system" fn get_stats(_this: *mut c_void, _stats: *mut c_void) {}

#[unsafe(export_name = "DStorageGetFactory")]
extern "system" fn get_factory(_iid: *const u8, out: *mut *mut c_void) -> i32 {
    guard("DStorageGetFactory", E_FAIL, || {
        let f = |p: *const ()| p as usize;
        let ours = [
            ("CreateQueue", f(create_queue as *const ())),
            ("OpenFile", f(open_file as *const ())),
            ("CreateStatusArray", f(create_status_array as *const ())),
            ("SetCpuAffinity", f(set_cpu_affinity as *const ())),
            ("SetDebugFlags", f(set_debug_flags as *const ())),
            ("SetStagingBufferSize", f(set_staging_buffer_size as *const ())),
            ("GetStats", f(get_stats as *const ())),
            ("CreateQueue1", f(create_queue as *const ())),
        ];
        // SAFETY: the caller's out pointer.
        unsafe { com::give(com::object(&FACTORY, &ours, ()), out) }
    })
}
