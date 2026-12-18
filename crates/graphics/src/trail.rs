//! Which draw or dispatch each list was in when the GPU stopped: around each one the list writes the work's
//! number into its own slot of CPU-cached memory (when the command processor starts it, and once it is done).
//! When the device is removed, every slot started and not finished names the program. `LARP_TRAIL=1` (it costs
//! two writes a draw). (DRED would do this, but with it the game's first lists failed to close.)

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D12::*;

use base::log;
use base::sync::Lock;

/// Lists that get a slot (later ones are not followed).
const SLOTS: u32 = 4096;
/// Work names kept (by number, round the ring).
const NAMES: usize = 1 << 16;

struct Trail {
    address: u64,
    pc: u64,
    next_slot: AtomicU32,
    next_id: AtomicU32,
    /// What each work was, by number round the ring: (what, sizes, the game's pipeline object).
    works: Lock<Vec<Work>>,
}

/// A draw or dispatch as recorded: named only when a report needs it.
#[derive(Clone, Copy, Default)]
pub struct Work {
    pub what: &'static str,
    pub sizes: [u32; 3],
    pub pipeline: usize,
}

fn trail() -> Option<&'static Trail> {
    static T: OnceLock<Option<Trail>> = OnceLock::new();
    T.get_or_init(|| {
        if std::env::var("LARP_TRAIL").map_or(true, |v| v != "1") {
            return None;
        }
        let address = memory::regions::commit_cached(SLOTS as u64 * 16, "trail")?;
        let pc = memory::windows::pc_address(address);
        if pc == 0 {
            return None;
        }
        base::gpu::on_removal(report);
        Some(Trail { address, pc, next_slot: AtomicU32::new(0), next_id: AtomicU32::new(1), works: Lock::new(vec![Work::default(); NAMES]) })
    })
    .as_ref()
}

/// A slot for a new list (None: not followed).
pub fn slot() -> Option<u32> {
    let t = trail()?;
    let s = t.next_slot.fetch_add(1, Ordering::Relaxed);
    (s < SLOTS).then_some(s)
}

fn write(list: &ID3D12GraphicsCommandList7, at: u64, value: u32, mode: D3D12_WRITEBUFFERIMMEDIATE_MODE) {
    let p = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at, Value: value };
    // SAFETY: an immediate write into our trail on an open list.
    unsafe { list.WriteBufferImmediate(1, &p, Some(&mode)) };
}

/// Before a draw or dispatch: its number (once the GPU starts it). Returns the number for `end`.
pub fn begin(list: &ID3D12GraphicsCommandList7, slot: Option<u32>, work: Work) -> u32 {
    let (Some(t), Some(s)) = (trail(), slot) else { return 0 };
    let id = t.next_id.fetch_add(1, Ordering::Relaxed);
    t.works.lock()[id as usize % NAMES] = work;
    write(list, t.pc + s as u64 * 16, id, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_IN);
    id
}

/// After it: the same number, once the GPU has finished it.
pub fn end(list: &ID3D12GraphicsCommandList7, slot: Option<u32>, id: u32) {
    let (Some(t), Some(s)) = (trail(), slot) else { return };
    if id != 0 {
        write(list, t.pc + s as u64 * 16 + 4, id, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT);
    }
}

fn report() {
    let Some(t) = trail() else { return };
    let used = t.next_slot.load(Ordering::Relaxed).min(SLOTS);
    let works = t.works.lock();
    let name = |id: u32| {
        let w = works[id as usize % NAMES];
        let program = crate::pipelines::of(w.pipeline as *mut std::ffi::c_void).map_or_else(|| "a pipeline".to_string(), |p| p.name.clone());
        format!("{} {}x{}x{}: {program}", w.what, w.sizes[0], w.sizes[1], w.sizes[2])
    };
    let mut found = 0;
    for s in 0..used {
        // SAFETY: our trail's slots in CPU-cached memory.
        let (started, finished) = unsafe { ((t.address as *const u32).add(s as usize * 4).read_volatile(), (t.address as *const u32).add(s as usize * 4 + 1).read_volatile()) };
        if started != 0 && started != finished {
            found += 1;
            log::line(&format!("gpu: list slot {s} stopped in work {started} ({}), last finished {finished} ({})", name(started), name(finished)));
        }
    }
    if found == 0 {
        log::line("gpu: every list's last work had finished (the stop was between works, or in our own lists)");
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::core::Interface;

    /// On the card: a list's slot holds the last work it started and the last it finished.
    #[test]
    fn the_trail_follows_a_list() {
        // SAFETY: set before any thread reads it (the trail is made on first use, below).
        unsafe { std::env::set_var("LARP_TRAIL", "1") };
        let d = &base::gpu::gpu().unwrap().device;
        let slot = super::slot();
        assert!(slot.is_some());
        unsafe {
            let q: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let a: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let l: ID3D12GraphicsCommandList7 = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None).unwrap();
            let first = super::begin(&l, slot, super::Work { what: "one", ..Default::default() });
            super::end(&l, slot, first);
            let second = super::begin(&l, slot, super::Work { what: "two", ..Default::default() });
            l.Close().unwrap();
            q.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
            let f: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            q.Signal(&f, 1).unwrap();
            let e = CreateEventW(None, false, false, None).unwrap();
            f.SetEventOnCompletion(1, e).unwrap();
            WaitForSingleObject(e, 5000);
            let t = super::trail().unwrap();
            let s = slot.unwrap() as usize;
            let words = std::slice::from_raw_parts(t.address as *const u32, (s + 1) * 4);
            assert_eq!((words[s * 4], words[s * 4 + 1]), (second, first), "started the second, finished the first");
        }
    }
}
