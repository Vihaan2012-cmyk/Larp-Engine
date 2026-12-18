//! Console D3D12 objects: the function table first, then the console's flag word and reference count (inline
//! code in the game reads both), then the object's console fields and our state (`T`, `#[repr(C)]` when it
//! starts with console fields).
//!
//! Each interface's table is made once, from its slot order (`tables`) and the methods we write
//! (`methods!`); a slot we have not written is a stub that names `Interface::Method` in larp.log once and
//! answers 0. QueryInterface answers for the object's interface and every interface it derives from.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::interfaces::INTERFACES;
use base::log;
use base::sync::Lock;

#[repr(C)]
pub struct Object<T> {
    table: *const usize,
    flags: u32,
    refs: AtomicU32,
    pub state: T,
}

/// What an object answers QueryInterface for: its interface and every base, by IID.
pub struct Kind {
    pub interface: &'static str,
    pub table: &'static str,
    pub slots: &'static [&'static str],
}

pub const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
pub const E_POINTER: i32 = 0x8000_4003u32 as i32;
pub const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
pub const E_FAIL: i32 = 0x8000_4005u32 as i32;
pub const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
pub const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;

static TABLES: Lock<Option<HashMap<&'static str, usize>>> = Lock::new(None);
static FAMILIES: Lock<Option<HashMap<usize, (&'static str, Vec<[u8; 16]>)>>> = Lock::new(None);

/// The IIDs `interface` answers for: its own and its bases', IUnknown's last.
fn family(interface: &str) -> Vec<[u8; 16]> {
    const IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    let mut out = Vec::new();
    let mut name = interface;
    while let Some(&(_, iid, base)) = INTERFACES.iter().find(|(n, _, _)| *n == name) {
        out.push(iid);
        name = base;
    }
    out.push(IUNKNOWN);
    out
}

/// Whether an object of `interface` answers for `iid`.
pub fn answers(interface: &str, iid: &[u8; 16]) -> bool {
    family(interface).contains(iid)
}

extern "system" fn query_interface(this: *mut Object<()>, iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: one of our objects, the caller's IID and out pointer.
    unsafe {
        let table = (*this).table as usize;
        let families = FAMILIES.lock();
        let (name, iids) = families.as_ref().and_then(|f| f.get(&table)).map(|(n, i)| (*n, i.as_slice())).unwrap_or(("?", &[]));
        if iid.is_null() || !iids.contains(&*iid) {
            let wanted = if iid.is_null() { "null".into() } else { base::log::guid(&*iid) };
            log::line(&format!("gfx: {name} asked for interface {wanted}: no"));
            *out = std::ptr::null_mut();
            return E_NOINTERFACE;
        }
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        *out = this as *mut c_void;
    }
    0
}

extern "system" fn add_ref(this: *mut Object<()>) -> u32 {
    // SAFETY: one of our objects.
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

extern "system" fn release<T>(this: *mut Object<T>) -> u32 {
    // SAFETY: one of our objects; the last reference frees it.
    unsafe {
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            drop(Box::from_raw(this));
        }
        left
    }
}

/// `kind`'s table with `ours` in their slots, made once.
fn table<T>(kind: &Kind, ours: &[(&str, usize)]) -> *const usize {
    let mut tables = TABLES.lock();
    let tables = tables.get_or_insert_with(HashMap::new);
    if let Some(&t) = tables.get(kind.interface) {
        return t as *const usize;
    }
    for (name, _) in ours {
        if !kind.slots.contains(name) {
            log::line(&format!("graphics: {} has no method {name} (left out)", kind.table));
        }
    }
    let entries: Vec<usize> = kind
        .slots
        .iter()
        .enumerate()
        .map(|(k, m)| match (k, ours.iter().find(|(n, _)| n == m)) {
            (_, Some(&(_, f))) => f,
            (0, None) => query_interface as *const () as usize,
            (1, None) => add_ref as *const () as usize,
            (2, None) => release::<T> as *const () as usize,
            (_, None) => base::com::stub(&format!("{}::{m}", kind.interface)),
        })
        .collect();
    let t = Box::leak(entries.into_boxed_slice()).as_ptr();
    tables.insert(kind.interface, t as usize);
    FAMILIES.lock().get_or_insert_with(HashMap::new).insert(t as usize, (kind.interface, family(kind.interface)));
    t
}

/// A new object of `kind` holding `state`, with one reference.
pub fn new<T>(kind: &Kind, ours: &[(&str, usize)], state: T) -> *mut Object<T> {
    Box::into_raw(Box::new(Object { table: table::<T>(kind, ours), flags: 0, refs: AtomicU32::new(1), state }))
}

/// Our state behind a pointer the game passed, if it is one of our objects of `kind` (anything else, null
/// included, gives None).
pub fn cast<'a, T>(p: *mut c_void, kind: &Kind) -> Option<&'a mut T> {
    if p.is_null() {
        return None;
    }
    let table = TABLES.lock().as_ref()?.get(kind.interface).copied()?;
    // SAFETY: a non-null object pointer the game passed; its first word is its table, and only objects made
    // by `new` with `kind` carry that table.
    unsafe {
        let o = p as *mut Object<T>;
        ((*o).table as usize == table).then(|| &mut (*o).state)
    }
}

/// Takes a reference on an object of ours (through its own table: AddRef).
pub fn retain(p: *mut c_void) {
    if !p.is_null() {
        // SAFETY: one of our objects: its table's second slot is AddRef.
        unsafe {
            let f: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*(*(p as *const *const usize)).add(1));
            f(p);
        }
    }
}

/// Gives a reference back (Release through its table).
pub fn release_ref(p: *mut c_void) {
    if !p.is_null() {
        // SAFETY: one of our objects: its table's third slot is Release.
        unsafe {
            let f: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*(*(p as *const *const usize)).add(2));
            f(p);
        }
    }
}

/// Writes `object` to the caller's out pointer (or drops it when there is none).
///
/// # Safety
/// `out` must be null or writable.
pub unsafe fn give<T>(object: *mut Object<T>, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        release(object);
        return 0;
    }
    // SAFETY: as the caller promises.
    unsafe { *out = object as *mut c_void };
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_the_consoles() {
        assert_eq!(std::mem::offset_of!(Object<u64>, flags), 8);
        assert_eq!(std::mem::offset_of!(Object<u64>, refs), 12);
        assert_eq!(std::mem::offset_of!(Object<u64>, state), 16);
    }

    #[test]
    fn families_reach_iunknown() {
        let iid = |n: &str| INTERFACES.iter().find(|(m, _, _)| *m == n).unwrap().1;
        let f = family("ID3D12Device11");
        for n in ["ID3D12Device11", "ID3D12Device", "ID3D12Object", "IGraphicsUnknown"] {
            assert!(f.contains(&iid(n)), "{n}");
        }
        assert!(!f.contains(&iid("ID3D12Resource")));
        assert!(family("ID3D12GraphicsCommandList8").contains(&iid("ID3D12CommandList")));
    }
}
