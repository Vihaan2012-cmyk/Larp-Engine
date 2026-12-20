//! Command queues: a PC queue of the same type. Lists run on it as PC lists; fences are PC fences; the
//! console's queue-side page mappings map memory windows (`memory::pages`).

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG};
use crate::{fence, list, tables};

pub const KIND: Kind = Kind { interface: "ID3D12CommandQueue", table: "D3D12CommandQueue", slots: tables::D3D12_COMMAND_QUEUE };

/// The console's queue fields (`m_Type`), then ours.
#[repr(C)]
pub struct Queue {
    kind: D3D12_COMMAND_LIST_TYPE,
    pub pc: ID3D12CommandQueue,
    desc: D3D12_COMMAND_QUEUE_DESC,
    /// Our own fence on this queue, for work done after its submissions (`completion`).
    track: Option<ID3D12Fence>,
    next: std::sync::atomic::AtomicU64,
}

impl Queue {
    /// Signals our fence after what was submitted so far: its value (None without a fence).
    fn mark(&self) -> Option<(ID3D12Fence, u64)> {
        let f = self.track.as_ref()?;
        let v = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        // SAFETY: a signal of our fence on our queue.
        unsafe { self.pc.Signal(f, v) }.ok()?;
        Some((f.clone(), v))
    }
}

fn queue<'a>(this: *mut Object<Queue>) -> Option<&'a mut Queue> {
    object::cast(this as *mut c_void, &KIND)
}

fn execute(q: &Queue, count: u32, lists: *const *mut c_void) {
    if lists.is_null() || count == 0 || count > 4096 {
        return;
    }
    recent::note(format!("queue type {} runs {count} lists", q.desc.Type.0));
    // SAFETY: the game's array of `count` lists.
    let given = unsafe { std::slice::from_raw_parts(lists, count as usize) };
    let mut pc: Vec<Option<ID3D12CommandList>> = given.iter().filter_map(|&l| list::closed(l)).map(Some).collect();
    let writes: Vec<(u64, u64)> = given.iter().flat_map(|&l| list::writes(l)).collect();
    let (signals, waits): (Vec<(u64, u64)>, Vec<_>) = given.iter().map(|&l| list::sync(l)).fold((Vec::new(), Vec::new()), |(mut s, mut w), (a, b)| {
        s.extend(a);
        w.extend(b);
        (s, w)
    });
    for (address, func, reference) in waits {
        sync::wait(q, address, func, reference);
    }
    for &l in given {
        list::finish_previous(l);
    }
    let given_ours = pc.len();
    memory::views::flush();
    if let Some(uploads) = crate::uploads::flush(q.desc.Type) {
        pc.insert(0, Some(uploads));
    }
    if given_ours != given.len() {
        log::once("execute unknown", &format!("graphics: ExecuteCommandLists given {} lists that are not ours or not closed (left out)", given.len() - given_ours));
    }
    if !pc.is_empty() {
        // SAFETY: closed PC lists recorded for this queue's type.
        unsafe { q.pc.ExecuteCommandLists(&pc) };
        crate::uploads::ran(&q.pc, q.desc.Type);
    }
    if let Some((f, v)) = q.mark() {
        for &l in given {
            list::submitted(l, &f, v);
        }
        if !signals.is_empty() {
            sync::wrote(&signals, &f, v);
        }
    }
    // SAFETY: a plain query.
    let frequency = unsafe { q.pc.GetTimestampFrequency() }.unwrap_or(0);
    let timed: Vec<_> = given.iter().filter_map(|&l| list::timings(l, frequency)).collect();
    if !timed.is_empty()
        && let Some((f, v)) = q.mark()
    {
        crate::completion::after(&f, v, move || timed.into_iter().for_each(|t| t()));
    }
    if !writes.is_empty() {
        match q.mark() {
            Some((f, v)) => crate::completion::after(&f, v, move || {
                for (a, n) in writes {
                    memory::pages::wrote(a, n);
                }
            }),
            None => writes.into_iter().for_each(|(a, n)| memory::pages::wrote(a, n)),
        }
    }
}

extern "system" fn execute_command_lists(this: *mut Object<Queue>, count: u32, lists: *const *mut c_void) {
    guard("ID3D12CommandQueue::ExecuteCommandLists", (), || {
        if let Some(q) = queue(this) {
            let started = std::time::Instant::now();
            execute(q, count, lists);
            let ns = started.elapsed().as_nanos() as u64;
            EXECUTE_NS.fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
            EXECUTE_LONGEST.fetch_max(ns, std::sync::atomic::Ordering::Relaxed);
        }
    })
}

