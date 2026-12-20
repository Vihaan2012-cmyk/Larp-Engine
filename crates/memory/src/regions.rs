//! Committed graphics memory: video memory the CPU writes through its mapping (a D3D12 `GPU_UPLOAD` heap, over
//! Resizable BAR) and the GPU reads at the same address through the memory windows. The address the game gets
//! is the heap's mapping, so the game's CPU pointer and its GPU address are one value, as on the console.
//!
//! When the card refuses (no room, no Resizable BAR), the region is system memory the GPU reads over PCIe
//! (slow, but the game runs); when that is refused too, the caller gets plain memory the GPU cannot see.

use std::collections::BTreeMap;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use base::sync::Lock;
use base::{gpu::gpu, log};

use crate::windows::{self as win, TILE};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Video memory the CPU writes over Resizable BAR.
    Video,
    /// System memory the GPU reads over PCIe.
    System,
    /// System memory the CPU caches (its reads are fast) and the GPU reads over PCIe: for bytes mostly the CPU
    /// reads, such as textures' console bytes the runtime makes PC textures from.
    Readable,
    /// Plain (CPU cached) memory at the start of a window of its own, opened as a heap the GPU reads coherently
    /// over PCIe: for memory the game asks to be CPU cached, which it reads and writes as ordinary memory
    /// (reads of the other kinds are uncached, hundreds of times slower).
    Cached,
}

pub struct Region {
    pub size: u64,
    pub kind: Kind,
    pub heap: ID3D12Heap,
    /// The buffer over the whole heap, mapped: its mapping is the region's address.
    buffer: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded; regions are behind a lock.
unsafe impl Send for Region {}

static REGIONS: Lock<BTreeMap<u64, Region>> = Lock::new(BTreeMap::new());

fn properties(kind: Kind) -> D3D12_HEAP_PROPERTIES {
    match kind {
        Kind::Video => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
        Kind::System => D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Kind::Readable => D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Kind::Cached => D3D12_HEAP_PROPERTIES::default(),
    }
}

pub fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

/// A mapped heap of `size` bytes (whole 64 KiB tiles) of `kind`: the heap, its buffer and its address.
pub fn heap(size: u64, kind: Kind) -> windows::core::Result<(ID3D12Heap, ID3D12Resource, u64)> {
    if kind == Kind::Cached {
        return cached(size);
    }
    let d = &gpu().ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?.device;
    let desc = D3D12_HEAP_DESC { SizeInBytes: size, Properties: properties(kind), Alignment: TILE, Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS };
    // SAFETY: plain D3D12 creation and a map of our own buffer.
    unsafe {
        let mut heap: Option<ID3D12Heap> = None;
        d.CreateHeap(&desc, &mut heap)?;
        let heap = heap.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        let mut buffer: Option<ID3D12Resource> = None;
        d.CreatePlacedResource(&heap, 0, &buffer_desc(size), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)?;
        let buffer = buffer.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        let mut p = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut p))?;
        if p.is_null() || p as u64 % TILE != 0 {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_UNEXPECTED));
        }
        Ok((heap, buffer, p as u64))
    }
}

/// First window tried for cached memory (2 TiB up), and how many.
const CACHED_WINDOWS: std::ops::Range<u32> = 0x200..0xF00;

