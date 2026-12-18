//! Work done when the GPU passes a fence value: the console sees a fence's value in memory and the CPU's RAM
//! copies of pages the GPU wrote must be read again, both only once the GPU got there. One thread watches every
//! pending value and runs each action in order of arrival once its fence is reached.

use std::collections::VecDeque;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use base::sync::Lock;
use base::{guard, log};

type Action = Box<dyn FnOnce() + Send>;

struct Pending {
    fence: ID3D12Fence,
    value: u64,
    action: Action,
}

// SAFETY: D3D12 fences are free-threaded.
unsafe impl Send for Pending {}

struct Watch {
    pending: Lock<VecDeque<Pending>>,
    /// Set by a fence (or a new arrival) to wake the watcher.
    wake: HANDLE,
}

// SAFETY: an event handle, used from any thread.
unsafe impl Send for Watch {}
// SAFETY: as above.
unsafe impl Sync for Watch {}

fn watch() -> Option<&'static Watch> {
    static W: OnceLock<Option<Watch>> = OnceLock::new();
    W.get_or_init(|| {
        // SAFETY: a plain auto-reset event.
        let wake = unsafe { CreateEventW(None, false, false, None) }.ok()?;
        let w = Watch { pending: Lock::new(VecDeque::new()), wake };
        let spawned = std::thread::Builder::new().name("larp-completion".into()).spawn(|| {
            if let Some(w) = watch() {
                run(w);
            }
        });
        if let Err(e) = spawned {
            log::line(&format!("graphics: no completion thread: {e}"));
            return None;
        }
        Some(w)
    })
    .as_ref()
}

fn run(w: &Watch) {
    loop {
        let ready: Vec<Action> = {
            let mut p = w.pending.lock();
            let mut done = Vec::new();
            let mut k = 0;
            while k < p.len() {
                // SAFETY: a plain query (all ones once the device is gone: everything waiting is let go).
                let at = unsafe { p[k].fence.GetCompletedValue() };
                if at == u64::MAX {
                    base::gpu::removed();
                }
                let reached = at >= p[k].value;
                if reached {
                    if let Some(item) = p.remove(k) {
                        done.push(item.action);
                    }
                } else {
                    // SAFETY: the fence sets our event when it gets there.
                    let _ = unsafe { p[k].fence.SetEventOnCompletion(p[k].value, w.wake) };
                    k += 1;
                }
            }
            done
        };
        for a in ready {
            guard("completion", (), a);
        }
        // SAFETY: our event; a timeout keeps the watcher going whatever a fence does.
        if unsafe { WaitForSingleObject(w.wake, 50) } == WAIT_FAILED {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// Runs `action` once `fence` reaches `value` (at once when it already has; inline without a watcher).
pub fn after(fence: &ID3D12Fence, value: u64, action: impl FnOnce() + Send + 'static) {
    // SAFETY: a plain query.
    if unsafe { fence.GetCompletedValue() } >= value {
        action();
        return;
    }
    let Some(w) = watch() else {
        action();
        return;
    };
    w.pending.lock().push_back(Pending { fence: fence.clone(), value, action: Box::new(action) });
    // SAFETY: our event.
    let _ = unsafe { SetEvent(w.wake) };
}
