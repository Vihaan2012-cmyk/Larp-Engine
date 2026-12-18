//! `XGameSave`: the game's saves as folders and files on this machine, under
//! a folder the host gives ([`set_root`], under `out/`): a container is a
//! folder, a blob a file in it, and an update is written blob by blob when
//! submitted (to a temporary file each, then renamed over the old one).
//! Names are kept readable, with characters Windows does not allow in file
//! names written as `%XX`.

use std::collections::HashMap;
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::runtime_api::{implement, out};
use super::xtask::{self, E_INVALIDARG, E_POINTER, S_OK};

pub const CLASS: &str = "704c3f58-e629-4cc2-b197-30511b996fe2";
const E_GS_CONTAINER_NOT_FOUND: i32 = 0x8083_0006u32 as i32;
const E_GS_BLOB_NOT_FOUND: i32 = 0x8083_0007u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: i32 = 0x8007_007Au32 as i32;
/// What the game is told it has left (no quota is kept).
const QUOTA: i64 = 256 << 20;

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Where saves go (a folder under `out/`).
pub fn set_root(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = ROOT.set(dir);
}

fn root() -> PathBuf {
    ROOT.get().cloned().unwrap_or_else(|| PathBuf::from("out").join("saves"))
}

/// A name as a file name.
fn file_name(name: &str) -> String {
    let mut s = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-_. ".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn name_of(file: &str) -> String {
    let b = file.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&file[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn c_str(p: usize) -> Option<String> {
    if p == 0 {
        return None;
    }
    // SAFETY: the game's C string.
    Some(unsafe { CStr::from_ptr(p as *const std::ffi::c_char) }.to_string_lossy().into_owned())
}

struct Provider {
    dir: PathBuf,
}
struct Container {
    dir: PathBuf,
    name: String,
}
struct Update {
    container: PathBuf,
    display: Option<String>,
    writes: Vec<(String, Option<Vec<u8>>)>,
}

static NEXT: AtomicUsize = AtomicUsize::new(0x5A7E_0010);
static PROVIDERS: Mutex<Option<HashMap<usize, Provider>>> = Mutex::new(None);
static CONTAINERS: Mutex<Option<HashMap<usize, Container>>> = Mutex::new(None);
static UPDATES: Mutex<Option<HashMap<usize, Update>>> = Mutex::new(None);

fn new_id() -> usize {
    NEXT.fetch_add(0x10, Ordering::Relaxed)
}

fn provider_dir(h: usize) -> Option<PathBuf> {
    PROVIDERS.lock().unwrap().as_ref()?.get(&h).map(|p| p.dir.clone())
}

fn container(h: usize) -> Option<(PathBuf, String)> {
    CONTAINERS.lock().unwrap().as_ref()?.get(&h).map(|c| (c.dir.clone(), c.name.clone()))
}

/// The provider for a configuration: one folder per configuration id.
fn new_provider(config: Option<String>) -> usize {
    let dir = root().join(file_name(config.as_deref().unwrap_or("default")));
    let _ = std::fs::create_dir_all(&dir);
    let h = new_id();
    PROVIDERS.lock().unwrap().get_or_insert_with(HashMap::new).insert(h, Provider { dir });
    base::log::line(&format!("XGameSave: saves in {}", root().display()));
    h
}

/// A container's blobs: (name, size).
fn blobs(dir: &Path) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let f = e.file_name().to_string_lossy().into_owned();
            (!f.starts_with('~') && f != ".display").then(|| (name_of(&f), e.metadata().map_or(0, |m| m.len())))
        })
        .collect();
    v.sort();
    v
}

/// Calls the game's container-info callback for each container whose name
/// starts with `prefix` (all with none) until it returns false.
fn each_container(provider: usize, prefix: Option<&str>, exact: bool, context: usize, callback: usize) -> i32 {
    let Some(dir) = provider_dir(provider) else { return E_INVALIDARG };
    let mut found = false;
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| (name_of(&e.file_name().to_string_lossy()), e.path())).collect();
    names.sort();
    for (name, path) in names {
        let keep = match prefix {
            Some(p) if exact => name == p,
            Some(p) => name.starts_with(p),
            None => true,
        };
        if !keep {
            continue;
        }
        found = true;
        let b = blobs(&path);
        let display = std::fs::read_to_string(path.join(".display")).unwrap_or_else(|_| name.clone());
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        let cname = std::ffi::CString::new(name).unwrap_or_default();
        let cdisplay = std::ffi::CString::new(display).unwrap_or_default();
        // XGameSaveContainerInfo: name, displayName, blobCount, totalSize,
        // lastModifiedTime, needsSync.
        #[repr(C)]
        struct Info {
            name: *const std::ffi::c_char,
            display: *const std::ffi::c_char,
            count: u32,
            total: u64,
            modified: i64,
            needs_sync: bool,
        }
        let info = Info { name: cname.as_ptr(), display: cdisplay.as_ptr(), count: b.len() as u32, total: b.iter().map(|x| x.1).sum(), modified, needs_sync: false };
        type Cb = unsafe extern "system" fn(*const Info, usize) -> u8;
        // SAFETY: the game's XGameSaveContainerInfoCallback.
        let more = unsafe { std::mem::transmute::<usize, Cb>(callback)(&info, context) };
        if more == 0 {
            break;
        }
    }
    if exact && !found {
        return E_GS_CONTAINER_NOT_FOUND;
    }
    S_OK
}

