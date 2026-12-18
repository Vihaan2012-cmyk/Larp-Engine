//! Graphics memory below 4 GiB (`XMEM_GRAPHICS_32BIT_ADDRESS`: tables the GPU reads through 32-bit pointers).
//! Only plain memory can be put at a chosen address, so the low region is one block of it, opened as a D3D12 heap
//! (system memory the GPU reads over PCIe) and seen through window 0, whose view starts at the block: compiled
//! programs take window-0 addresses relative to `base()` (`abi::LOW_BASE`).

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
use windows::core::Interface;

use base::sync::Lock;
use base::{gpu::gpu, log};

/// The block's size, all of it committed (a heap opened on memory needs it whole).
pub const SIZE: u64 = 512 << 20;
/// Addresses tried for the block, lowest first.
const CANDIDATES: [u64; 6] = [0x2000_0000, 0x3000_0000, 0x4000_0000, 0x6000_0000, 0x8000_0000, 0xA000_0000];

pub struct Low {
    pub base: u64,
    pub buffer: ID3D12Resource,
    _heap: ID3D12Heap,
    /// Free ranges: (start, size), in order.
    free: Lock<Vec<(u64, u64)>>,
}

// SAFETY: D3D12 objects are free-threaded; the free list is behind a lock.
unsafe impl Send for Low {}
// SAFETY: as above.
unsafe impl Sync for Low {}

fn make() -> Option<Low> {
    let g = gpu()?;
    if crate::windows::used(0) {
        log::line("memory: no low graphics memory: page windows already use window 0");
        return None;
    }
    let d13: ID3D12Device13 = g.device.cast().ok()?;
    for &at in &CANDIDATES {
        // SAFETY: fresh committed memory at a free address, or null.
        let p = unsafe { VirtualAlloc(Some(at as *const _), SIZE as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
        if p == 0 {
            continue;
        }
        // SAFETY: our committed block, opened as a heap; a buffer over all of it.
        let made = unsafe {
            d13.OpenExistingHeapFromAddress1::<ID3D12Heap>(p as *const _, SIZE as usize).and_then(|heap| {
                let mut desc = crate::regions::buffer_desc(SIZE);
                desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER;
                let mut buffer: Option<ID3D12Resource> = None;
                g.device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)?;
                Ok((heap, buffer.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?))
            })
        };
        match made {
            Ok((heap, buffer)) => {
                log::line(&format!("memory: low graphics memory {SIZE:#x} bytes at {p:#x}"));
                crate::windows::set_low(&buffer, SIZE);
                return Some(Low { base: p, buffer, _heap: heap, free: Lock::new(vec![(p, SIZE)]) });
            }
            Err(e) => {
                log::line(&format!("memory: low graphics memory at {p:#x} not seen by the GPU: {e}"));
                return None;
            }
        }
    }
    log::line("memory: no address below 4 GiB for low graphics memory");
    None
}

/// `size` bytes of address space below 4 GiB (no access), for page windows: seen by the GPU through window 0,
/// which is then a window like the others (the low block cannot be had beside it).
pub fn reserve(size: u64) -> Option<u64> {
    let size = size.checked_next_multiple_of(64 << 10)?;
    (0x1000_0000u64..0x1_0000_0000 - size).step_by(16 << 20).find_map(|at| {
        let p = crate::pages::reserve_container(at, size);
        (p == at).then_some(p)
    })
}

static L: OnceLock<Option<Low>> = OnceLock::new();

pub fn low() -> Option<&'static Low> {
    L.get_or_init(make).as_ref()
}

/// The low block if it was made (never makes it).
pub fn made() -> Option<&'static Low> {
    L.get().and_then(|l| l.as_ref())
}

/// The block's address (0 without one): `abi::LOW_BASE`.
pub fn base() -> u64 {
    made().map_or(0, |l| l.base)
}

/// `size` bytes of low graphics memory (64 KiB aligned), or None when the block is full.
pub fn take(size: u64) -> Option<u64> {
    let l = low()?;
    let size = size.checked_next_multiple_of(64 << 10)?;
    let mut free = l.free.lock();
    let k = free.iter().position(|&(_, n)| n >= size)?;
    let (at, n) = free[k];
    if n == size {
        free.remove(k);
    } else {
        free[k] = (at + size, n - size);
    }
    Some(at)
}

/// Gives back what `take` gave at `at`, `size` bytes.
pub fn give(at: u64, size: u64) {
    let Some(l) = low() else { return };
    let size = size.next_multiple_of(64 << 10);
    // SAFETY: the range is ours and committed: its old bytes are cleared for the next taker.
    unsafe { std::ptr::write_bytes(at as *mut u8, 0, size as usize) };
    let mut free = l.free.lock();
    let k = free.partition_point(|&(f, _)| f < at);
    free.insert(k, (at, size));
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(free.len());
    for &(f, n) in free.iter() {
        match merged.last_mut() {
            Some((lf, ln)) if *lf + *ln == f => *ln += n,
            _ => merged.push((f, n)),
        }
    }
    *free = merged;
}

/// Whether `address` is in the block.
pub fn contains(address: u64) -> bool {
    made().is_some_and(|l| (l.base..l.base + SIZE).contains(&address))
}
