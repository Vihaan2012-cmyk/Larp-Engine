//! Command allocators. The game keeps them for good and never resets them (it gives them memory through a
//! callback instead), so lists do not record into them: each list has a PC allocator and memory of its own from
//! a pool (`arena`). These objects answer the game's calls.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D12CommandAllocator", table: "D3D12CommandAllocator", slots: tables::D3D12_COMMAND_ALLOCATOR };

/// Allocator resets so far (all allocators), for the log.
static RESETS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The game's allocator: lists record into memory of their own (`arena`), so it holds only a PC allocator.
pub struct Allocator {
    pub pc: ID3D12CommandAllocator,
}

fn allocator<'a>(this: *mut Object<Allocator>) -> Option<&'a mut Allocator> {
    object::cast(this as *mut c_void, &KIND)
}

extern "system" fn reset(this: *mut Object<Allocator>) -> i32 {
    guard("ID3D12CommandAllocator::Reset", E_FAIL, || {
        let Some(a) = allocator(this) else { return E_INVALIDARG };
        let n = RESETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n == 1 || n % 500 == 0 {
            log::line(&format!("graphics: command allocator reset {n}"));
        }
        // SAFETY: the game resets only allocators whose lists the GPU has finished.
        unsafe { a.pc.Reset() }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn set_allocator_callback(_this: *mut Object<Allocator>, callback: *const c_void, context: u64) {
    log::once("allocator callback", &format!("graphics: the game gives command allocators its own memory callback ({}, context {context:#x}): not used yet, ours hand out memory", base::place::name(callback as usize)));
}

/// `ID3D12Device::CreateCommandAllocator`.
pub fn create(kind: D3D12_COMMAND_LIST_TYPE, out: *mut *mut c_void) -> i32 {
    let Some(g) = gpu() else { return E_FAIL };
    // SAFETY: plain D3D12 creation.
    let pc: ID3D12CommandAllocator = match unsafe { g.device.CreateCommandAllocator(kind) } {
        Ok(a) => a,
        Err(e) => {
            log::line(&format!("graphics: command allocator of type {} refused: {e}", kind.0));
            return e.code().0;
        }
    };
    let ours = methods!(D3D12CommandAllocator {
        Reset => reset,
        SetAllocatorCallbackX => set_allocator_callback,
    });
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if made.is_power_of_two() {
        log::line(&format!("graphics: {made} command allocators made so far"));
    }
    let a = object::new(&KIND, &ours, Allocator { pc });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(a, out) }
}

/// Our allocator behind a console allocator pointer the game passed.
pub fn of<'a>(p: *mut c_void) -> Option<&'a mut Allocator> {
    object::cast(p, &KIND)
}
