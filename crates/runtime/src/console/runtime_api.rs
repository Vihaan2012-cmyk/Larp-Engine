//! The game runtime's interfaces, as `QueryApiImpl` hands them out.
//!
//! The game's static runtime library reaches every runtime function
//! (`XTaskQueue*`, `XUser*`, `XGameSave*`, …) through an interface looked up
//! by provider and API GUID: slots 0..2 are `IUnknown`, then one slot per
//! function. Which slot is which function is not documented; every
//! interface here is a recorder: each call is logged (interface, slot,
//! arguments) and answered `S_OK`, so the game's start-up can be followed
//! call by call, and the slots it needs are implemented as they are
//! identified ([`implement`]).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

/// Slots per interface (more than any runtime interface has).
const SLOTS: usize = 256;

/// A call's arguments after `this`: the first three arrive in registers,
/// the rest on the caller's stack (above the return address and the four
/// home slots).
#[derive(Clone, Copy)]
pub struct Args {
    regs: [usize; 3],
    stack: *const usize,
}

impl Args {
    /// Argument `k` (0: the first after `this`).
    pub fn get(&self, k: usize) -> usize {
        if k < 3 {
            self.regs[k]
        } else {
            // SAFETY: the caller's stack arguments; reading past the ones
            // passed only reads its frame.
            unsafe { *self.stack.add(k + 2) }
        }
    }
}

/// A slot's implementation: (this, its arguments) -> result.
pub type Method = fn(usize, Args) -> i64;

struct Api {
    name: String,
    object: usize,
}

/// Interfaces made, by "provider api" GUID text; implemented slots.
static APIS: Mutex<Vec<Api>> = Mutex::new(Vec::new());
static METHODS: OnceLock<Mutex<HashMap<(String, usize), Method>>> = OnceLock::new();
static SEEN: Mutex<Option<HashMap<(usize, usize), u32>>> = Mutex::new(None);

/// Implements slot `slot` of every interface of runtime class `class` (its
/// GUID: an interface's slots extend those of the one it inherits, so a
/// slot means the same function in all of a class's interfaces).
pub fn implement(class: &str, slot: usize, m: Method) {
    METHODS.get_or_init(Default::default).lock().unwrap().insert((class.to_string(), slot), m);
}

/// Every call lands here: `id` is the interface's index << 16 | slot.
extern "system" fn dispatch(this: usize, a: usize, b: usize, c: usize, id: u64, stack: *const usize) -> i64 {
    let (api, slot) = ((id >> 16) as usize, (id & 0xFFFF) as usize);
    let name = APIS.lock().unwrap().get(api).map(|x| x.name.clone()).unwrap_or_default();
    // IUnknown: the interface itself, counted forever.
    match slot {
        0 => {
            if c != 0 {
                // SAFETY: QueryInterface's out pointer (riid in a, out in b).
                unsafe { (b as *mut usize).write(this) };
            }
            return 0;
        }
        1 | 2 => return 1,
        _ => {}
    }
    let args = Args { regs: [a, b, c], stack };
    let d = args.get(3);
    let class = name.split(' ').next().unwrap_or_default().to_string();
    // A side interface of a class (not in its inheritance chain) is
    // registered by its full "class interface" key; the chain by class.
    let method = METHODS.get().and_then(|m| {
        let m = m.lock().unwrap();
        m.get(&(name.clone(), slot)).or_else(|| m.get(&(class.clone(), slot))).copied()
    });
    let fname = super::services::method_name(&name, slot);
    let mut seen = SEEN.lock().unwrap();
    let n = seen.get_or_insert_with(HashMap::new).entry((api, slot)).or_insert(0);
    *n += 1;
    if *n <= 3 {
        base::log::line(&format!("runtime {fname} ({a:#x}, {b:#x}, {c:#x}, {d:#x}){}", if method.is_some() { "" } else { " [not implemented: S_OK]" }));
    }
    drop(seen);
    match method {
        Some(m) => m(this, args),
        None => 0,
    }
}

// The common entry: a slot's stub puts its id in r10 and jumps here; this
// passes it (and the caller's stack) to `dispatch` as arguments 5 and 6.
std::arch::global_asm!(
    ".globl larp_runtime_entry",
    "larp_runtime_entry:",
    "sub rsp, 0x38",
    "mov [rsp + 0x20], r10",
    "lea rax, [rsp + 0x38]",
    "mov [rsp + 0x28], rax",
    "call {dispatch}",
    "add rsp, 0x38",
    "ret",
    dispatch = sym dispatch,
);

unsafe extern "C" {
    fn larp_runtime_entry();
}

/// The interface for `key` ("provider api"), made on first use.
pub fn object(key: &str) -> usize {
    let mut apis = APIS.lock().unwrap();
    if let Some(a) = apis.iter().find(|a| a.name == key) {
        return a.object;
    }
    let index = apis.len() as u64;
    // One stub per slot: mov r10, id; mov rax, entry; jmp rax.
    let mut code = Vec::with_capacity(SLOTS * 24);
    for slot in 0..SLOTS as u64 {
        code.extend_from_slice(&[0x49, 0xBA]);
        code.extend_from_slice(&(index << 16 | slot).to_le_bytes());
        code.extend_from_slice(&[0x48, 0xB8]);
        code.extend_from_slice(&(larp_runtime_entry as *const () as usize as u64).to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xE0, 0xCC, 0xCC]);
    }
    let at = executable(&code);
    let table: Vec<usize> = (0..SLOTS).map(|k| at + k * 24).collect();
    let table = Box::leak(table.into_boxed_slice());
    let object = Box::leak(Box::new([table.as_ptr() as usize, 0usize])) as *mut [usize; 2] as usize;
    apis.push(Api { name: key.to_string(), object });
    object
}

#[allow(dead_code)]
fn unused(_: *mut c_void) {}

/// Writes `v` through an out pointer argument (if not null).
pub fn out<T>(p: usize, v: T) {
    if p != 0 {
        // SAFETY: the game's out pointer for this call.
        unsafe { (p as *mut T).write_unaligned(v) };
    }
}

/// The slots implemented.
pub fn register_known() {
    super::services::register();
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
}

/// `code` copied into fresh executable memory (never freed).
fn executable(code: &[u8]) -> usize {
    // SAFETY: fresh executable memory, filled with our stubs.
    unsafe {
        let p = VirtualAlloc(std::ptr::null_mut(), code.len(), 0x3000, 0x40) as *mut u8;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(code.as_ptr(), p, code.len());
        }
        p as usize
    }
}
