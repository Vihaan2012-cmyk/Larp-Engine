//! One request: read, decompress, write.

use std::ffi::c_void;
use std::io::Read;

use base::com::{self, Object};
use base::log;

use crate::file::File;

/// `DSTORAGE_REQUEST`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Request {
    pub options: u64,
    pub destination: u64,
    pub destination_page_offset: u16,
    _union: [u8; 6],
    pub destination_size: u32,
    pub source: u64,
    pub source_offset: u64,
    pub source_size: u32,
    pub intermediate_size: u32,
    pub cancellation_tag: u64,
    pub name: *const u8,
}

// SAFETY: plain data (pointers into the game's memory, used on our threads as the console uses them).
unsafe impl Send for Request {}

const E_FAIL: i32 = 0x8000_4005u32 as i32;
/// `E_DSTORAGE_DECOMPRESSION_ERROR` and friends are DirectStorage's own; a failed read reports this.
const E_READ: i32 = 0x8007_001Eu32 as i32;
const PAGE: u64 = 64 << 10;

impl Request {
    fn zlib(&self) -> bool {
        self.options & 1 != 0
    }

    fn bcpack(&self) -> u8 {
        (self.options >> 1 & 0xF) as u8
    }

    fn swizzle(&self) -> u64 {
        self.options >> 5 & 0xFFFF
    }

    fn destination_pages(&self) -> bool {
        self.options >> 21 & 1 != 0
    }

    fn source_memory(&self) -> bool {
        self.options >> 22 & 1 != 0
    }

    fn source_pages(&self) -> bool {
        self.options >> 23 & 1 != 0
    }

    pub fn describe(&self) -> String {
        // SAFETY: the game's request name, if any.
        let name = if self.name.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(self.name as *const std::ffi::c_char) }.to_string_lossy().into_owned() };
        format!("{name} ({} bytes to {:#x}, options {:#x})", self.source_size, self.destination, self.options)
    }
}

fn read_pages(pages: u64, offset: u64, out: &mut [u8]) -> bool {
    let mut done = 0usize;
    let mut at = offset;
    while done < out.len() {
        // SAFETY: the game's page number array, long enough for the request.
        let number = unsafe { *((pages + 8 * (at / PAGE)) as *const u64) };
        let Some(page) = memory::pages::pointer(number) else { return false };
        let n = ((PAGE - at % PAGE) as usize).min(out.len() - done);
        // SAFETY: inside the page.
        unsafe { std::ptr::copy_nonoverlapping((page + at % PAGE) as *const u8, out[done..].as_mut_ptr(), n) };
        done += n;
        at += n as u64;
    }
    true
}

fn source(r: &Request) -> Result<Vec<u8>, i32> {
    let mut data = vec![0u8; r.source_size as usize];
    if r.source_pages() {
        return if read_pages(r.source, r.source_offset & 0xFFFF, &mut data) { Ok(data) } else { Err(E_READ) };
    }
    if r.source_memory() {
        if r.source == 0 {
            return Err(E_READ);
        }
        // SAFETY: the game's source memory of `source_size` bytes.
        unsafe { std::ptr::copy_nonoverlapping(r.source as *const u8, data.as_mut_ptr(), data.len()) };
        return Ok(data);
    }
    // SAFETY: the game's file object, ours.
    let Some(f) = (unsafe { com::state(r.source as *mut Object<File>) }) else { return Err(E_READ) };
    match f.read_at(r.source_offset, &mut data) {
        Ok(n) if n == data.len() => Ok(data),
        Ok(n) => {
            log::once(&format!("short {}", f.path), &format!("storage: {} ends before {} bytes at {:#x} ({n} read)", f.path, data.len(), r.source_offset));
            data.truncate(n);
            Ok(data)
        }
        Err(e) => {
            log::once(&format!("read {}", f.path), &format!("storage: reading {} failed: {e}", f.path));
            Err(E_READ)
        }
    }
}

fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, i32> {
    let mut out = Vec::with_capacity(limit);
    let mut z = flate2::read::ZlibDecoder::new(data).take(limit as u64);
    z.read_to_end(&mut out).map_err(|e| {
        log::once("zlib", &format!("storage: zlib stream failed: {e}"));
        E_FAIL
    })?;
    Ok(out)
}

fn write(r: &Request, data: &[u8]) -> bool {
    let n = data.len().min(r.destination_size as usize);
    if r.destination_pages() {
        let mut done = 0usize;
        let mut at = r.destination_page_offset as u64;
        while done < n {
            // SAFETY: the game's page number array, long enough for the request.
            let number = unsafe { *((r.destination + 8 * (at / PAGE)) as *const u64) };
            let Some(page) = memory::pages::pointer(number) else { return false };
            let k = ((PAGE - at % PAGE) as usize).min(n - done);
            // SAFETY: inside the page.
            unsafe { std::ptr::copy_nonoverlapping(data[done..].as_ptr(), (page + at % PAGE) as *mut u8, k) };
            memory::pages::wrote_page(number);
            done += k;
            at += k as u64;
        }
        return true;
    }
    if r.destination == 0 {
        return false;
    }
    if memory::pages::window(r.destination).is_some() {
        let mut done = 0usize;
        while done < n {
            let at = r.destination + done as u64;
            let Some(p) = memory::resolve(at) else { return false };
            let k = ((PAGE - at % PAGE) as usize).min(n - done);
            // SAFETY: the page mapped at `at`.
            unsafe { std::ptr::copy_nonoverlapping(data[done..].as_ptr(), p as *mut u8, k) };
            done += k;
        }
        memory::pages::wrote(r.destination, n as u64);
        return true;
    }
    // SAFETY: the game's destination memory of `destination_size` bytes (its own, or a region of ours).
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), r.destination as *mut u8, n) };
    true
}

