//! `XboxBvhBuilder.dll`: the game's acceleration structures, for now empty ones. Each build writes the console's
//! structure header (XDXR, the format the game's own traversal shaders read) with no elements and no root, so
//! every ray misses at once and the game draws without ray-traced effects. Hardware structures (DXR) from the
//! same build inputs come later.
//!
//! The members are C++ methods (the object first); the constructor returns the object.

use std::ffi::c_void;

use base::{guard, log};

const HEADER_BYTES: usize = 64;
const BOTTOM_LEVEL: u32 = 0x8000_0000;
/// `XDXR_VERSION_2403`.
const VERSION: u32 = 6;
const NO_NODE: u32 = u32::MAX;
/// A build description in the batched builds: destination, inputs, source, scratch, then postbuild info.
const BATCHED_DESC: u64 = 0x50;
const REHYDRATE_DESC: u64 = 0x30;

/// An empty structure's header: no elements, an empty scene box, no root node.
pub fn empty(bottom_level: bool) -> [u8; HEADER_BYTES] {
    let mut h = [0u8; HEADER_BYTES];
    let mut put = |at: usize, v: u32| h[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, VERSION | if bottom_level { BOTTOM_LEVEL } else { 0 });
    for k in 0..3 {
        put(16 + 4 * k, f32::MAX.to_bits());
        put(28 + 4 * k, (-f32::MAX).to_bits());
    }
    put(40, HEADER_BYTES as u32);
    put(48, NO_NODE);
    put(52, HEADER_BYTES as u32);
    put(56, HEADER_BYTES as u32);
    h
}

fn write(address: u64, bytes: &[u8]) -> bool {
    if memory::pages::window(address).is_some() {
        return memory::pages::store_at(address, Some(bytes), 0, bytes.len());
    }
    let Some(p) = memory::resolve(address).filter(|_| memory::resolve(address + bytes.len() as u64 - 1).is_some()) else { return false };
    // SAFETY: CPU memory behind mapped console addresses, `bytes.len()` of them.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len()) };
    true
}

/// Writes an empty structure at `destination`; `inputs` is the game's build inputs (their type first: 0 top
/// level, 1 bottom level).
fn build(destination: u64, inputs: u64) {
    // SAFETY: the game's inputs in its own memory.
    let bottom = inputs != 0 && unsafe { (inputs as *const u32).read_unaligned() } == 1;
    if destination == 0 || !write(destination, &empty(bottom)) {
        log::once("bvh dest", &format!("raytracing: a structure at {destination:#x} has no CPU memory (left as it was)"));
    }
}

#[unsafe(export_name = "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z")]
extern "system" fn construct(this: *mut c_void, _device: *mut c_void, _wide: bool) -> *mut c_void {
    log::once("bvh", "raytracing: acceleration structures are empty (rays miss) until DXR structures are built");
    this
}

#[unsafe(export_name = "??1XboxBvhBuilder@@QEAA@XZ")]
extern "system" fn destruct(_this: *mut c_void) {}

#[unsafe(export_name = "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z")]
extern "system" fn set_64bit_morton(_this: *mut c_void, _on: bool) {}

/// Result, scratch and update scratch sizes: an empty structure's.
#[unsafe(export_name = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@QEAAXPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS@@PEBUD3D12XBOX_XDXR_STREAM_DESC@@PEAUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO@@@Z")]
extern "system" fn prebuild(_this: *mut c_void, _inputs: *const c_void, _stream: *const c_void, out: *mut [u64; 3]) {
    guard("XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo", (), || {
        // SAFETY: the caller's result.
        if let Some(o) = unsafe { out.as_mut() } {
            *o = [256, 256, 256];
        }
    })
}

#[unsafe(export_name = "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList6@@IPEBUD3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2@@@Z")]
extern "system" fn build_batched(_this: *mut c_void, _list: *mut c_void, count: u32, descs: *const u8) {
    guard("XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X", (), || {
        if descs.is_null() || count > 1 << 20 {
            return;
        }
        for k in 0..count as u64 {
            // SAFETY: the game's array of `count` descriptions.
            let d = unsafe { descs.add((k * BATCHED_DESC) as usize) };
            // SAFETY: as above: the destination at 0, the inputs at 8.
            let destination = unsafe { (d as *const u64).read_unaligned() };
            build(destination, d as u64 + 8);
        }
    })
}

#[unsafe(export_name = "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z")]
extern "system" fn copy(_this: *mut c_void, _list: *mut c_void, destination: u64, source: u64, _mode: u32) {
    guard("XboxBvhBuilder::CopyRaytracingAccelerationStructure", (), || {
        let Some(from) = memory::resolve(source) else { return };
        let mut header = [0u8; HEADER_BYTES];
        // SAFETY: CPU memory behind the source structure's address.
        unsafe { std::ptr::copy_nonoverlapping(from as *const u8, header.as_mut_ptr(), HEADER_BYTES) };
        if destination != 0 {
            write(destination, &header);
        }
    })
}

#[unsafe(export_name = "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@PEB_K@Z")]
extern "system" fn rehydrate(_this: *mut c_void, _list: *mut c_void, count: u32, descs: u64, _sources: *const u64) -> i32 {
    guard("XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatched2X", 0, || {
        for k in 0..count.min(1 << 20) as u64 {
            let d = descs + k * REHYDRATE_DESC;
            // SAFETY: the game's description in its own memory.
            let destination = unsafe { (d as *const u64).read_unaligned() };
            build(destination, d + 8);
        }
        0
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_structures_have_no_root() {
        let h = super::empty(true);
        assert_eq!(u32::from_le_bytes(h[0..4].try_into().unwrap()), 6 | 0x8000_0000);
        assert_eq!(u32::from_le_bytes(h[48..52].try_into().unwrap()), u32::MAX);
    }
}