/// Cached memory: committed at the first free window's start, opened as a heap, given that window.
fn cached(size: u64) -> windows::core::Result<(ID3D12Heap, ID3D12Resource, u64)> {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
    use windows::core::Interface;
    let fail = |code| windows::core::Error::from_hresult(code);
    let g = gpu().ok_or_else(|| fail(windows::Win32::Foundation::E_FAIL))?;
    if size > win::SIZE {
        return Err(fail(windows::Win32::Foundation::E_INVALIDARG));
    }
    let d13: ID3D12Device13 = g.device.cast()?;
    for k in CACHED_WINDOWS {
        if win::used(k) {
            continue;
        }
        let at = (k as u64) << win::SHIFT;
        // SAFETY: fresh committed memory at a free address, or null.
        let p = unsafe { VirtualAlloc(Some(at as *const _), size as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
        if p != at {
            continue;
        }
        // SAFETY: our committed block, opened as a heap; a buffer over all of it.
        let made = unsafe {
            d13.OpenExistingHeapFromAddress1::<ID3D12Heap>(p as *const _, size as usize).and_then(|heap| {
                let mut desc = buffer_desc(size);
                desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER;
                let mut buffer: Option<ID3D12Resource> = None;
                g.device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)?;
                Ok((heap, buffer.ok_or_else(|| fail(windows::Win32::Foundation::E_FAIL))?))
            })
        };
        match made {
            Ok((heap, buffer)) if win::own(k, &buffer, size) => return Ok((heap, buffer, p)),
            Ok(_) => {}
            Err(e) => {
                // SAFETY: our own block, not handed out.
                let _ = unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
                return Err(e);
            }
        }
        // SAFETY: as above.
        let _ = unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }
    Err(fail(windows::Win32::Foundation::E_OUTOFMEMORY))
}

/// New committed graphics memory of `size` bytes: its address (also its GPU address), or None when neither
/// video nor system memory could be had (the caller then gives plain memory).
pub fn commit(size: u64, why: &str) -> Option<u64> {
    commit_as(size, why, &[Kind::Video, Kind::System])
}

/// New committed graphics memory the CPU caches: CPU cached system memory, else as `commit`.
pub fn commit_cached(size: u64, why: &str) -> Option<u64> {
    commit_as(size, why, &[Kind::Cached, Kind::Video, Kind::System])
}

fn commit_as(size: u64, why: &str, kinds: &[Kind]) -> Option<u64> {
    let size = size.checked_next_multiple_of(TILE)?;
    for &kind in kinds {
        match heap(size, kind) {
            Ok((heap, buffer, address)) => {
                // SAFETY: a debug name for DRED reports.
                let _ = unsafe { buffer.SetName(&windows::core::HSTRING::from(format!("region {address:#x} ({why})"))) };
                let seen = kind == Kind::Cached || win::map(address, size, Some((&heap, 0)));
                log::line(&format!(
                    "memory: {size:#x} bytes of {} memory at {address:#x} ({why}){}",
                    match kind {
                        Kind::Video => "video",
                        Kind::System => "system",
                        Kind::Readable => "CPU cached system",
                        Kind::Cached => "cached system",
                    },
                    if seen { "" } else { ", NOT seen by the GPU (no window)" }
                ));
                REGIONS.lock().insert(address, Region { size, kind, heap, buffer });
                return Some(address);
            }
            Err(e) if base::gpu::removed() => {
                log::once("commit after removal", &format!("memory: graphics memory refused from here on (the device is gone): {e}"));
                return None;
            }
            Err(e) => log::line(&format!("memory: {size:#x} bytes of {kind:?} memory ({why}) refused: {e}")),
        }
    }
    None
}

/// The region holding `address`: its start and size.
pub fn find(address: u64) -> Option<(u64, u64)> {
    let r = REGIONS.lock();
    let (&start, region) = r.range(..=address).next_back()?;
    (address < start + region.size).then_some((start, region.size))
}

/// The kind of memory of the region holding `address`.
pub fn kind(address: u64) -> Option<Kind> {
    let r = REGIONS.lock();
    let (&start, region) = r.range(..=address).next_back()?;
    (address < start + region.size).then_some(region.kind)
}

/// Frees the region starting at `address`; false when there is none.
pub fn release(address: u64) -> bool {
    let Some(region) = REGIONS.lock().remove(&address) else { return false };
    log::line(&format!("memory: {:#x} bytes of graphics memory at {address:#x} freed", region.size));
    if region.kind == Kind::Cached {
        win::disown((address >> win::SHIFT) as u32);
        drop(region);
        // SAFETY: our own block, its heap and buffer gone.
        let _ = unsafe { windows::Win32::System::Memory::VirtualFree(address as *mut _, 0, windows::Win32::System::Memory::MEM_RELEASE) };
        return true;
    }
    win::map(address, region.size, None);
    // SAFETY: our own buffer, mapped in `heap`.
    unsafe { region.buffer.Unmap(0, None) };
    true
}