/// The swizzle modes' interleave patterns, in KiB: each part of the period is the next piece of its own stream.
fn pattern(mode: u64) -> Option<&'static [usize]> {
    Some(match mode {
        1 => &[4, 4, 8],
        2 => &[4, 4, 24],
        3 => &[4, 12, 4, 4, 8],
        4 => &[4, 12, 4, 12],
        _ => return None,
    })
}

/// Interleaves `data` as a swizzle mode says: the data is the pattern's streams one after another (each its part's
/// share of the length), the result takes a piece of each in turn. (The header says only "the output is
/// interleaved with a 4KB+4KB+8KB pattern"; this reading is unverified against the console.)
pub fn interleave(data: &[u8], parts: &[usize]) -> Vec<u8> {
    let period: usize = parts.iter().sum::<usize>() * 1024;
    let periods = data.len().div_ceil(period);
    let mut starts = Vec::with_capacity(parts.len());
    let mut at = 0;
    for &p in parts {
        starts.push(at);
        at += p * 1024 * periods;
    }
    let mut out = Vec::with_capacity(data.len());
    for k in 0..periods {
        for (i, &p) in parts.iter().enumerate() {
            let from = starts[i] + k * p * 1024;
            let piece = data.get(from.min(data.len())..(from + p * 1024).min(data.len())).unwrap_or(&[]);
            out.extend_from_slice(piece);
        }
    }
    out
}

/// Runs a request; its result.
pub fn run(r: &Request) -> i32 {
    let data = match source(r) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let data = if r.zlib() {
        let limit = if r.bcpack() != 0 { r.intermediate_size.max(r.source_size) } else { r.destination_size } as usize;
        match inflate(&data, limit.max(1)) {
            Ok(d) => d,
            Err(e) => return e,
        }
    } else {
        data
    };
    let data = match r.bcpack() {
        0 => data,
        mode => {
            let Some(codec) = bcpack::BcPackCodec::from_chunk_codec(mode) else { return E_FAIL };
            match bcpack::decode(codec, &data, r.destination_size as usize) {
                Ok(d) => d,
                Err(e) => {
                    log::once(&format!("bcpack {e}"), &format!("storage: BCPack failed ({e}): {}", r.describe()));
                    return E_FAIL;
                }
            }
        }
    };
    let data = match (r.swizzle(), pattern(r.swizzle())) {
        (0, _) => data,
        (_, Some(parts)) => {
            log::once(&format!("swizzle {}", r.swizzle()), &format!("storage: swizzle mode {} interleaved {parts:?} KiB (unverified reading of the header): {}", r.swizzle(), r.describe()));
            interleave(&data, parts)
        }
        (mode, None) => {
            log::once(&format!("swizzle {mode}"), &format!("storage: swizzle mode {mode} unknown (written as decoded): {}", r.describe()));
            data
        }
    };
    if !write(r, &data) {
        log::once("destination", &format!("storage: no memory at the destination: {}", r.describe()));
        return E_FAIL;
    }
    if !r.destination_pages() {
        graphics::uploads::written(r.destination, r.destination_size as u64);
    }
    0
}

/// The request the game passed, copied.
pub fn copy(p: *const c_void) -> Option<Request> {
    // SAFETY: the game's request.
    unsafe { (p as *const Request).as_ref() }.copied()
}

#[cfg(test)]
mod tests {
    #[test]
    fn interleaving_takes_each_stream_in_turn() {
        let k = 1024;
        let data: Vec<u8> = [vec![1u8; 8 * k], vec![2u8; 8 * k], vec![3u8; 16 * k]].concat();
        let out = super::interleave(&data, &[4, 4, 8]);
        assert_eq!(out.len(), data.len());
        assert!(out[..4 * k].iter().all(|&b| b == 1) && out[4 * k..8 * k].iter().all(|&b| b == 2) && out[8 * k..16 * k].iter().all(|&b| b == 3));
        assert!(out[16 * k..20 * k].iter().all(|&b| b == 1));
    }

    #[test]
    fn request_layout_is_the_headers() {
        use std::mem::offset_of;
        use super::Request;
        assert_eq!(offset_of!(Request, destination_size), 24);
        assert_eq!(offset_of!(Request, source), 32);
        assert_eq!(offset_of!(Request, source_size), 48);
        assert_eq!(offset_of!(Request, name), 64);
        assert_eq!(size_of::<Request>(), 72);
    }
}
