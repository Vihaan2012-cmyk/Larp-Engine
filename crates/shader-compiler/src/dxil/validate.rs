use std::ffi::c_void;
use std::sync::OnceLock;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const CLSID_VALIDATOR: Guid = Guid(0x8CA3E215, 0xF728, 0x4CF3, [0x8C, 0xDD, 0x88, 0xAF, 0x91, 0x75, 0x87, 0xA1]);
const IID_VALIDATOR: Guid = Guid(0xA6E82BD2, 0x1FD7, 0x4826, [0x98, 0x11, 0x28, 0x57, 0xE7, 0x97, 0xF4, 0x9A]);
const IID_UNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_BLOB: Guid = Guid(0x8BA5FB08, 0x5195, 0x40E2, [0xAC, 0x58, 0x0D, 0x98, 0x9C, 0x3A, 0x01, 0x02]);
const IN_PLACE_EDIT: u32 = 1;
const E_NOINTERFACE: i32 = 0x80004002u32 as i32;

pub const DEFAULT_DLL: &str = r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxil.dll";

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

type CreateInstance = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32;

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ValidatorVtbl {
    base: Unknown,
    validate: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct ResultVtbl {
    base: Unknown,
    status: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
    result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    errors: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct BlobVtbl {
    base: Unknown,
    pointer: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    size: unsafe extern "system" fn(*mut c_void) -> usize,
}

#[repr(C)]
struct Blob {
    vtbl: *const BlobVtbl,
    data: *mut u8,
    len: usize,
}

fn same(a: &Guid, b: &Guid) -> bool {
    a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && a.3 == b.3
}

unsafe extern "system" fn blob_query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if same(&*iid, &IID_UNKNOWN) || same(&*iid, &IID_BLOB) {
            *out = this;
            0
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn blob_count(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn blob_pointer(this: *mut c_void) -> *mut c_void {
    unsafe { (*(this as *mut Blob)).data as *mut c_void }
}

unsafe extern "system" fn blob_size(this: *mut c_void) -> usize {
    unsafe { (*(this as *mut Blob)).len }
}

static BLOB_VTBL: BlobVtbl = BlobVtbl {
    base: Unknown { query: blob_query, add_ref: blob_count, release: blob_count },
    pointer: blob_pointer,
    size: blob_size,
};

struct Library(CreateInstance);

fn library() -> Result<&'static Library, String> {
    static LIB: OnceLock<Result<Library, String>> = OnceLock::new();
    LIB.get_or_init(|| {
        let path = std::env::var("DXIL_DLL").unwrap_or_else(|_| DEFAULT_DLL.to_string());
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                return Err(format!("cannot load {path}"));
            }
            let create = GetProcAddress(module, c"DxcCreateInstance".as_ptr() as *const u8);
            if create.is_null() {
                return Err(format!("{path} has no DxcCreateInstance"));
            }
            Ok(Library(std::mem::transmute::<*mut c_void, CreateInstance>(create)))
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
    unsafe { &**(object as *mut *const T) }
}

unsafe fn text(blob: *mut c_void) -> String {
    unsafe {
        let v = vtbl::<BlobVtbl>(blob);
        let p = (v.pointer)(blob) as *const u8;
        let n = (v.size)(blob);
        let s = String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).trim_end_matches('\0').trim().to_string();
        (v.base.release)(blob);
        s
    }
}

/// Validates a container and, when it passes, signs it in place.
pub fn sign(container: &mut [u8]) -> Result<(), String> {
    let lib = library()?;
    unsafe {
        let mut validator = std::ptr::null_mut();
        let hr = (lib.0)(&CLSID_VALIDATOR, &IID_VALIDATOR, &mut validator);
        if hr < 0 {
            return Err(format!("DxcCreateInstance failed: {hr:#x}"));
        }
        let mut blob = Blob { vtbl: &BLOB_VTBL, data: container.as_mut_ptr(), len: container.len() };
        let mut result = std::ptr::null_mut();
        let v = vtbl::<ValidatorVtbl>(validator);
        let hr = (v.validate)(validator, &mut blob as *mut Blob as *mut c_void, IN_PLACE_EDIT, &mut result);
        (v.base.release)(validator);
        if hr < 0 {
            return Err(format!("Validate failed: {hr:#x}"));
        }
        let r = vtbl::<ResultVtbl>(result);
        let mut status = 0;
        (r.status)(result, &mut status);
        let outcome = if status >= 0 {
            Ok(())
        } else {
            let mut errors = std::ptr::null_mut();
            (r.errors)(result, &mut errors);
            Err(if errors.is_null() { format!("validation failed: {status:#x}") } else { text(errors) })
        };
        (r.base.release)(result);
        outcome
    }
}
