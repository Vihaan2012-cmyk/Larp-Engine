//! The game runtime's task queues (`XTaskQueue*`) and asynchronous calls
//! (`XAsync*`), as the runtime's threading interface serves them.
//!
//! A queue has two ports, work and completion. A port runs what is
//! submitted to it by its dispatch mode: on a shared pool of threads, on a
//! thread of its own one at a time (serialized), at once on the submitting
//! thread (immediate), or only when the game calls `XTaskQueueDispatch`
//! (manual). A composite queue is made from other queues' ports. Delayed
//! submissions wait on one timer thread. Handles are reference counted.
//!
//! An asynchronous call is tracked by the game's `XAsyncBlock` (queue,
//! context, completion callback, then 32 bytes for the runtime): a provider
//! (the game's, or one of ours) is called with Begin, DoWork, GetResult,
//! Cancel and Cleanup. When it completes, the block's callback runs on the
//! completion port and waiters wake. Runtime functions of ours that are
//! asynchronous (signing a user in) complete through [`begin_native`].

use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub const S_OK: i32 = 0;
pub const E_PENDING: i32 = 0x8000_000Au32 as i32;
pub const E_ABORT: i32 = 0x8000_4004u32 as i32;
pub const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
pub const E_POINTER: i32 = 0x8000_4003u32 as i32;
pub const E_NOT_SUFFICIENT_BUFFER: i32 = 0x8007_007Au32 as i32;
pub const E_NOT_VALID_STATE: i32 = 0x8007_139Fu32 as i32;
/// `E_NO_TASK_QUEUE`: no queue given and no process queue.
pub const E_NO_TASK_QUEUE: i32 = 0x8923_5100u32 as i32;
const INFINITE: u32 = u32::MAX;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `XTaskQueueDispatchMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Manual,
    ThreadPool,
    Serialized,
    Immediate,
}

impl Mode {
    pub fn from(v: usize) -> Option<Mode> {
        Some(match v as u32 {
            0 => Mode::Manual,
            1 => Mode::ThreadPool,
            2 => Mode::Serialized,
            3 => Mode::Immediate,
            _ => return None,
        })
    }
}

/// A queued callback: `void (void* context, bool canceled)`, or one of
/// ours.
pub enum Job {
    Game { context: usize, callback: usize },
    Native(Box<dyn FnOnce(bool) + Send>),
}

impl Job {
    fn run(self, canceled: bool) {
        match self {
            Job::Game { context, callback } => {
                type Cb = unsafe extern "system" fn(usize, u8);
                // SAFETY: the game's XTaskQueueCallback.
                unsafe { std::mem::transmute::<usize, Cb>(callback)(context, u8::from(canceled)) };
            }
            Job::Native(f) => f(canceled),
        }
    }
}

pub struct Port {
    mode: Mode,
    ready: Mutex<VecDeque<Job>>,
    wake: Condvar,
    /// Jobs submitted and not yet run (delayed ones included).
    pending: AtomicUsize,
    terminated: AtomicBool,
    serial: OnceLock<()>,
}

impl Port {
    fn new(mode: Mode) -> Arc<Port> {
        Arc::new(Port { mode, ready: Mutex::new(VecDeque::new()), wake: Condvar::new(), pending: AtomicUsize::new(0), terminated: AtomicBool::new(false), serial: OnceLock::new() })
    }

    /// Runs `job` as the port's mode says (now: the delay is over).
    fn push(self: &Arc<Port>, job: Job) {
        if self.terminated.load(Ordering::Relaxed) {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            job.run(true);
            return;
        }
        match self.mode {
            Mode::Immediate => {
                self.pending.fetch_sub(1, Ordering::Relaxed);
                job.run(false);
            }
            Mode::ThreadPool => {
                let port = self.clone();
                pool_submit(Box::new(move || {
                    port.pending.fetch_sub(1, Ordering::Relaxed);
                    job.run(false);
                }));
            }
            Mode::Manual | Mode::Serialized => {
                lock(&self.ready).push_back(job);
                self.wake.notify_one();
                if self.mode == Mode::Serialized {
                    self.serial.get_or_init(|| {
                        let port = self.clone();
                        std::thread::Builder::new().name("XTaskQueue serial".into()).spawn(move || loop {
                            port.dispatch(INFINITE);
                        }).expect("serial port thread");
                    });
                }
            }
        }
    }

    /// Runs one ready job, waiting up to `timeout_ms` for one: whether one
    /// ran.
    fn dispatch(&self, timeout_ms: u32) -> bool {
        let mut q = lock(&self.ready);
        let until = (timeout_ms != INFINITE).then(|| Instant::now() + Duration::from_millis(u64::from(timeout_ms)));
        loop {
            if let Some(job) = q.pop_front() {
                drop(q);
                self.pending.fetch_sub(1, Ordering::Relaxed);
                job.run(self.terminated.load(Ordering::Relaxed));
                return true;
            }
            match until {
                None => q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner()),
                Some(t) => {
                    let now = Instant::now();
                    if now >= t {
                        return false;
                    }
                    q = self.wake.wait_timeout(q, t - now).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
        }
    }
}

/// A monitor: `void (void* context, XTaskQueueHandle queue, XTaskQueuePort port)`.
struct Monitor {
    token: u64,
    context: usize,
    callback: usize,
}

pub struct Queue {
    ports: [Arc<Port>; 2],
    monitors: Mutex<Vec<Monitor>>,
    terminated: AtomicBool,
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

/// A handle for a new reference to `q`.
pub fn handle(q: &Arc<Queue>) -> usize {
    Arc::into_raw(q.clone()) as usize
}

/// The queue a handle names (a new reference), if it is one.
pub fn queue(h: usize) -> Option<Arc<Queue>> {
    if h == 0 || !lock(&LIVE).contains_key(&h) {
        return None;
    }
    // SAFETY: a live handle from `handle` (its reference keeps it alive).
    unsafe {
        Arc::increment_strong_count(h as *const Queue);
        Some(Arc::from_raw(h as *const Queue))
    }
}

/// Live queue handles (with how many references each holds).
static LIVE: std::sync::LazyLock<Mutex<HashMap<usize, usize>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn new_handle(q: &Arc<Queue>) -> usize {
    let h = handle(q);
    *lock(&LIVE).entry(h).or_insert(0) += 1;
    h
}

fn close_handle(h: usize) {
    let mut live = lock(&LIVE);
    let Some(n) = live.get_mut(&h) else { return };
    *n -= 1;
    if *n == 0 {
        live.remove(&h);
    }
    drop(live);
    // SAFETY: one of the references `handle` made.
    drop(unsafe { Arc::from_raw(h as *const Queue) });
}

pub fn create(work: Mode, completion: Mode) -> Arc<Queue> {
    Arc::new(Queue { ports: [Port::new(work), Port::new(completion)], monitors: Mutex::new(Vec::new()), terminated: AtomicBool::new(false) })
}

impl Queue {
    /// Submits a job to port `port` (0 work, 1 completion) after `delay_ms`.
    pub fn submit(self: &Arc<Queue>, port: usize, delay_ms: u32, job: Job) -> i32 {
        let Some(p) = self.ports.get(port).cloned() else { return E_INVALIDARG };
        if self.terminated.load(Ordering::Relaxed) {
            return E_ABORT;
        }
        p.pending.fetch_add(1, Ordering::Relaxed);
        if delay_ms == 0 {
            p.push(job);
        } else {
            timer_submit(Instant::now() + Duration::from_millis(u64::from(delay_ms)), p, job);
        }
        // The queue's monitors hear of every submission.
        let monitors: Vec<(usize, usize)> = lock(&self.monitors).iter().map(|m| (m.context, m.callback)).collect();
        if !monitors.is_empty() {
            let h = new_handle(self);
            for (context, callback) in monitors {
                type Cb = unsafe extern "system" fn(usize, usize, u32);
                // SAFETY: the game's XTaskQueueMonitorCallback.
                unsafe { std::mem::transmute::<usize, Cb>(callback)(context, h, port as u32) };
            }
            close_handle(h);
        }
        S_OK
    }
}

// The shared thread pool.
type Task = Box<dyn FnOnce() + Send>;
static POOL: OnceLock<(Mutex<VecDeque<Task>>, Condvar)> = OnceLock::new();

fn pool_submit(t: Task) {
    let pool = POOL.get_or_init(|| {
        for k in 0..6 {
            std::thread::Builder::new()
                .name(format!("XTaskQueue pool {k}"))
                .spawn(|| {
                    let (q, cv) = POOL.get().unwrap();
                    loop {
                        let task = {
                            let mut g = lock(q);
                            loop {
                                if let Some(t) = g.pop_front() {
                                    break t;
                                }
                                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        task();
                    }
                })
                .expect("pool thread");
        }
        (Mutex::new(VecDeque::new()), Condvar::new())
    });
    lock(&pool.0).push_back(t);
    pool.1.notify_one();
}

// Delayed submissions.
struct Timed {
    due: Instant,
    seq: u64,
    port: Arc<Port>,
    job: Job,
}
impl PartialEq for Timed {
    fn eq(&self, o: &Self) -> bool {
        self.due == o.due && self.seq == o.seq
    }
}
impl Eq for Timed {}
impl PartialOrd for Timed {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Timed {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        // Earliest first out of the max-heap.
        o.due.cmp(&self.due).then(o.seq.cmp(&self.seq))
    }
}
static TIMER: OnceLock<(Mutex<BinaryHeap<Timed>>, Condvar)> = OnceLock::new();

fn timer_submit(due: Instant, port: Arc<Port>, job: Job) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let t = TIMER.get_or_init(|| {
        std::thread::Builder::new()
            .name("XTaskQueue timer".into())
            .spawn(|| {
                let (heap, cv) = TIMER.get().unwrap();
                let mut h = lock(heap);
                loop {
                    let now = Instant::now();
                    match h.peek().map(|t| t.due) {
                        Some(d) if d <= now => {
                            let t = h.pop().unwrap();
                            drop(h);
                            t.port.push(t.job);
                            h = lock(heap);
                        }
                        Some(d) => h = cv.wait_timeout(h, d - now).unwrap_or_else(|e| e.into_inner()).0,
                        None => h = cv.wait(h).unwrap_or_else(|e| e.into_inner()),
                    }
                }
            })
            .expect("timer thread");
        (Mutex::new(BinaryHeap::new()), Condvar::new())
    });
    lock(&t.0).push(Timed { due, seq: SEQ.fetch_add(1, Ordering::Relaxed), port, job });
    t.1.notify_one();
}

// The process queue: thread pool for both ports until the game sets another
// (or none).
static PROCESS: Mutex<Option<Option<usize>>> = Mutex::new(None);

pub fn process_queue() -> Option<Arc<Queue>> {
    let mut p = lock(&PROCESS);
    let h = *p.get_or_insert_with(|| Some(new_handle(&create(Mode::ThreadPool, Mode::ThreadPool))));
    drop(p);
    h.and_then(queue)
}

// ---------------------------------------------------------------- XAsync

/// `XAsyncBlock`.
#[repr(C)]
pub struct AsyncBlock {
    pub queue: usize,
    pub context: usize,
    pub callback: usize,
    pub internal: [u8; 32],
}

/// `XAsyncProviderData`, at a fixed address for the provider.
#[repr(C)]
struct ProviderData {
    block: usize,
    buffer_size: usize,
    buffer: usize,
    context: usize,
}

enum Provider {
    Game(usize),
    /// Ours: the result and its payload, known at the start.
    Native { result: i32, payload: Vec<u8> },
    /// `XAsyncRun`'s: the game's `HRESULT work(XAsyncBlock*)` is the work.
    Work(usize),
}

struct AsyncState {
    provider: Provider,
    data: Mutex<Box<ProviderData>>,
    identity: usize,
    queue: Arc<Queue>,
    /// (status, required size, cleaned up).
    status: Mutex<(i32, usize, bool)>,
    done: Condvar,
    /// Memory `XAsyncBeginAlloc` made for the provider's context.
    _alloc: Option<Vec<u64>>,
}

const OP_BEGIN: u32 = 0;
const OP_DO_WORK: u32 = 1;
const OP_GET_RESULT: u32 = 2;
const OP_CANCEL: u32 = 3;
const OP_CLEANUP: u32 = 4;

/// Calls in flight, by block address.
static CALLS: Mutex<Option<HashMap<usize, Arc<AsyncState>>>> = Mutex::new(None);

fn state(block: usize) -> Option<Arc<AsyncState>> {
    lock(&CALLS).as_ref()?.get(&block).cloned()
}

impl AsyncState {
    fn call(&self, op: u32) -> i32 {
        match &self.provider {
            Provider::Game(p) => {
                let data = lock(&self.data);
                let d: *const ProviderData = &**data;
                drop(data);
                type P = unsafe extern "system" fn(u32, *const ProviderData) -> i32;
                // SAFETY: the game's XAsyncProvider with our data (at a
                // fixed address inside the state).
                unsafe { std::mem::transmute::<usize, P>(*p)(op, d) }
            }
            Provider::Native { result, payload } => match op {
                OP_DO_WORK => {
                    complete_state(self, *result, if *result >= 0 { payload.len() } else { 0 });
                    S_OK
                }
                OP_GET_RESULT => {
                    let d = lock(&self.data);
                    if d.buffer != 0 {
                        // SAFETY: the caller's result buffer of `buffer_size`.
                        unsafe { std::ptr::copy_nonoverlapping(payload.as_ptr(), d.buffer as *mut u8, payload.len().min(d.buffer_size)) };
                    }
                    S_OK
                }
                _ => S_OK,
            },
            Provider::Work(work) => match op {
                OP_DO_WORK => {
                    let block = lock(&self.data).block;
                    type W = unsafe extern "system" fn(usize) -> i32;
                    // SAFETY: the game's XAsyncWork with its block.
                    unsafe { std::mem::transmute::<usize, W>(*work)(block) }
                }
                _ => S_OK,
            },
        }
    }

    fn cleanup(&self) {
        let mut st = lock(&self.status);
        if st.2 {
            return;
        }
        st.2 = true;
        drop(st);
        self.call(OP_CLEANUP);
    }
}

/// Starts an asynchronous call on `block` with `provider`.
fn begin(block: usize, provider: Provider, identity: usize, context: usize, alloc: Option<Vec<u64>>) -> i32 {
    if block == 0 {
        return E_INVALIDARG;
    }
    // SAFETY: the game's XAsyncBlock.
    let b = unsafe { &mut *(block as *mut AsyncBlock) };
    let q = if b.queue != 0 { queue(b.queue) } else { process_queue() };
    let Some(q) = q else { return E_NO_TASK_QUEUE };
    let s = Arc::new(AsyncState {
        provider,
        data: Mutex::new(Box::new(ProviderData { block, buffer_size: 0, buffer: 0, context })),
        identity,
        queue: q,
        status: Mutex::new((E_PENDING, 0, false)),
        done: Condvar::new(),
        _alloc: alloc,
    });
    b.internal = [0; 32];
    b.internal[..4].copy_from_slice(b"LRPA");
    lock(&CALLS).get_or_insert_with(HashMap::new).insert(block, s.clone());
    let hr = s.call(OP_BEGIN);
    if hr < 0 {
        complete_state(&s, hr, 0);
        return hr;
    }
    if matches!(s.provider, Provider::Native { .. } | Provider::Work(_)) {
        return schedule(block, 0);
    }
    S_OK
}

/// `XAsyncBegin(block, context, identity, identityName, provider)`.
pub fn async_begin(block: usize, context: usize, identity: usize, provider: usize) -> i32 {
    begin(block, Provider::Game(provider), identity, context, None)
}

/// `XAsyncBeginAlloc(block, identity, identityName, provider, contextSize,
/// parameterBlockSize, parameterBlock)`.
pub fn async_begin_alloc(block: usize, identity: usize, provider: usize, size: usize, param_size: usize, params: usize) -> i32 {
    let mut mem = vec![0u64; size.max(param_size).div_ceil(8).max(1)];
    if params != 0 && param_size != 0 {
        // SAFETY: the caller's parameter block of `param_size` bytes.
        unsafe { std::ptr::copy_nonoverlapping(params as *const u8, mem.as_mut_ptr() as *mut u8, param_size) };
    }
    let ctx = mem.as_mut_ptr() as usize;
    begin(block, Provider::Game(provider), identity, ctx, Some(mem))
}

/// An asynchronous call of ours that ends with `result` and `payload`
/// (what `XAsyncGetResult` copies out), completed on the block's queue.
pub fn begin_native(block: usize, identity: usize, result: i32, payload: Vec<u8>) -> i32 {
    begin(block, Provider::Native { result, payload }, identity, 0, None)
}

/// `XAsyncSchedule(block, delayMs)`: DoWork on the work port.
pub fn schedule(block: usize, delay_ms: u32) -> i32 {
    let Some(s) = state(block) else { return E_INVALIDARG };
    let q = s.queue.clone();
    q.submit(
        0,
        delay_ms,
        Job::Native(Box::new(move |canceled| {
            if canceled {
                complete_state(&s, E_ABORT, 0);
                return;
            }
            let hr = s.call(OP_DO_WORK);
            if hr != E_PENDING && lock(&s.status).0 == E_PENDING {
                complete_state(&s, hr, 0);
            }
        })),
    )
}

fn complete_state(s: &AsyncState, result: i32, size: usize) {
    if result == E_PENDING {
        return;
    }
    {
        let mut st = lock(&s.status);
        if st.0 != E_PENDING {
            return;
        }
        *st = (result, size, st.2);
    }
    if result < 0 || size == 0 {
        s.cleanup();
    }
    let block = lock(&s.data).block;
    // SAFETY: the game's block, still the call's until it reads the result.
    let callback = unsafe { (*(block as *const AsyncBlock)).callback };
    if callback != 0 {
        let s3 = state(block);
        let hr = s.queue.submit(
            1,
            0,
            Job::Native(Box::new(move |_| {
                type Cb = unsafe extern "system" fn(usize);
                // SAFETY: the game's XAsyncCompletionRoutine with its block.
                unsafe { std::mem::transmute::<usize, Cb>(callback)(block) };
                if let Some(s3) = s3 {
                    s3.done.notify_all();
                }
            })),
        );
        let _ = hr;
    }
    s.done.notify_all();
}

/// `XAsyncComplete(block, result, requiredBufferSize)`.
pub fn complete(block: usize, result: i32, size: usize) {
    if let Some(s) = state(block) {
        complete_state(&s, result, size);
    }
}

/// `XAsyncGetStatus(block, wait)`.
pub fn get_status(block: usize, wait: bool) -> i32 {
    let Some(s) = state(block) else { return E_INVALIDARG };
    let mut st = lock(&s.status);
    while wait && st.0 == E_PENDING {
        st = s.done.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    st.0
}

/// `XAsyncGetResultSize(block, size*)`.
pub fn get_result_size(block: usize, out: usize) -> i32 {
    let Some(s) = state(block) else { return E_INVALIDARG };
    let st = *lock(&s.status);
    if out != 0 {
        // SAFETY: the caller's size_t.
        unsafe { (out as *mut usize).write_unaligned(if st.0 >= 0 { st.1 } else { 0 }) };
    }
    st.0
}

/// `XAsyncGetResult(block, identity, bufferSize, buffer, used*)`.
pub fn get_result(block: usize, identity: usize, size: usize, buffer: usize, used: usize) -> i32 {
    let Some(s) = state(block) else { return E_INVALIDARG };
    let st = *lock(&s.status);
    if st.0 < 0 || st.0 == E_PENDING {
        return st.0;
    }
    if identity != s.identity && identity != 0 && s.identity != 0 {
        return E_INVALIDARG;
    }
    if st.1 == 0 {
        return E_NOT_VALID_STATE;
    }
    if size < st.1 || buffer == 0 {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    {
        let mut d = lock(&s.data);
        d.buffer = buffer;
        d.buffer_size = size;
    }
    let hr = s.call(OP_GET_RESULT);
    s.cleanup();
    if used != 0 {
        // SAFETY: the caller's size_t.
        unsafe { (used as *mut usize).write_unaligned(st.1) };
    }
    lock(&CALLS).as_mut().map(|m| m.remove(&block));
    hr
}

/// `XAsyncCancel(block)`.
pub fn cancel(block: usize) {
    let Some(s) = state(block) else { return };
    if lock(&s.status).0 != E_PENDING {
        return;
    }
    s.call(OP_CANCEL);
    complete_state(&s, E_ABORT, 0);
}

/// `XAsyncRun(block, work)`: `work(block)` on the work port; its result
/// completes the call.
pub fn run(block: usize, work: usize) -> i32 {
    begin(block, Provider::Work(work), 0, 0, None)
}

// ------------------------------------------------- the interface's slots

/// The XTaskQueue functions on handles.
pub mod api {
    use super::*;

    pub fn create(work: usize, completion: usize, out: usize) -> i32 {
        let (Some(w), Some(c)) = (Mode::from(work), Mode::from(completion)) else { return E_INVALIDARG };
        if out == 0 {
            return E_POINTER;
        }
        let q = super::create(w, c);
        // SAFETY: the caller's handle out.
        unsafe { (out as *mut usize).write_unaligned(new_handle(&q)) };
        S_OK
    }

    /// Port handles: the port's address (ports live as long as the process).
    pub fn get_port(queue: usize, port: usize, out: usize) -> i32 {
        let Some(q) = super::queue(queue) else { return E_INVALIDARG };
        let Some(p) = q.ports.get(port) else { return E_INVALIDARG };
        let h = Arc::into_raw(p.clone()) as usize;
        lock(&PORTS).insert(h);
        if out != 0 {
            // SAFETY: the caller's port handle out.
            unsafe { (out as *mut usize).write_unaligned(h) };
        }
        S_OK
    }

    static PORTS: std::sync::LazyLock<Mutex<std::collections::HashSet<usize>>> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

    fn port(h: usize) -> Option<Arc<Port>> {
        if !lock(&PORTS).contains(&h) {
            return None;
        }
        // SAFETY: a port handle from `get_port` (never released).
        unsafe {
            Arc::increment_strong_count(h as *const Port);
            Some(Arc::from_raw(h as *const Port))
        }
    }

    pub fn create_composite(work: usize, completion: usize, out: usize) -> i32 {
        let (Some(w), Some(c)) = (port(work), port(completion)) else { return E_INVALIDARG };
        if out == 0 {
            return E_POINTER;
        }
        let q = Arc::new(Queue { ports: [w, c], monitors: Mutex::new(Vec::new()), terminated: AtomicBool::new(false) });
        // SAFETY: the caller's handle out.
        unsafe { (out as *mut usize).write_unaligned(new_handle(&q)) };
        S_OK
    }

    pub fn duplicate(queue: usize, out: usize) -> i32 {
        let Some(q) = super::queue(queue) else { return E_INVALIDARG };
        if out == 0 {
            return E_POINTER;
        }
        // SAFETY: the caller's handle out.
        unsafe { (out as *mut usize).write_unaligned(new_handle(&q)) };
        S_OK
    }

    pub fn close(queue: usize) {
        close_handle(queue);
    }

    pub fn dispatch(queue: usize, port: usize, timeout: u32) -> bool {
        let Some(q) = super::queue(queue) else { return false };
        let Some(p) = q.ports.get(port).cloned() else { return false };
        drop(q);
        p.dispatch(timeout)
    }

    pub fn submit(queue: usize, port: usize, delay: u32, context: usize, callback: usize) -> i32 {
        let q = if queue == 0 { process_queue() } else { super::queue(queue) };
        let Some(q) = q else { return E_INVALIDARG };
        q.submit(port, delay, Job::Game { context, callback })
    }

    // Waiters: a wait on the handle that submits the callback when it
    // fires.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RegisterWaitForSingleObject(out: *mut usize, h: usize, cb: unsafe extern "system" fn(usize, u8), ctx: usize, ms: u32, flags: u32) -> i32;
        fn UnregisterWaitEx(wait: usize, event: usize) -> i32;
    }
    struct Waiter {
        queue: Arc<Queue>,
        port: usize,
        context: usize,
        callback: usize,
    }
    static WAITS: Mutex<Option<HashMap<u64, usize>>> = Mutex::new(None);

    unsafe extern "system" fn fired(ctx: usize, _timeout: u8) {
        // SAFETY: the waiter boxed in `register_waiter` (its wait runs once).
        let w = unsafe { Box::from_raw(ctx as *mut Waiter) };
        let _ = w.queue.submit(w.port, 0, Job::Game { context: w.context, callback: w.callback });
    }

    pub fn register_waiter(queue: usize, port: usize, handle: usize, context: usize, callback: usize, token: usize) -> i32 {
        let q = if queue == 0 { process_queue() } else { super::queue(queue) };
        let Some(q) = q else { return E_INVALIDARG };
        let w = Box::into_raw(Box::new(Waiter { queue: q, port, context, callback })) as usize;
        let mut wait = 0usize;
        // SAFETY: a one-shot wait on the game's handle.
        if unsafe { RegisterWaitForSingleObject(&mut wait, handle, fired, w, INFINITE, 0x8) } == 0 {
            // SAFETY: not handed to Windows.
            drop(unsafe { Box::from_raw(w as *mut Waiter) });
            return E_INVALIDARG;
        }
        let t = TOKENS.fetch_add(1, Ordering::Relaxed);
        lock(&WAITS).get_or_insert_with(HashMap::new).insert(t, wait);
        if token != 0 {
            // SAFETY: the caller's XTaskQueueRegistrationToken.
            unsafe { (token as *mut u64).write_unaligned(t) };
        }
        S_OK
    }

    pub fn unregister_waiter(_queue: usize, token: u64) {
        if let Some(w) = lock(&WAITS).as_mut().and_then(|m| m.remove(&token)) {
            // SAFETY: our wait; not waiting for its callback.
            unsafe { UnregisterWaitEx(w, 0) };
        }
    }

    pub fn terminate(queue: usize, wait: bool, context: usize, callback: usize) -> i32 {
        let Some(q) = super::queue(queue) else { return E_INVALIDARG };
        q.terminated.store(true, Ordering::Relaxed);
        let done = move || {
            for p in &q.ports {
                p.terminated.store(true, Ordering::Relaxed);
                // Canceled: what is waiting to run.
                let jobs: Vec<Job> = lock(&p.ready).drain(..).collect();
                for j in jobs {
                    p.pending.fetch_sub(1, Ordering::Relaxed);
                    j.run(true);
                }
            }
            if callback != 0 {
                type Cb = unsafe extern "system" fn(usize);
                // SAFETY: the game's XTaskQueueTerminatedCallback.
                unsafe { std::mem::transmute::<usize, Cb>(callback)(context) };
            }
        };
        if wait {
            done();
        } else {
            pool_submit(Box::new(done));
        }
        S_OK
    }

    pub fn register_monitor(queue: usize, context: usize, callback: usize, token: usize) -> i32 {
        let Some(q) = super::queue(queue) else { return E_INVALIDARG };
        let t = TOKENS.fetch_add(1, Ordering::Relaxed);
        lock(&q.monitors).push(Monitor { token: t, context, callback });
        if token != 0 {
            // SAFETY: the caller's token out.
            unsafe { (token as *mut u64).write_unaligned(t) };
        }
        S_OK
    }

    pub fn unregister_monitor(queue: usize, token: u64) {
        if let Some(q) = super::queue(queue) {
            lock(&q.monitors).retain(|m| m.token != token);
        }
    }

    pub fn get_process(out: usize) -> bool {
        let Some(q) = process_queue() else { return false };
        if out != 0 {
            // SAFETY: the caller's handle out.
            unsafe { (out as *mut usize).write_unaligned(new_handle(&q)) };
        }
        true
    }

    pub fn set_process(queue: usize) {
        let h = if queue == 0 { None } else { super::queue(queue).map(|q| new_handle(&q)) };
        let old = lock(&PROCESS).replace(h);
        if let Some(Some(o)) = old {
            close_handle(o);
        }
    }

    pub fn is_empty(queue: usize, port: usize) -> bool {
        let Some(q) = super::queue(queue) else { return true };
        q.ports.get(port).is_none_or(|p| p.pending.load(Ordering::Relaxed) == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn bump(ctx: usize, canceled: u8) {
        // SAFETY: the test's counter.
        unsafe { (*(ctx as *const AtomicUsize)).fetch_add(if canceled != 0 { 100 } else { 1 }, Ordering::SeqCst) };
    }

    #[test]
    fn manual_queue_runs_on_dispatch_and_delays() {
        let n = AtomicUsize::new(0);
        let mut h = 0usize;
        assert_eq!(api::create(0, 0, &mut h as *mut usize as usize), S_OK);
        assert_eq!(api::submit(h, 0, 0, &n as *const _ as usize, bump as *const () as usize), S_OK);
        assert_eq!(n.load(Ordering::SeqCst), 0);
        assert!(api::dispatch(h, 0, 0));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert!(!api::dispatch(h, 0, 0));
        assert_eq!(api::submit(h, 0, 30, &n as *const _ as usize, bump as *const () as usize), S_OK);
        assert!(!api::is_empty(h, 0));
        assert!(api::dispatch(h, 0, 2000));
        assert_eq!(n.load(Ordering::SeqCst), 2);
        api::close(h);
    }

    #[test]
    fn native_async_completes_and_returns_its_payload() {
        let mut q = 0usize;
        api::create(1, 1, &mut q as *mut usize as usize);
        let mut b = AsyncBlock { queue: q, context: 0, callback: 0, internal: [0; 32] };
        let block = &mut b as *mut AsyncBlock as usize;
        assert_eq!(begin_native(block, 7, S_OK, vec![1, 2, 3, 4, 5, 6, 7, 8]), S_OK);
        assert_eq!(get_status(block, true), S_OK);
        let mut size = 0usize;
        assert_eq!(get_result_size(block, &mut size as *mut usize as usize), S_OK);
        assert_eq!(size, 8);
        let mut out = 0u64;
        assert_eq!(get_result(block, 7, 8, &mut out as *mut u64 as usize, 0), S_OK);
        assert_eq!(out, 0x0807_0605_0403_0201);
    }

    #[test]
    fn failed_native_async_reports_its_error() {
        let mut b = AsyncBlock { queue: 0, context: 0, callback: 0, internal: [0; 32] };
        let block = &mut b as *mut AsyncBlock as usize;
        assert_eq!(begin_native(block, 0, E_ABORT, Vec::new()), S_OK);
        assert_eq!(get_status(block, true), E_ABORT);
    }
}
