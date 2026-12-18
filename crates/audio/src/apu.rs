//! APU memory and the audio core interface (`AcpHal.dll`).

use std::collections::BTreeMap;
use std::ffi::c_void;

use base::sync::Lock;
use base::{guard, log};

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
}

/// APU allocations: APU address → (CPU address, size). APU addresses count up from 0x1000 in 4 KiB steps.
struct Heap {
    by_apu: BTreeMap<u32, (usize, u32)>,
    next: u32,
}

static HEAP: Lock<Heap> = Lock::new(Heap { by_apu: BTreeMap::new(), next: 0x1000 });

/// New APU memory: its CPU address and APU address.
pub fn alloc(size: u32) -> Option<(usize, u32)> {
    if size == 0 {
        return None;
    }
    // SAFETY: plain allocation, page aligned (any alignment up to 4 KiB).
    let p = unsafe { VirtualAlloc(std::ptr::null_mut(), size as usize, MEM_COMMIT_RESERVE, PAGE_READWRITE) } as usize;
    if p == 0 {
        return None;
    }
    let mut h = HEAP.lock();
    let apu = h.next;
    h.next = h.next.wrapping_add(size.div_ceil(0x1000) * 0x1000 + 0x1000);
    h.by_apu.insert(apu, (p, size));
    Some((p, apu))
}

pub fn free(p: usize) -> bool {
    let mut h = HEAP.lock();
    let Some(k) = h.by_apu.iter().find(|(_, (q, _))| *q == p).map(|(k, _)| *k) else { return false };
    h.by_apu.remove(&k);
    // SAFETY: memory from our own VirtualAlloc.
    unsafe { VirtualFree(p as *mut c_void, 0, MEM_RELEASE) };
    true
}

pub fn apu_of(p: usize) -> u32 {
    let h = HEAP.lock();
    h.by_apu.iter().find_map(|(apu, (q, size))| (p.wrapping_sub(*q) < *size as usize).then(|| apu + (p - q) as u32)).unwrap_or(0)
}

pub fn cpu_of(apu: u32) -> usize {
    let h = HEAP.lock();
    h.by_apu.range(..=apu).next_back().and_then(|(base, (p, size))| (apu - base < *size).then(|| p + (apu - base) as usize)).unwrap_or(0)
}

#[unsafe(export_name = "ApuAlloc")]
extern "system" fn apu_alloc(va: *mut *mut c_void, apu: *mut u32, size: u32, _alignment: u32, _flags: u32) -> i32 {
    guard("ApuAlloc", E_OUTOFMEMORY, || {
        if va.is_null() {
            return E_INVALIDARG;
        }
        let Some((p, a)) = alloc(size) else { return E_OUTOFMEMORY };
        // SAFETY: the caller's out pointers.
        unsafe {
            *va = p as *mut c_void;
            if let Some(o) = apu.as_mut() {
                *o = a;
            }
        }
        0
    })
}

#[unsafe(export_name = "ApuFree")]
extern "system" fn apu_free(va: *mut c_void) -> i32 {
    guard("ApuFree", 0, || {
        free(va as usize);
        0
    })
}

#[unsafe(export_name = "ApuCreateHeap")]
extern "system" fn apu_create_heap(cached: u32, uncached: u32) -> i32 {
    log::line(&format!("audio: APU heap of {cached:#x} cached and {uncached:#x} uncached bytes (plain memory)"));
    0
}

#[unsafe(export_name = "ApuMapVirtualAddress")]
extern "system" fn apu_map_virtual(va: *const c_void) -> u32 {
    guard("ApuMapVirtualAddress", 0, || apu_of(va as usize))
}

#[unsafe(export_name = "ApuMapApuAddress")]
extern "system" fn apu_map_apu(apu: u32) -> *mut c_void {
    guard("ApuMapApuAddress", std::ptr::null_mut(), || cpu_of(apu) as *mut c_void)
}

#[unsafe(export_name = "ApuIsVirtualAddressValid")]
extern "system" fn apu_is_valid(va: *const c_void, _length: u32) -> i32 {
    guard("ApuIsVirtualAddressValid", 0, || (apu_of(va as usize) != 0) as i32)
}

/// `SHAPE_CONTEXTS`: six counts (SRC, EQ/compressor, filter/volume, DMA, XMA, PCM), then the six arrays and
/// their six APU addresses, filled here with zeroed APU memory (256 bytes a context, more than any needs).
#[unsafe(export_name = "AcpHalAllocateShapeContexts")]
extern "system" fn allocate_shape_contexts(request: *mut u8) -> i32 {
    guard("AcpHalAllocateShapeContexts", E_INVALIDARG, || {
        if request.is_null() {
            return E_INVALIDARG;
        }
        for k in 0..6 {
            // SAFETY: the caller's SHAPE_CONTEXTS: counts at 0, arrays at 24, APU addresses at 72.
            unsafe {
                let n = (request.add(4 * k) as *const u32).read_unaligned().min(1 << 16);
                let (p, a) = if n == 0 { (0, 0) } else { alloc(n * 256).unwrap_or((0, 0)) };
                (request.add(24 + 8 * k) as *mut usize).write_unaligned(p);
                (request.add(72 + 4 * k) as *mut u32).write_unaligned(a);
            }
        }
        0
    })
}

#[unsafe(export_name = "AcpHalReleaseShapeContexts")]
extern "system" fn release_shape_contexts(_request: *mut u8) -> i32 {
    0
}

/// `IAcpHal`: a plain C++ interface. Its slots, from the game's calls: `Connect(commands, messages)`,
/// `Disconnect()`, `SubmitCommand(type, id, audio frame, data, notification)`, `GetNumMessages()`,
/// `PopMessage(ACP_MESSAGE*)`, the destructor. Commands are taken; no message ever comes back.
#[repr(C)]
struct AcpHal {
    table: *const usize,
}

extern "system" fn connect(_this: *mut AcpHal, commands: u32, messages: u32) -> i32 {
    log::line(&format!("audio: IAcpHal connected ({commands} commands, {messages} messages)"));
    0
}

extern "system" fn ok(_this: *mut AcpHal) -> i32 {
    0
}

extern "system" fn submit(_this: *mut AcpHal, kind: u32, _id: u64, _frame: u32, _data: usize, _notify: u32) -> i32 {
    log::once(&format!("acp {kind}"), &format!("audio: IAcpHal command type {kind} taken (not run)"));
    0
}

extern "system" fn none(_this: *mut AcpHal, _a: usize) -> usize {
    0
}

#[unsafe(export_name = "AcpHalCreate")]
extern "system" fn create(out: *mut *mut c_void) -> i32 {
    guard("AcpHalCreate", E_INVALIDARG, || {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let f = |p: *const ()| p as usize;
        let table: &'static [usize; 8] = Box::leak(Box::new([f(connect as *const ()), f(ok as *const ()), f(submit as *const ()), f(none as *const ()), f(none as *const ()), f(none as *const ()), f(none as *const ()), f(none as *const ())]));
        // SAFETY: the caller's out pointer.
        unsafe { *out = Box::into_raw(Box::new(AcpHal { table: table.as_ptr() })) as *mut c_void };
        0
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn apu_memory_maps_both_ways() {
        let (p, a) = super::alloc(0x3000).unwrap();
        assert_eq!(super::apu_of(p + 0x1234), a + 0x1234);
        assert_eq!(super::cpu_of(a + 0x1234), p + 0x1234);
        assert!(super::free(p));
        assert_eq!(super::cpu_of(a), 0);
    }
}
