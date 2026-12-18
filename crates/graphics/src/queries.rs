//! Query heaps: PC query heaps; results resolve into console memory.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, log};

use crate::object::{self, Kind, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D12QueryHeap", table: "D3D12QueryHeap", slots: tables::D3D12_QUERY_HEAP };

pub struct QueryHeap {
    pub pc: ID3D12QueryHeap,
}

/// `CreateQueryHeap`.
pub fn create(desc: *const D3D12_QUERY_HEAP_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    let (Some(d), Some(g)) = (unsafe { desc.as_ref() }, gpu()) else { return E_INVALIDARG };
    let mut h: Option<ID3D12QueryHeap> = None;
    // SAFETY: a plain creation.
    if let Err(e) = unsafe { g.device.CreateQueryHeap(d, &mut h) } {
        log::line(&format!("graphics: query heap of type {} ({}) refused: {e}", d.Type.0, d.Count));
        return e.code().0;
    }
    let Some(pc) = h else { return E_FAIL };
    let o = object::new(&KIND, &[], QueryHeap { pc });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

pub fn of<'a>(p: *mut c_void) -> Option<&'a QueryHeap> {
    object::cast::<QueryHeap>(p, &KIND).map(|q| &*q)
}
