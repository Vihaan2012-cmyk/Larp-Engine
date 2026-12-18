//! Fences: a PC fence, and 8 bytes of graphics memory holding the value for the game's GPU-side reads and
//! writes (`GetGpuAddressX`, the list's `Write64BitValue*X` and `Wait64BitValueX` on that address). The
//! completed value is the larger of the two.

use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;

use base::sync::Lock;
use base::{gpu::gpu, guard};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D12Fence1", table: "D3D12Fence1", slots: tables::D3D12_FENCE1 };

pub struct Fence {
    pub pc: ID3D12Fence,
    /// Where the value lives in graphics memory (0: nowhere, memory ran out).
    pub address: u64,
    flags: D3D12_FENCE_FLAGS,
}

impl Drop for Fence {
    fn drop(&mut self) {
        if self.address != 0 {
            SLOTS.lock().free.push(self.address);
        }
    }
}

#[derive(Default)]
struct Slots {
    free: Vec<u64>,
}

static SLOTS: Lock<Slots> = Lock::new(Slots { free: Vec::new() });
/// Graphics memory taken at a time for fence values.
const BLOCK: u64 = 64 << 10;

fn slot() -> u64 {
    let mut s = SLOTS.lock();
    if s.free.is_empty()
        && let Some(block) = memory::regions::commit(BLOCK, "fence values")
    {
        s.free.extend((0..BLOCK / 8).rev().map(|k| block + 8 * k));
    }
    s.free.pop().unwrap_or(0)
}

/// The value in graphics memory.
fn stored(f: &Fence) -> u64 {
    if f.address == 0 {
        return 0;
    }
    // SAFETY: our fence slot in a mapped region.
    unsafe { (f.address as *const u64).read_volatile() }
}

/// Writes a reached value into a fence's memory (never lowering it).
pub fn store(slot: u64, value: u64) {
    // SAFETY: a fence slot of ours in a mapped region.
    unsafe {
        let p = slot as *mut u64;
        if p.read_volatile() < value {
            p.write_volatile(value);
        }
    }
}

pub fn completed(f: &Fence) -> u64 {
    // SAFETY: a plain query.
    let pc = unsafe { f.pc.GetCompletedValue() };
    if pc == u64::MAX {
        base::gpu::removed();
    }
    pc.max(stored(f))
}

fn fence<'a>(this: *mut Object<Fence>) -> Option<&'a mut Fence> {
    object::cast(this as *mut c_void, &KIND)
}

extern "system" fn get_completed_value(this: *mut Object<Fence>) -> u64 {
    guard("ID3D12Fence::GetCompletedValue", 0, || fence(this).map_or(0, |f| completed(f)))
}

extern "system" fn set_event_on_completion(this: *mut Object<Fence>, value: u64, event: HANDLE) -> i32 {
    guard("ID3D12Fence::SetEventOnCompletion", E_FAIL, || {
        let Some(f) = fence(this) else { return E_INVALIDARG };
        if completed(f) >= value {
            if !event.is_invalid() && !event.0.is_null() {
                // SAFETY: the game's event.
                let _ = unsafe { windows::Win32::System::Threading::SetEvent(event) };
            }
            return 0;
        }
        // SAFETY: the PC fence sets the game's event (none: waits here, as D3D12 does).
        match unsafe { f.pc.SetEventOnCompletion(value, event) } {
            Ok(()) => 0,
            Err(e) => e.code().0,
        }
    })
}

extern "system" fn signal(this: *mut Object<Fence>, value: u64) -> i32 {
    guard("ID3D12Fence::Signal", E_FAIL, || {
        let Some(f) = fence(this) else { return E_INVALIDARG };
        if f.address != 0 {
            // SAFETY: our fence slot.
            unsafe { (f.address as *mut u64).write_volatile(value) };
        }
        // SAFETY: a plain CPU signal.
        unsafe { f.pc.Signal(value) }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn get_creation_flags(this: *mut Object<Fence>) -> D3D12_FENCE_FLAGS {
    guard("ID3D12Fence::GetCreationFlags", D3D12_FENCE_FLAG_NONE, || fence(this).map_or(D3D12_FENCE_FLAG_NONE, |f| f.flags))
}

extern "system" fn get_gpu_address(this: *mut Object<Fence>) -> u64 {
    guard("ID3D12Fence::GetGpuAddressX", 0, || fence(this).map_or(0, |f| f.address))
}

/// `ID3D12Device::CreateFence`.
pub fn create(initial: u64, flags: D3D12_FENCE_FLAGS, out: *mut *mut c_void) -> i32 {
    let Some(g) = gpu() else { return E_FAIL };
    // SAFETY: plain D3D12 creation.
    let pc: ID3D12Fence = match unsafe { g.device.CreateFence(initial, D3D12_FENCE_FLAG_NONE) } {
        Ok(f) => f,
        Err(e) => return e.code().0,
    };
    let address = slot();
    if address != 0 {
        // SAFETY: our fence slot.
        unsafe { (address as *mut u64).write_volatile(initial) };
    }
    let ours = methods!(D3D12Fence1 {
        GetCompletedValue => get_completed_value,
        SetEventOnCompletion => set_event_on_completion,
        Signal => signal,
        GetCreationFlags => get_creation_flags,
        GetGpuAddressX => get_gpu_address,
    });
    let f = object::new(&KIND, &ours, Fence { pc, address, flags });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(f, out) }
}

/// Our fence behind a console fence pointer the game passed (to a queue or list).
pub fn of<'a>(p: *mut c_void) -> Option<&'a mut Fence> {
    object::cast(p, &KIND)
}