static EXECUTE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EXECUTE_LONGEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Time spent in our submissions since the last call, for the frame rate line.
pub fn summary() -> String {
    let all = EXECUTE_NS.swap(0, std::sync::atomic::Ordering::Relaxed) / 1_000_000;
    let longest = EXECUTE_LONGEST.swap(0, std::sync::atomic::Ordering::Relaxed) / 1_000_000;
    format!("submissions {all} ms (longest {longest} ms)")
}

extern "system" fn execute_command_lists_2x(this: *mut Object<Queue>, count: u32, lists: *const *mut c_void, _token: u64, _flags: u32) {
    execute_command_lists(this, count, lists)
}

fn signal_fence(this: *mut Object<Queue>, f: *mut c_void, value: u64) -> i32 {
    let (Some(q), Some(f)) = (queue(this), fence::of(f)) else { return E_INVALIDARG };
    // SAFETY: a PC fence signal on our queue.
    if let Err(e) = unsafe { q.pc.Signal(&f.pc, value) } {
        return e.code().0;
    }
    // The console reads a fence's value in memory: it is written there once the GPU gets to the signal.
    let slot = f.address;
    if slot != 0 {
        crate::completion::after(&f.pc, value, move || fence::store(slot, value));
    }
    0
}

fn wait_fence(this: *mut Object<Queue>, f: *mut c_void, value: u64) -> i32 {
    recent::note(format!("a queue waits for fence {f:?} to reach {value}"));
    let (Some(q), Some(f)) = (queue(this), fence::of(f)) else { return E_INVALIDARG };
    // SAFETY: a PC fence wait on our queue.
    unsafe { q.pc.Wait(&f.pc, value) }.map_or_else(|e| e.code().0, |_| 0)
}

extern "system" fn signal(this: *mut Object<Queue>, f: *mut c_void, value: u64) -> i32 {
    guard("ID3D12CommandQueue::Signal", E_FAIL, || signal_fence(this, f, value))
}

extern "system" fn signal_x(this: *mut Object<Queue>, f: *mut c_void, value: u64, _flush: u32) -> i32 {
    guard("ID3D12CommandQueue::SignalX", E_FAIL, || signal_fence(this, f, value))
}

extern "system" fn signal_2x(this: *mut Object<Queue>, f: *mut c_void, value: u64, _a: *const c_void, _b: *const c_void) -> i32 {
    guard("ID3D12CommandQueue::Signal2X", E_FAIL, || signal_fence(this, f, value))
}

extern "system" fn wait(this: *mut Object<Queue>, f: *mut c_void, value: u64) -> i32 {
    guard("ID3D12CommandQueue::Wait", E_FAIL, || wait_fence(this, f, value))
}

extern "system" fn wait_x(this: *mut Object<Queue>, f: *mut c_void, value: u64, _sync: *const c_void) -> i32 {
    guard("ID3D12CommandQueue::WaitX", E_FAIL, || wait_fence(this, f, value))
}

extern "system" fn get_timestamp_frequency(this: *mut Object<Queue>, out: *mut u64) -> i32 {
    guard("ID3D12CommandQueue::GetTimestampFrequency", E_FAIL, || {
        let Some(q) = queue(this) else { return E_INVALIDARG };
        // SAFETY: a plain query and the caller's out pointer.
        match unsafe { (q.pc.GetTimestampFrequency(), out.as_mut()) } {
            (Ok(f), Some(o)) => {
                *o = f;
                0
            }
            (Err(e), _) => e.code().0,
            _ => E_INVALIDARG,
        }
    })
}

extern "system" fn get_clock_calibration(this: *mut Object<Queue>, gpu_time: *mut u64, cpu_time: *mut u64) -> i32 {
    guard("ID3D12CommandQueue::GetClockCalibration", E_FAIL, || {
        let Some(q) = queue(this) else { return E_INVALIDARG };
        let (mut g, mut c) = (0, 0);
        // SAFETY: a plain query and the caller's out pointers.
        unsafe {
            if let Err(e) = q.pc.GetClockCalibration(&mut g, &mut c) {
                return e.code().0;
            }
            if let Some(o) = gpu_time.as_mut() {
                *o = g;
            }
            if let Some(o) = cpu_time.as_mut() {
                *o = c;
            }
        }
        0
    })
}

