//! What a list records into, owned by the list rather than the game's allocator: a PC command allocator and
//! graphics memory for the list's words and the game's `AllocateFromCommandAllocatorX`. The game keeps its
//! allocators for good and gives them memory through a callback instead of resetting them, so both come from
//! pools here: when a list is recorded again, what it held goes back to the pool once the GPU has finished its
//! last submission.

use windows::Win32::Graphics::Direct3D12::*;

use base::sync::Lock;
use base::{gpu::gpu, log};

/// Graphics memory taken at a time (more when one request is larger).
const BLOCK: u64 = 4 << 20;

/// Where the GPU is with a list's last submission: our queue fence and the value after it.
pub type Done = Option<(ID3D12Fence, u64)>;

#[derive(Default)]
pub struct Memory {
    pub pc: Option<ID3D12CommandAllocator>,
    kind: i32,
    blocks: Vec<(u64, u64)>,
    current: usize,
    next: u64,
}

// SAFETY: D3D12 objects are free-threaded; a list's memory is used by its recording thread.
unsafe impl Send for Memory {}

struct Pool {
    allocators: Vec<(i32, ID3D12CommandAllocator, Done)>,
    blocks: Vec<((u64, u64), Done)>,
}

// SAFETY: as above, behind a lock.
unsafe impl Send for Pool {}

static POOL: Lock<Pool> = Lock::new(Pool { allocators: Vec::new(), blocks: Vec::new() });

fn finished(done: &Done) -> bool {
    // SAFETY: a plain query.
    done.as_ref().is_none_or(|(f, v)| unsafe { f.GetCompletedValue() } >= *v)
}

impl Memory {
    /// A PC allocator of `kind`, reset, from the pool (or new).
    pub fn fresh(kind: D3D12_COMMAND_LIST_TYPE) -> Self {
        let reused = {
            let mut p = POOL.lock();
            let k = p.allocators.iter().position(|(t, _, done)| *t == kind.0 && finished(done));
            k.map(|k| p.allocators.swap_remove(k).1)
        };
        let pc = match reused {
            // SAFETY: the GPU is done with everything recorded from it.
            Some(a) => unsafe { a.Reset() }.ok().map(|_| a),
            None => gpu().and_then(|g| {
                // SAFETY: plain D3D12 creation.
                unsafe { g.device.CreateCommandAllocator::<ID3D12CommandAllocator>(kind) }.map_err(|e| log::once("arena allocator", &format!("graphics: a command allocator was refused: {e}"))).ok()
            }),
        };
        Self { pc, kind: kind.0, ..Default::default() }
    }

    /// Gives everything back to the pool, for reuse once `done` is reached.
    pub fn retire(self, done: Done) {
        let mut p = POOL.lock();
        if let Some(a) = self.pc {
            p.allocators.push((self.kind, a, done.clone()));
        }
        for b in self.blocks {
            p.blocks.push((b, done.clone()));
        }
    }

    /// `size` bytes aligned to `alignment` (a power of two); 0 when memory ran out.
    pub fn take(&mut self, size: u64, alignment: u64) -> u64 {
        let alignment = alignment.clamp(16, 64 << 10).next_power_of_two();
        loop {
            if let Some(&(base, length)) = self.blocks.get(self.current) {
                let at = (base + self.next).next_multiple_of(alignment);
                if at + size <= base + length {
                    self.next = at + size - base;
                    return at;
                }
                self.current += 1;
                self.next = 0;
                continue;
            }
            let length = BLOCK.max((size + alignment).next_multiple_of(64 << 10));
            let reused = {
                let mut p = POOL.lock();
                let k = p.blocks.iter().position(|&((_, n), ref done)| n >= length && finished(done));
                k.map(|k| p.blocks.swap_remove(k).0)
            };
            let block = match reused {
                Some(b) => b,
                None => {
                    let Some(base) = memory::regions::commit(length, "list memory") else { return 0 };
                    (base, length)
                }
            };
            self.blocks.push(block);
        }
    }
}
