//! `D3D12SerializeVersionedRootSignature`: serialized by the PC (without the console's root-data-in-memory
//! flags, which the PC refuses), into a blob of the console's shape (the header's inline code reads the buffer
//! and size from the object).

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;

use base::{guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D10Blob", table: "D3D10Blob", slots: tables::D3D10_BLOB };

/// The console's blob fields (`m_pBuffer`, `m_SizeInBytes`), then the bytes.
#[repr(C)]
pub struct Blob {
    buffer: *const u8,
    size: usize,
    bytes: Vec<u8>,
}

extern "system" fn get_buffer_pointer(this: *mut Object<Blob>) -> *mut c_void {
    object::cast::<Blob>(this as *mut c_void, &KIND).map_or(std::ptr::null_mut(), |b| b.buffer as *mut c_void)
}

extern "system" fn get_buffer_size(this: *mut Object<Blob>) -> usize {
    object::cast::<Blob>(this as *mut c_void, &KIND).map_or(0, |b| b.size)
}

/// A console blob holding `bytes`.
pub fn blob(bytes: Vec<u8>) -> *mut Object<Blob> {
    let ours = methods!(D3D10Blob { GetBufferPointer => get_buffer_pointer, GetBufferSize => get_buffer_size });
    let o = object::new(&KIND, &ours, Blob { buffer: std::ptr::null(), size: bytes.len(), bytes });
    // SAFETY: our new blob: its buffer pointer is its own bytes' (they never move: the vector is not changed).
    unsafe { (*o).state.buffer = (*o).state.bytes.as_ptr() };
    o
}

/// Root signature flags only the console has (root data through memory).
const CONSOLE_FLAGS: i32 = 0x0300_0000;

fn serialize(desc: *const D3D12_VERSIONED_ROOT_SIGNATURE_DESC, out: *mut *mut c_void, errors: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description and out pointers.
    unsafe {
        if let Some(e) = errors.as_mut() {
            *e = std::ptr::null_mut();
        }
        let Some(d) = desc.as_ref() else { return E_INVALIDARG };
        let mut d = *d;
        let flags = match d.Version {
            D3D_ROOT_SIGNATURE_VERSION_1_0 => &mut d.Anonymous.Desc_1_0.Flags,
            D3D_ROOT_SIGNATURE_VERSION_1_1 => &mut d.Anonymous.Desc_1_1.Flags,
            _ => &mut d.Anonymous.Desc_1_2.Flags,
        };
        if flags.0 & CONSOLE_FLAGS != 0 {
            log::once("console root flags", &format!("graphics: a root signature with console flags {:#x} serialized without them", flags.0));
            flags.0 &= !CONSOLE_FLAGS;
        }
        let mut made: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        if let Err(e) = D3D12SerializeVersionedRootSignature(&d, &mut made, Some(&mut error)) {
            let text = error.map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned()).unwrap_or_default();
            log::line(&format!("graphics: root signature not serialized: {e} {text}"));
            return e.code().0;
        }
        let Some(made) = made else { return E_FAIL };
        let bytes = std::slice::from_raw_parts(made.GetBufferPointer() as *const u8, made.GetBufferSize()).to_vec();
        object::give(blob(bytes), out)
    }
}

/// Exported as `larp_D3D12SerializeVersionedRootSignature` (the forwarder maps the console name to it): under the
/// PC function's own name it would also take every call larp.dll makes to the PC's d3d12.dll.
#[unsafe(export_name = "larp_D3D12SerializeVersionedRootSignature")]
extern "system" fn serialize_versioned_root_signature(desc: *const D3D12_VERSIONED_ROOT_SIGNATURE_DESC, out: *mut *mut c_void, errors: *mut *mut c_void) -> i32 {
    guard("D3D12SerializeVersionedRootSignature", E_FAIL, || serialize(desc, out, errors))
}

#[cfg(test)]
mod tests {
    #[test]
    fn blob_fields_are_where_the_console_reads_them() {
        assert_eq!(16 + std::mem::offset_of!(super::Blob, buffer), 16, "m_pBuffer");
        assert_eq!(16 + std::mem::offset_of!(super::Blob, size), 24, "m_SizeInBytes");
    }
}