extern "system" fn get_desc(this: *mut Object<Queue>, out: *mut D3D12_COMMAND_QUEUE_DESC) {
    guard("ID3D12CommandQueue::GetDesc", (), || {
        // SAFETY: the caller's out pointer.
        if let (Some(q), Some(o)) = (queue(this), unsafe { out.as_mut() }) {
            *o = q.desc;
        }
    })
}

extern "system" fn marker(_this: *mut Object<Queue>, _metadata: u32, _data: *const c_void, _size: u32) {}

extern "system" fn gpu_marker(_this: *mut Object<Queue>, _kind: u8, _data: *const c_void, _size: u32) {}

extern "system" fn timing_marker(_this: *mut Object<Queue>, _kind: u8) {}

extern "system" fn end_event(_this: *mut Object<Queue>) {}

extern "system" fn nothing(_this: *mut Object<Queue>) {}

/// `D3D12XBOX_PAGE_MAPPING_RANGE`.
#[repr(C)]
struct MappingRange {
    kind: u32,
    start: u32,
    count: u32,
}

/// `D3D12XBOX_PAGE_MAPPING_BATCH`.
#[repr(C)]
struct MappingBatch {
    destination: u64,
    count: u32,
    ranges: *const MappingRange,
}

const INCREMENTING: u32 = 0;
const CONSTANT: u32 = 1;
const NULL_PAGES: u32 = 2;
const SKIP: u32 = 3;
const PAGES_2MB: u32 = 2;

/// Where page mappings come from: the page pool's address and size (in its pages), and the pages' size in tiles.
struct Pool {
    address: u64,
    pages: u64,
    tiles: u64,
}

/// Maps `ranges` from `destination` to pages of `pool`, on the queue's PC queue (`UpdateTileMappings` there,
/// in order with its work).
fn copy_mappings(q: &Queue, destination: u64, ranges: &[MappingRange], pool: &Pool) -> i32 {
    use memory::pages;
    let tile = memory::windows::TILE;
    let (mut addresses, mut numbers, mut nulls) = (Vec::new(), Vec::new(), Vec::new());
    let mut at = destination;
    for r in ranges {
        let tiles = r.count as u64 * pool.tiles;
        match r.kind {
            INCREMENTING | CONSTANT => {
                let last = if r.kind == INCREMENTING { r.start as u64 + r.count as u64 } else { r.start as u64 + 1 };
                if last > pool.pages {
                    log::once("mapping past pool", &format!("graphics: a page mapping reads past its pool (page {last} of {})", pool.pages));
                }
                for k in 0..tiles {
                    let index = if r.kind == INCREMENTING { r.start as u64 * pool.tiles + k } else { r.start as u64 * pool.tiles + k % pool.tiles };
                    let a = at + k * tile;
                    match pages::number_at(pool.address + index * tile) {
                        Some(n) => {
                            addresses.push(a);
                            numbers.push(n);
                        }
                        None => nulls.push(a),
                    }
                }
            }
            NULL_PAGES => nulls.extend((0..tiles).map(|k| at + k * tile)),
            SKIP => {}
            _ => return E_INVALIDARG,
        }
        at += tiles * tile;
    }
    recent::note(format!("queue type {} maps {} tiles and clears {} from {destination:#x}", q.desc.Type.0, addresses.len(), nulls.len()));
    let mapped = addresses.is_empty() || pages::scatter_on(Some(&q.pc), &addresses, &numbers);
    let cleared = nulls.iter().all(|&a| pages::unmap_on(Some(&q.pc), a, 1));
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for &a in &addresses {
        match runs.last_mut() {
            Some((s, n)) if *s + *n == a => *n += tile,
            _ => runs.push((a, tile)),
        }
    }
    for (a, n) in runs {
        crate::uploads::filled(a, n);
    }
    if !mapped || !cleared {
        log::once("queue mapping refused", &format!("graphics: a queue page mapping at {destination:#x} was refused"));
    }
    0
}

fn pool_of(address: u64, pages: u32, flags: u32) -> Pool {
    let tiles = if flags & PAGES_2MB != 0 { 32 } else { 1 };
    Pool { address, pages: pages as u64, tiles }
}

/// Reads `count` items at `at` (none for a null pointer).
fn items<'a, T>(at: *const T, count: u32) -> &'a [T] {
    if at.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the caller's array of `count` items.
    unsafe { std::slice::from_raw_parts(at, count as usize) }
}