fn each_blob(container_h: usize, prefix: Option<&str>, context: usize, callback: usize) -> i32 {
    let Some((dir, _)) = container(container_h) else { return E_INVALIDARG };
    for (name, size) in blobs(&dir) {
        if prefix.is_some_and(|p| !name.starts_with(p)) {
            continue;
        }
        let cname = std::ffi::CString::new(name).unwrap_or_default();
        #[repr(C)]
        struct Info {
            name: *const std::ffi::c_char,
            size: u32,
        }
        let info = Info { name: cname.as_ptr(), size: size as u32 };
        type Cb = unsafe extern "system" fn(*const Info, usize) -> u8;
        // SAFETY: the game's XGameSaveBlobInfoCallback.
        if unsafe { std::mem::transmute::<usize, Cb>(callback)(&info, context) } == 0 {
            break;
        }
    }
    S_OK
}

/// The blobs a read returns, laid out as `XGameSaveReadBlobData` gives
/// them: the `XGameSaveBlob` array (name, size, data), then each name and
/// data. Offsets are relative; [`place`] makes them pointers.
fn read_blobs(dir: &Path, names: Option<Vec<String>>) -> Result<Vec<(String, Vec<u8>)>, i32> {
    let names = names.unwrap_or_else(|| blobs(dir).into_iter().map(|b| b.0).collect());
    names
        .into_iter()
        .map(|n| match std::fs::read(dir.join(file_name(&n))) {
            Ok(d) => Ok((n, d)),
            Err(_) => Err(E_GS_BLOB_NOT_FOUND),
        })
        .collect()
}

fn layout_size(blobs: &[(String, Vec<u8>)]) -> usize {
    blobs.len() * 24 + blobs.iter().map(|(n, d)| (n.len() + 1).next_multiple_of(8) + d.len().next_multiple_of(8)).sum::<usize>()
}

