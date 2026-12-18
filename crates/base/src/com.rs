//! COM-shaped objects for the Xbox interfaces that are plain COM (DirectStorage, audio, input): a function
//! table (IUnknown, then the interface's methods in header order) whose methods not written yet are stubs
//! that name `Interface::Method` in larp.log once, with the call's arguments, and answer 0.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::guard::guard;
use crate::log;
use crate::sync::Lock;

pub struct Interface {
    pub name: &'static str,
    /// Methods after IUnknown's three, in the header's order (base interfaces first).
    pub methods: &'static [&'static str],
}

#[repr(C)]
pub struct Object<T> {
    table: *const usize,
    refs: AtomicU32,
    pub state: T,
}

static NAMES: Lock<Vec<String>> = Lock::new(Vec::new());
static TABLES: Lock<Option<HashMap<&'static str, usize>>> = Lock::new(None);

extern "C" fn missing(n: u32, args: *const [u64; 4], caller: u64) -> u64 {
    guard("missing", 0, || {
        let name = NAMES.lock().get(n as usize).cloned().unwrap_or_default();
        // SAFETY: the thunk passes its saved arguments.
        let args = if args.is_null() { [0; 4] } else { unsafe { *args } };
        log::missing_call(&name, args, caller)
    })
}

/// A function that logs `name` (and its first call's arguments) the first time it is called and answers 0.
pub fn stub(name: &str) -> usize {
    let mut names = NAMES.lock();
    names.push(name.to_string());
    let n = names.len() as u32 - 1;
    drop(names);
    match crate::thunk::thunk(n, missing) {
        0 => do_nothing as *const () as usize,
        t => t,
    }
}

extern "system" fn do_nothing() -> u64 {
    0
}

extern "system" fn query_interface<T>(this: *mut Object<T>, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: one of our objects and the caller's out pointer.
    unsafe {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        *out = this as *mut c_void;
    }
    0
}

extern "system" fn add_ref<T>(this: *mut Object<T>) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: one of our objects.
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

extern "system" fn release<T>(this: *mut Object<T>) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: one of our objects; the last reference frees it.
    unsafe {
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if left == 0 {
            drop(Box::from_raw(this));
        }
        left
    }
}

/// The function table of `interface` with `methods` filled in (by name), made once per interface.
fn table<T>(interface: &Interface, methods: &[(&str, usize)]) -> *const usize {
    let mut tables = TABLES.lock();
    let tables = tables.get_or_insert_with(HashMap::new);
    if let Some(&t) = tables.get(interface.name) {
        return t as *const usize;
    }
    let mut entries = vec![query_interface::<T> as *const () as usize, add_ref::<T> as *const () as usize, release::<T> as *const () as usize];
    for name in interface.methods {
        let entry = match methods.iter().find(|(n, _)| n == name) {
            Some(&(_, f)) => f,
            None => stub(&format!("{}::{name}", interface.name)),
        };
        entries.push(entry);
    }
    let t = Box::leak(entries.into_boxed_slice()).as_ptr();
    tables.insert(interface.name, t as usize);
    t
}

/// A new object of `interface` holding `state`, with one reference.
pub fn object<T>(interface: &Interface, methods: &[(&str, usize)], state: T) -> *mut Object<T> {
    Box::into_raw(Box::new(Object { table: table::<T>(interface, methods), refs: AtomicU32::new(1), state }))
}

/// Our state behind an object pointer, if there is one.
///
/// # Safety
/// `this` must be null or an `Object<T>` made by `object`, alive for `'a`.
pub unsafe fn state<'a, T>(this: *mut Object<T>) -> Option<&'a mut T> {
    // SAFETY: as the caller promises.
    unsafe { this.as_mut().map(|o| &mut o.state) }
}

/// Writes `object` to the caller's out pointer (dropping it when there is none).
///
/// # Safety
/// `out` must be null or writable.
pub unsafe fn give<T>(object: *mut Object<T>, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        release(object);
        return E_POINTER;
    }
    // SAFETY: as the caller promises.
    unsafe { *out = object as *mut c_void };
    0
}

pub const E_POINTER: i32 = 0x8000_4003u32 as i32;