extern "system" fn copy_page_mappings(this: *mut Object<Queue>, destination: u64, count: u32, ranges: *const MappingRange, pool: u64, pages: u32, flags: u32) -> i32 {
    guard("ID3D12CommandQueue::CopyPageMappingsX", E_FAIL, || {
        let Some(q) = queue(this) else { return E_INVALIDARG };
        copy_mappings(q, destination, items(ranges, count), &pool_of(pool, pages, flags))
    })
}

extern "system" fn clear_page_mappings(this: *mut Object<Queue>, destination: u64, count: u32, flags: u32) -> i32 {
    guard("ID3D12CommandQueue::ClearPageMappingsX", E_FAIL, || {
        let Some(q) = queue(this) else { return E_INVALIDARG };
        let range = MappingRange { kind: NULL_PAGES, start: 0, count };
        copy_mappings(q, destination, std::slice::from_ref(&range), &pool_of(0, 0, flags))
    })
}

extern "system" fn copy_page_mappings_batch(this: *mut Object<Queue>, count: u32, batches: *const MappingBatch, pool: u64, pages: u32, flags: u32) -> i32 {
    guard("ID3D12CommandQueue::CopyPageMappingsBatchX", E_FAIL, || {
        let Some(q) = queue(this) else { return E_INVALIDARG };
        let pool = pool_of(pool, pages, flags);
        for b in items(batches, count) {
            let r = copy_mappings(q, b.destination, items(b.ranges, b.count), &pool);
            if r != 0 {
                return r;
            }
        }
        0
    })
}

extern "system" fn suspend(_this: *mut Object<Queue>, _flags: u32) -> i32 {
    0
}

extern "system" fn resume(_this: *mut Object<Queue>) -> i32 {
    0
}

fn make(desc: D3D12_COMMAND_QUEUE_DESC, out: *mut *mut c_void) -> i32 {
    let Some(g) = gpu() else { return E_FAIL };
    let pc_desc = D3D12_COMMAND_QUEUE_DESC { Type: desc.Type, Priority: desc.Priority.clamp(0, 100), Flags: D3D12_COMMAND_QUEUE_FLAG_NONE, NodeMask: 0 };
    // SAFETY: plain D3D12 creation.
    let pc: ID3D12CommandQueue = match unsafe { g.device.CreateCommandQueue(&pc_desc) } {
        Ok(q) => q,
        Err(e) => {
            log::line(&format!("graphics: command queue of type {} refused: {e}", desc.Type.0));
            return e.code().0;
        }
    };
    // SAFETY: a debug name for DRED reports.
    let _ = unsafe { pc.SetName(&windows::core::HSTRING::from(format!("queue type {}", desc.Type.0))) };
    let ours = methods!(D3D12CommandQueue {
        ExecuteCommandLists => execute_command_lists,
        ExecuteCommandLists2X => execute_command_lists_2x,
        Signal => signal,
        SignalX => signal_x,
        Signal2X => signal_2x,
        Wait => wait,
        WaitX => wait_x,
        GetTimestampFrequency => get_timestamp_frequency,
        GetClockCalibration => get_clock_calibration,
        GetDesc => get_desc,
        SetMarker => marker,
        BeginEvent => marker,
        EndEvent => end_event,
        InsertGpuMarker => gpu_marker,
        InsertTimingMarker => timing_marker,
        KickoffX => nothing,
        InvalidateGraphicsTLBX => nothing,
        SuspendX => suspend,
        ResumeX => resume,
        PresentX => crate::present::present_x,
        CopyPageMappingsX => copy_page_mappings,
        ClearPageMappingsX => clear_page_mappings,
        CopyPageMappingsBatchX => copy_page_mappings_batch,
    });
    // SAFETY: plain D3D12 creation.
    let track = gpu().and_then(|g| unsafe { g.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok());
    let q = object::new(&KIND, &ours, Queue { kind: desc.Type, pc, desc, track, next: 0.into() });
    log::line(&format!("graphics: command queue of type {}", desc.Type.0));
    // SAFETY: the caller's out pointer.
    unsafe { object::give(q, out) }
}

/// `ID3D12Device::CreateCommandQueue`.
pub fn create(desc: *const D3D12_COMMAND_QUEUE_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    match unsafe { desc.as_ref() } {
        Some(d) => make(*d, out),
        None => E_INVALIDARG,
    }
}

/// `D3D12XBOX_COMMAND_QUEUE_DESC`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct QueueX {
    kind: D3D12_COMMAND_LIST_TYPE,
    flags: u32,
    engine: u32,
    index: u32,
}

