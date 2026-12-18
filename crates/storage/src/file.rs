//! `IDStorageFileX`: a file opened for reading at any offset from any thread.

use std::ffi::c_void;
use std::os::windows::fs::FileExt;

use base::com::{self, Interface, Object};

pub static FILE: Interface = Interface { name: "IDStorageFileX", methods: &["Close", "GetHandle"] };

pub struct File {
    pub path: String,
    pub file: Option<std::fs::File>,
}

impl File {
    /// Reads `out.len()` bytes at `offset`; the count read.
    pub fn read_at(&self, offset: u64, out: &mut [u8]) -> std::io::Result<usize> {
        let f = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        let mut done = 0;
        while done < out.len() {
            let n = f.seek_read(&mut out[done..], offset + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }
}

extern "system" fn close(this: *mut Object<File>) {
    // SAFETY: one of our files.
    if let Some(f) = unsafe { com::state(this) } {
        f.file = None;
    }
}

extern "system" fn get_handle(this: *mut Object<File>) -> *mut c_void {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: one of our files.
    unsafe { com::state(this) }.and_then(|f| f.file.as_ref()).map_or(std::ptr::null_mut(), |f| f.as_raw_handle())
}

/// Opens the game's `path` (console drives mapped); None when it is not there.
pub fn open(path: &str) -> Option<*mut Object<File>> {
    let pc = runtime::files::map(path);
    let file = std::fs::File::open(&pc).ok()?;
    let ours = [("Close", close as *const () as usize), ("GetHandle", get_handle as *const () as usize)];
    Some(com::object(&FILE, &ours, File { path: pc, file: Some(file) }))
}