/// Writes the blobs into the caller's buffer at `at` (of `size` bytes).
fn place(blobs: &[(String, Vec<u8>)], at: usize, size: usize) -> i32 {
    if layout_size(blobs) > size {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    let mut tail = at + blobs.len() * 24;
    for (k, (name, data)) in blobs.iter().enumerate() {
        // SAFETY: inside the caller's buffer (its size checked above).
        unsafe {
            let n = tail;
            std::ptr::copy_nonoverlapping(name.as_ptr(), n as *mut u8, name.len());
            *((n + name.len()) as *mut u8) = 0;
            tail += (name.len() + 1).next_multiple_of(8);
            let d = tail;
            std::ptr::copy_nonoverlapping(data.as_ptr(), d as *mut u8, data.len());
            tail += data.len().next_multiple_of(8);
            let e = (at + k * 24) as *mut u64;
            e.write_unaligned(n as u64);
            e.add(1).write_unaligned(data.len() as u64);
            e.add(2).write_unaligned(d as u64);
        }
    }
    S_OK
}

fn names_arg(p: usize, count: u32) -> Option<Vec<String>> {
    if p == 0 || count == 0 {
        return None;
    }
    // SAFETY: the game's array of `count` C strings.
    Some((0..count as usize).filter_map(|k| c_str(unsafe { *(p as *const usize).add(k) })).collect())
}

fn submit(update: usize) -> i32 {
    let Some(u) = UPDATES.lock().unwrap().as_mut().and_then(|m| m.remove(&update)) else { return E_INVALIDARG };
    let _ = std::fs::create_dir_all(&u.container);
    if let Some(d) = &u.display {
        let _ = std::fs::write(u.container.join(".display"), d);
    }
    for (name, data) in u.writes {
        let path = u.container.join(file_name(&name));
        match data {
            Some(bytes) => {
                let tmp = u.container.join(format!("~{}", file_name(&name)));
                if std::fs::write(&tmp, &bytes).is_err() || std::fs::rename(&tmp, &path).is_err() {
                    return 0x8007_001Du32 as i32; // write fault
                }
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    S_OK
}

fn delete(provider: usize, name: usize) -> i32 {
    let (Some(dir), Some(n)) = (provider_dir(provider), c_str(name)) else { return E_INVALIDARG };
    match std::fs::remove_dir_all(dir.join(file_name(&n))) {
        Ok(()) => S_OK,
        Err(_) => E_GS_CONTAINER_NOT_FOUND,
    }
}

/// Registers the save slots.
pub fn register() {
    let c = CLASS;
    // XGameSaveInitializeProvider(user, configId, syncOnDemand, provider*)
    implement(c, 3, |_, a| {
        out(a.get(3), new_provider(c_str(a.get(1))));
        0
    });
    // ...Async(user, configId, syncOnDemand, block) / Result(block, provider*)
    implement(c, 4, |_, a| {
        let h = new_provider(c_str(a.get(1)));
        i64::from(xtask::begin_native(a.get(3), 0, S_OK, h.to_le_bytes().to_vec()))
    });
    implement(c, 5, |_, a| {
        let mut h = 0usize;
        let r = xtask::get_result(a.get(0), 0, 8, &mut h as *mut usize as usize, 0);
        out(a.get(1), if r >= 0 { h } else { 0 });
        i64::from(r)
    });
    implement(c, 6, |_, a| {
        PROVIDERS.lock().unwrap().as_mut().map(|m| m.remove(&a.get(0)));
        0
    });
    implement(c, 7, |_, a| {
        out(a.get(1), QUOTA);
        0
    });
    implement(c, 8, |_, a| i64::from(xtask::begin_native(a.get(1), 0, S_OK, QUOTA.to_le_bytes().to_vec())));
    implement(c, 9, |_, a| i64::from(xtask::get_result(a.get(0), 0, 8, a.get(1), 0)));
    // DeleteContainer(provider, name) / Async(provider, name, block) / Result(block)
    implement(c, 10, |_, a| i64::from(delete(a.get(0), a.get(1))));
    implement(c, 11, |_, a| i64::from(xtask::begin_native(a.get(2), 0, delete(a.get(0), a.get(1)), Vec::new())));
    implement(c, 12, |_, a| i64::from(xtask::get_status(a.get(0), false)));
    implement(c, 13, |_, a| i64::from(each_container(a.get(0), c_str(a.get(1)).as_deref(), true, a.get(2), a.get(3))));
    implement(c, 14, |_, a| i64::from(each_container(a.get(0), None, false, a.get(1), a.get(2))));
    implement(c, 15, |_, a| i64::from(each_container(a.get(0), c_str(a.get(1)).as_deref(), false, a.get(2), a.get(3))));
    // CreateContainer(provider, name, container*)
    implement(c, 16, |_, a| {
        let (Some(dir), Some(n)) = (provider_dir(a.get(0)), c_str(a.get(1))) else { return i64::from(E_INVALIDARG) };
        let h = new_id();
        CONTAINERS.lock().unwrap().get_or_insert_with(HashMap::new).insert(h, Container { dir: dir.join(file_name(&n)), name: n });
        out(a.get(2), h);
        0
    });
    implement(c, 17, |_, a| {
        CONTAINERS.lock().unwrap().as_mut().map(|m| m.remove(&a.get(0)));
        0
    });
    implement(c, 18, |_, a| i64::from(each_blob(a.get(0), None, a.get(1), a.get(2))));
    implement(c, 19, |_, a| i64::from(each_blob(a.get(0), c_str(a.get(1)).as_deref(), a.get(2), a.get(3))));
    // ReadBlobData(container, names, count* (in/out), blobsSize, blobs)
    implement(c, 20, |_, a| {
        let Some((dir, _)) = container(a.get(0)) else { return i64::from(E_INVALIDARG) };
        // SAFETY: the in/out count.
        let count = if a.get(2) != 0 { unsafe { *(a.get(2) as *const u32) } } else { 0 };
        match read_blobs(&dir, names_arg(a.get(1), count)) {
            Ok(b) => {
                let r = place(&b, a.get(4), a.get(3));
                out(a.get(2), b.len() as u32);
                i64::from(r)
            }
            Err(e) => i64::from(e),
        }
    });
    // ReadBlobDataAsync(container, names, count, block): the result is the
    // laid-out blobs, placed when the game asks for them.
    implement(c, 21, |_, a| {
        let Some((dir, _)) = container(a.get(0)) else { return i64::from(E_INVALIDARG) };
        let r = read_blobs(&dir, names_arg(a.get(1), a.get(2) as u32));
        let block = a.get(3);
        match r {
            Ok(b) => {
                let size = layout_size(&b);
                READS.lock().unwrap().get_or_insert_with(HashMap::new).insert(block, b);
                i64::from(xtask::begin_native(block, 0, S_OK, vec![0; size.max(1)]))
            }
            Err(e) => i64::from(xtask::begin_native(block, 0, e, Vec::new())),
        }
    });
    // ReadBlobDataResult(block, blobsSize, blobs, count*)
    implement(c, 22, |_, a| {
        let block = a.get(0);
        let st = xtask::get_status(block, false);
        if st < 0 {
            return i64::from(st);
        }
        let Some(b) = READS.lock().unwrap().as_mut().and_then(|m| m.remove(&block)) else { return i64::from(E_INVALIDARG) };
        let r = place(&b, a.get(2), a.get(1));
        out(a.get(3), b.len() as u32);
        let mut sink = vec![0u8; layout_size(&b).max(1)];
        let _ = xtask::get_result(block, 0, sink.len(), sink.as_mut_ptr() as usize, 0);
        i64::from(r)
    });
    // CreateUpdate(container, displayName, update*)
    implement(c, 23, |_, a| {
        let Some((dir, _)) = container(a.get(0)) else { return i64::from(E_INVALIDARG) };
        let h = new_id();
        UPDATES.lock().unwrap().get_or_insert_with(HashMap::new).insert(h, Update { container: dir, display: c_str(a.get(1)), writes: Vec::new() });
        out(a.get(2), h);
        0
    });
    implement(c, 24, |_, a| {
        UPDATES.lock().unwrap().as_mut().map(|m| m.remove(&a.get(0)));
        0
    });
    // SubmitBlobWrite(update, name, data, size) / SubmitBlobDelete(update, name)
    implement(c, 25, |_, a| {
        let Some(n) = c_str(a.get(1)) else { return i64::from(E_INVALIDARG) };
        if a.get(2) == 0 && a.get(3) != 0 {
            return i64::from(E_POINTER);
        }
        // SAFETY: the game's data of `size` bytes.
        let data = if a.get(3) == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(a.get(2) as *const u8, a.get(3)) }.to_vec() };
        match UPDATES.lock().unwrap().as_mut().and_then(|m| m.get_mut(&a.get(0))) {
            Some(u) => {
                u.writes.push((n, Some(data)));
                0
            }
            None => i64::from(E_INVALIDARG),
        }
    });
    implement(c, 26, |_, a| {
        let Some(n) = c_str(a.get(1)) else { return i64::from(E_INVALIDARG) };
        match UPDATES.lock().unwrap().as_mut().and_then(|m| m.get_mut(&a.get(0))) {
            Some(u) => {
                u.writes.push((n, None));
                0
            }
            None => i64::from(E_INVALIDARG),
        }
    });
    implement(c, 27, |_, a| i64::from(submit(a.get(0))));
    implement(c, 28, |_, a| i64::from(xtask::begin_native(a.get(1), 0, submit(a.get(0)), Vec::new())));
    implement(c, 29, |_, a| i64::from(xtask::get_status(a.get(0), false)));
}

static READS: Mutex<Option<HashMap<usize, Vec<(String, Vec<u8>)>>>> = Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_blobs_lay_out() {
        assert_eq!(name_of(&file_name("save:01/a*b")), "save:01/a*b");
        let b = vec![("x".to_string(), vec![1u8, 2, 3]), ("yy".to_string(), vec![9u8; 9])];
        let n = layout_size(&b);
        let mut buf = vec![0u64; n.div_ceil(8)];
        assert_eq!(place(&b, buf.as_mut_ptr() as usize, n), S_OK);
        // The second entry's size and data.
        assert_eq!(buf[4], 9);
        // SAFETY: a pointer into `buf`.
        assert_eq!(unsafe { *(buf[5] as *const u8) }, 9);
        assert_eq!(place(&b, buf.as_mut_ptr() as usize, n - 1), E_NOT_SUFFICIENT_BUFFER);
    }

    #[test]
    fn a_container_is_written_and_read_back() {
        let dir = std::env::temp_dir().join(format!("larp-saves-{}", std::process::id()));
        let _ = ROOT.set(dir.clone());
        let p = new_provider(Some("cfg".into()));
        let pdir = provider_dir(p).unwrap();
        let h = new_id();
        CONTAINERS.lock().unwrap().get_or_insert_with(HashMap::new).insert(h, Container { dir: pdir.join("slot1"), name: "slot1".into() });
        let u = new_id();
        UPDATES.lock().unwrap().get_or_insert_with(HashMap::new).insert(u, Update { container: pdir.join("slot1"), display: Some("Slot 1".into()), writes: vec![("data".into(), Some(vec![7; 5]))] });
        assert_eq!(submit(u), S_OK);
        let r = read_blobs(&pdir.join("slot1"), None).unwrap();
        assert_eq!(r, vec![("data".to_string(), vec![7u8; 5])]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