/// `ID3D12Device::CreateCommandQueueX`: the console's engine and queue index have no PC meaning.
pub fn create_x(desc: *const QueueX, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description.
    match unsafe { desc.as_ref() } {
        Some(d) => make(D3D12_COMMAND_QUEUE_DESC { Type: d.kind, ..Default::default() }, out),
        None => E_INVALIDARG,
    }
}

/// Our queue behind a console queue pointer the game passed.
pub fn of<'a>(p: *mut c_void) -> Option<&'a mut Queue> {
    object::cast(p, &KIND)
}

#[cfg(test)]
mod tests {
    #[test]
    fn type_is_where_the_console_reads_it() {
        assert_eq!(std::mem::offset_of!(super::Queue, kind), 0, "m_Type right after the object header");
    }
}

/// Memory waits across queues, the PC way: the value a list writes is remembered with the fence our queue
/// signals after that submission; a list that waits for it makes its queue wait on that fence first (queue
/// waits never spin on the GPU). A wait for a value no submission has written yet is let through, logged.
mod sync {
    use std::collections::HashMap;

    use windows::Win32::Graphics::Direct3D12::*;

    use base::log;
    use base::sync::Lock;

    use super::Queue;

    /// Values written by address, newest last: (value, fence, fence value).
    static WRITTEN: Lock<Option<HashMap<u64, Vec<(u64, ID3D12Fence, u64)>>>> = Lock::new(None);
    const KEPT: usize = 16;

    struct Shared(ID3D12Fence);
    // SAFETY: D3D12 fences are free-threaded.
    unsafe impl Send for Shared {}

    pub fn wrote(signals: &[(u64, u64)], fence: &ID3D12Fence, at: u64) {
        let mut w = WRITTEN.lock();
        let map = w.get_or_insert_with(HashMap::new);
        for &(address, value) in signals {
            let list = map.entry(address).or_default();
            list.push((value, fence.clone(), at));
            if list.len() > KEPT {
                list.remove(0);
            }
        }
    }

    fn holds(func: D3D12_COMPARISON_FUNC, value: u64, reference: u64) -> bool {
        match func {
            D3D12_COMPARISON_FUNC_NEVER => false,
            D3D12_COMPARISON_FUNC_LESS => value < reference,
            D3D12_COMPARISON_FUNC_EQUAL => value == reference,
            D3D12_COMPARISON_FUNC_LESS_EQUAL => value <= reference,
            D3D12_COMPARISON_FUNC_GREATER => value > reference,
            D3D12_COMPARISON_FUNC_NOT_EQUAL => value != reference,
            D3D12_COMPARISON_FUNC_GREATER_EQUAL => value >= reference,
            _ => true,
        }
    }

    pub fn wait(q: &Queue, address: u64, func: D3D12_COMPARISON_FUNC, reference: u64) {
        let found = {
            let w = WRITTEN.lock();
            w.as_ref().and_then(|m| m.get(&address)).and_then(|list| list.iter().find(|(v, _, _)| holds(func, *v, reference)).map(|(_, f, at)| (Shared(f.clone()), *at)))
        };
        match found {
            // SAFETY: a queue-side wait on our fence.
            Some((Shared(f), at)) => {
                super::recent::note(format!("queue type {} waits for memory at {address:#x} (fence {:?} to reach {at})", q.desc.Type.0, windows::core::Interface::as_raw(&f)));
                let _ = unsafe { q.pc.Wait(&f, at) };
            }
            None => {
                log::once(&format!("wait unmatched {address:#x}"), &format!("graphics: a wait on memory at {address:#x} for a value no submission has written yet (let through)"));
            }
        }
    }
}

/// The queues' last operations, logged once the device is lost (what DRED's lists do not show: mappings, waits).
mod recent {
    use base::sync::Lock;

    static LAST: Lock<Vec<(f64, String)>> = Lock::new(Vec::new());

    pub fn note(what: String) {
        static REPORT: std::sync::Once = std::sync::Once::new();
        REPORT.call_once(|| base::gpu::on_removal(report));
        let mut l = LAST.lock();
        l.push((base::log::since_start().as_secs_f64(), what));
        if l.len() > 200 {
            l.remove(0);
        }
    }

    fn report() {
        for (t, what) in LAST.lock().iter().filter(|(_, w)| !w.contains(" maps ")).collect::<Vec<_>>().iter().rev().take(60).rev() {
            base::log::line(&format!("graphics: at {t:.3} {what}"));
        }
    }
}
