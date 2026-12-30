//! Safe-Rust T12b concurrency runtime backing `AtomicU64`, `AtomicBool`, bounded MPMC
//! `Chan<T>`, fair ticket `Lock<T>`, structured `TaskScope` (`slime-tasks`), and
//! deterministic binary chunk-tree `ParForReduce` (`slime-tasks::par_for_reduce`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use slime_io::IoErrorKind;
use slime_mir::{FuncId, Module, TrapCode, TrapOperandKind};
use slime_tasks::{
    monotonic_now_ns, par_for_reduce, Chan, Lock, RecvState, RecvWaitState, ScheduleMode,
    SendOwnedResult, SendWaitOutcome, SendWaitState, TaskId, TaskPool, TaskPoll, TaskScope,
};
use slime_vm::Value;

#[cfg(unix)]
use crate::net_wait::{WaitHandle, WaitOutcome};

struct WaitNotify {
    mu: Mutex<u64>,
    cv: Condvar,
    net_waiters: Mutex<Vec<TaskId>>,
    #[cfg(unix)]
    blocking_waiters: Mutex<Vec<WaitHandle>>,
    pool_wake: Option<slime_tasks::sync::WakeFn>,
}

impl WaitNotify {
    fn for_pool(pool: &TaskPool) -> (Arc<Self>, slime_tasks::sync::WakeFn) {
        let pool_wake = pool.wake_callback();
        let notify = Arc::new(Self {
            mu: Mutex::new(0),
            cv: Condvar::new(),
            net_waiters: Mutex::new(Vec::new()),
            #[cfg(unix)]
            blocking_waiters: Mutex::new(Vec::new()),
            pool_wake: Some(Arc::clone(&pool_wake)),
        });
        let waiter = Arc::clone(&notify);
        let wake_for_chan = Arc::clone(&pool_wake);
        (notify, Arc::new(move |task| {
            wake_for_chan(task);
            waiter.notify();
        }))
    }

    fn gen(&self) -> u64 {
        *self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        {
            let mut g = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            *g = g.wrapping_add(1);
            self.cv.notify_all();
        }
        if let Some(pool_wake) = &self.pool_wake {
            let waiting = self
                .net_waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for task in waiting {
                pool_wake(task);
            }
        }
        #[cfg(unix)]
        {
            let blocking = self.blocking_waiters.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for wait in blocking {
                wait.wake();
            }
        }
    }

    fn watch_net(&self, task: TaskId) {
        let mut waiting = self.net_waiters.lock().unwrap_or_else(|e| e.into_inner());
        if !waiting.contains(&task) {
            waiting.push(task);
        }
    }

    fn unwatch_net(&self, task: TaskId) {
        self.net_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&id| id != task);
    }

    #[cfg(unix)]
    fn watch_blocking(&self, wait: WaitHandle) {
        self.blocking_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(wait);
    }

    #[cfg(unix)]
    fn unwatch_blocking(&self, id: u64) {
        self.blocking_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|wait| wait.id() != id);
    }

    fn wait_since(&self, seen: u64, timeout: Duration) {
        let g = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        if *g == seen {
            let _ = self.cv.wait_timeout(g, timeout);
        }
    }
}

struct NetWatchGuard {
    notify: Arc<WaitNotify>,
    task: TaskId,
}

impl Drop for NetWatchGuard {
    fn drop(&mut self) {
        self.notify.unwatch_net(self.task);
    }
}

#[cfg(unix)]
struct BlockingNetGuard {
    notify: Arc<WaitNotify>,
    handle: WaitHandle,
}

#[cfg(unix)]
impl BlockingNetGuard {
    fn new(
        poller: &crate::net_wait::NetPoller,
        plan: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
        notify: Arc<WaitNotify>,
    ) -> Self {
        let handle = poller.start_blocking(plan, deadline_ns);
        notify.watch_blocking(handle.clone());
        Self { notify, handle }
    }

    fn wait(&self) -> WaitOutcome {
        self.handle.wait()
    }
}

#[cfg(unix)]
impl Drop for BlockingNetGuard {
    fn drop(&mut self) {
        self.handle.wake();
        self.notify.unwatch_blocking(self.handle.id());
    }
}

type ChanEntry = (Arc<Chan<Vec<u8>>>, Arc<WaitNotify>);
type SharedLock = Arc<Lock<Vec<u8>>>;
type LockEntry = (SharedLock, Arc<WaitNotify>);

use crate::trampoline::{
    call_dispatch, call_dispatch_with_child, snapshot_dispatch_header, with_bytes, with_bytes_mut, with_host_mut,
    write_raw_u32, write_raw_u64, write_raw_u8, AlignedBuf, DispatchHeader, JitContext,
};

use super::JitHostState;

/// A task can follow read-only handles in a borrowed parameter, including
/// nested vectors. Each child receives a copy-on-write view of its parent's
/// buffer metadata; payload bytes are shared, never duplicated unless the
/// parent later mutates a buffer that a child snapshotted.
/// Workers allocate above the parent's IDs and cannot free or mutate them.
pub(super) struct ScopedInputs {
    types: Arc<Vec<slime_mir::Type>>,
    buffers: HashMap<u64, super::Buffer>,
    parent: Option<Arc<ScopedInputs>>,
    next_handle: u64,
}

/// Why one live task is currently parked. Used to name each task and wait in a
/// deadlock report and to distinguish indefinite waits from timed or socket waits.
struct TaskWaitSlot {
    parked: AtomicBool,
    has_timer: AtomicBool,
    has_socket: AtomicBool,
    label: Mutex<String>,
}

impl TaskWaitSlot {
    fn new() -> Self {
        Self {
            parked: AtomicBool::new(false),
            has_timer: AtomicBool::new(false),
            has_socket: AtomicBool::new(false),
            label: Mutex::new(String::new()),
        }
    }

    fn begin(&self, label: &str, has_timer: bool, has_socket: bool) {
        *self.label.lock().unwrap_or_else(|e| e.into_inner()) = label.to_string();
        self.has_timer.store(has_timer, Ordering::Release);
        self.has_socket.store(has_socket, Ordering::Release);
        self.parked.store(true, Ordering::Release);
    }

    fn end(&self) {
        self.parked.store(false, Ordering::Release);
        self.has_timer.store(false, Ordering::Release);
        self.has_socket.store(false, Ordering::Release);
    }

    fn is_indefinite_parked(&self) -> bool {
        self.parked.load(Ordering::Acquire)
            && !self.has_timer.load(Ordering::Acquire)
            && !self.has_socket.load(Ordering::Acquire)
    }

    fn describe(&self) -> String {
        let label = self.label.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if label.is_empty() {
            "an unlabelled wait".to_string()
        } else {
            label
        }
    }
}

#[derive(Default)]
struct ChildResult {
    stdout: String,
    allocs: u64,
    frees: u64,
    drops: u64,
}

impl ChildResult {
    fn add(&mut self, child: &JitHostState) {
        self.stdout.push_str(&child.stdout);
        self.allocs += child.alloc_count;
        self.frees += child.free_count;
        self.drops += child.drop_count;
    }
}

struct ScopeChild {
    discard: Option<FuncId>,
    started: AtomicBool,
    cleanup: Option<FuncId>,
    ctx_arg: u64,
    inputs: Option<Arc<ScopedInputs>>,
    caps: crate::trampoline::ScopedCapsSlot,
    result: Mutex<ChildResult>,
    wait_slot: Arc<TaskWaitSlot>,
    tid: AtomicU64,
    finished: AtomicBool,
}

struct ScopeInner {
    scope: Option<TaskScope>,
    items: Vec<Arc<ScopeChild>>,
    limit: Option<usize>,
    running_limit: Option<usize>,
    running_live: usize,
    live: usize,
    wait_gen: u64,
    waiters: Vec<TaskId>,
    joining: bool,
}

struct ScopeRuntime {
    deadlock: OnceLock<String>,
    id: u64,
    inner: Mutex<ScopeInner>,
    cv: Condvar,
    failed: Arc<AtomicI32>,
    cancel: Arc<dyn Fn() + Send + Sync>,
    wake: Arc<dyn Fn(TaskId) + Send + Sync>,
    types: Arc<Vec<slime_mir::Type>>,
}

impl JitHostState {
    pub(super) fn read_buffer(&self, id: u64) -> Option<&super::Buffer> {
        if let Some(buf) = self.buffers.get(&id) {
            return Some(buf);
        }
        let mut scope = self.parent_inputs.as_deref();
        while let Some(layer) = scope {
            if let Some(buf) = layer.buffers.get(&id) {
                return Some(buf);
            }
            scope = layer.parent.as_deref();
        }
        None
    }

    // Compiled allocation and capability helpers embed indices into the
    // parent session's type pool. Child hosts do not re-intern those IDs.
    pub(super) fn read_type(&self, index: usize) -> Option<&slime_mir::Type> {
        if let Some(ty) = self.type_pool.get(index) {
            return Some(ty);
        }
        let mut scope = self.parent_inputs.as_deref();
        while let Some(layer) = scope {
            if let Some(ty) = layer.types.get(index) {
                return Some(ty);
            }
            scope = layer.parent.as_deref();
        }
        None
    }

    fn inherit_inputs(&mut self, parent: Option<Arc<ScopedInputs>>) {
        if let Some(scope) = &parent {
            self.next_table_handle = scope.next_handle;
        }
        self.parent_inputs = parent;
    }
}

pub(crate) struct JitSyncState {
    next_id: AtomicU64,
    pub(super) release_log: OnceLock<Arc<Mutex<super::collection_trace::ReleaseLog>>>,
    pool: OnceLock<TaskPool>,
    #[cfg(unix)]
    net_poller: OnceLock<Option<crate::net_wait::NetPoller>>,
    atomic_u64s: Mutex<HashMap<u64, Arc<AtomicU64>>>,
    atomic_bools: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    chans: Mutex<HashMap<u64, ChanEntry>>,
    locks: Mutex<HashMap<u64, LockEntry>>,
    scopes: Mutex<HashMap<u64, Arc<ScopeRuntime>>>,
    task_waits: Mutex<HashMap<TaskId, Arc<TaskWaitSlot>>>,
    pub(crate) next_shared_id: AtomicU64,
    pub(crate) shared_cells: Mutex<HashMap<u64, (Arc<AtomicU64>, AlignedBuf)>>,
}

impl JitSyncState {
    pub(crate) fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            release_log: OnceLock::new(),
            pool: OnceLock::new(),
            #[cfg(unix)]
            net_poller: OnceLock::new(),
            atomic_u64s: Mutex::new(HashMap::new()),
            atomic_bools: Mutex::new(HashMap::new()),
            chans: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            scopes: Mutex::new(HashMap::new()),
            task_waits: Mutex::new(HashMap::new()),
            next_shared_id: AtomicU64::new(1),
            shared_cells: Mutex::new(HashMap::new()),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn pool(&self) -> &TaskPool {
        self.pool.get_or_init(|| {
            // Match the native explicit worker setting, keeping the JIT default.
            let threads = std::env::var("SLIME_TASK_WORKERS").ok()
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=4096).contains(n))
                .unwrap_or(4);
            TaskPool::new(ScheduleMode::WorkStealing { threads }, None)
        })
    }

    fn lock_entry(&self, handle: u64) -> Result<LockEntry, TrapCode> {
        self.locks.lock().unwrap_or_else(|e| e.into_inner())
            .get(&handle).cloned().ok_or(TrapCode::StaleHandle)
    }

    fn lock_drop(&self, handle: u64) -> bool {
        self.locks.lock().unwrap_or_else(|e| e.into_inner()).remove(&handle).is_some()
    }

    #[cfg(unix)]
    fn net_poller(&self) -> Option<&crate::net_wait::NetPoller> {
        self.net_poller
            .get_or_init(|| {
                let wake = self.pool().wake_callback();
                crate::net_wait::NetPoller::new(wake)
            })
            .as_ref()
    }
}

impl JitHostState {
    fn task_id(&self) -> TaskId {
        match &self.fiber {
            Some(fiber) => fiber.task_id(),
            None => *self.callback_task_id.get_or_init(|| self.sync.pool().reserve_task_id()),
        }
    }

    fn parking_fiber(&self) -> Option<&crate::trampoline::fiber::FiberHandle> {
        // Match the fiber implementations in `trampoline::fiber::imp`: Windows
        // uses CreateFiberEx/SwitchToFiber, and 64-bit Unix uses the stackful
        // assembly swap. Other hosts keep the cooperative fallback.
        if cfg!(any(
            windows,
            all(unix, any(target_arch = "aarch64", target_arch = "x86_64"))
        )) {
            self.fiber.as_ref()
        } else {
            None
        }
    }

    fn wait_slot_for(&self, tid: TaskId) -> Option<Arc<TaskWaitSlot>> {
        self.sync
            .task_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&tid)
            .cloned()
    }

    fn yield_fiber_wait(&self, label: &str, has_timer: bool, has_socket: bool) {
        let Some(fiber) = self.parking_fiber() else {
            return;
        };
        let slot = self.wait_slot_for(fiber.task_id());
        if let Some(slot) = &slot {
            slot.begin(label, has_timer, has_socket);
        }
        fiber.yield_pending();
        if let Some(slot) = &slot {
            slot.end();
        }
    }

    fn lock_acquire(&self, handle: u64) -> Result<(SharedLock, TaskId), TrapCode> {
        let (lock, notify) = self.sync.lock_entry(handle)?;
        let task = self.task_id();
        if lock.is_owned_by(task) {
            return Err(TrapCode::Panic);
        }
        let fiber = self.parking_fiber();
        let wait_label = format!("Lock.acquire(lock #{handle})");
        loop {
            if self.task_cancelled() || fiber.is_some_and(|f| f.is_cancelled()) {
                return Err(TrapCode::Panic);
            }
            let seen = if fiber.is_some() { 0 } else { notify.gen() };
            if lock.poll_acquire(task) {
                return Ok((lock, task));
            }
            if fiber.is_some() {
                self.yield_fiber_wait(&wait_label, false, false);
            } else {
                notify.wait_since(seen, Duration::from_millis(5));
            }
        }
    }

    fn lock_release(&self, handle: u64) -> Result<(), TrapCode> {
        let (lock, _) = self.sync.lock_entry(handle)?;
        lock.release(self.task_id()).map_err(|_| TrapCode::Panic)
    }

    pub(super) fn task_cancelled(&self) -> bool {
        self.scope_failure.as_ref().is_some_and(|signal| signal.load(Ordering::Acquire) != 0)
    }

    #[cfg(unix)]
    fn network_plan(&mut self, method: &str, args: &[Value]) -> Option<Vec<(u64, i32, u8)>> {
        self.caps_slot
            .call_provider(|caps| caps.net_poll_plan(method, args))
            .flatten()
    }

    #[cfg(unix)]
    fn network_wait_plan(
        &mut self,
        listener: u64,
        streams: &[u64],
    ) -> Option<Vec<(u64, i32, u8)>> {
        self.caps_slot
            .call_provider(|caps| caps.net_wait_poll_plan(listener, streams))
            .flatten()
    }

    #[cfg(unix)]
    fn park_net(
        &mut self,
        plan: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
    ) -> Option<crate::net_wait::WaitOutcome> {
        let Some(fiber) = self.parking_fiber().cloned() else {
            let sync = Arc::clone(&self.sync);
            return sync
                .net_poller()
                .map(|poller| poller.wait_blocking(plan, deadline_ns));
        };
        let sync = Arc::clone(&self.sync);
        let poller = sync.net_poller()?;
        let scope_failure = self.scope_failure.clone();
        let cancelled = || {
            scope_failure
                .as_ref()
                .is_some_and(|signal| signal.load(Ordering::Acquire) != 0)
                || fiber.is_cancelled()
        };
        let yield_fiber = || fiber.yield_pending();
        Some(poller.wait(plan, deadline_ns, fiber.task_id(), cancelled, yield_fiber))
    }

    // Net providers own the sockets (possibly in another process). Probe them
    // without blocking, and release the capability mutex before parking.
    pub(super) fn call_capability(
        &mut self,
        cap: &str,
        method: &str,
        mut args: Vec<Value>,
    ) -> Option<Result<Value, TrapCode>> {
        let deadline_slot = match (self.fiber.as_ref(), cap, method) {
            (Some(_), "Net", "tcplistener_accept" | "tcp_connect") => args.get_mut(1),
            (Some(_), "Net", "tcpstream_read_into" | "tcpstream_write" | "tcpstream_poll_ready") => {
                args.get_mut(2)
            }
            _ => None,
        };
        let Some(Value::U64(slot)) = deadline_slot else {
            return self.caps_slot.call_provider(|caps| caps.call(cap, method, &args));
        };
        let deadline = std::mem::take(slot);
        loop {
            let result = self.caps_slot.call_provider(|caps| caps.call(cap, method, &args));
            let Some(Ok(Value::Enum { variant: 1, ref payload, .. })) = result else {
                return result;
            };
            let retry = payload.first() == Some(&Value::U32(IoErrorKind::WouldBlock as u32))
                || (method == "tcpstream_poll_ready"
                    && payload.first() == Some(&Value::U32(IoErrorKind::TimedOut as u32)));
            if deadline == 0 || !retry {
                return result;
            }

            // Provider clocks can have a different epoch from the worker pool.
            let remaining = if deadline == u64::MAX {
                u64::MAX
            } else {
                let clock = self.caps_slot.call_provider(|caps| caps.call("Clock", "now_ns", &[]));
                let Some(Ok(Value::U64(now))) = clock else {
                    return result;
                };
                if now >= deadline {
                    return Some(Ok(net_error(IoErrorKind::TimedOut)));
                }
                deadline - now
            };
            #[cfg(unix)]
            if let Some(plan) = self.network_plan(method, &args) {
                let host_deadline = monotonic_now_ns().saturating_add(remaining);
                if let Some(outcome) = self.park_net(plan, host_deadline) {
                    match outcome {
                        WaitOutcome::Cancelled => {
                            return Some(Ok(net_error(IoErrorKind::Cancelled)));
                        }
                        WaitOutcome::TimedOut => {
                            return Some(Ok(net_error(IoErrorKind::TimedOut)));
                        }
                        WaitOutcome::Ready(_) | WaitOutcome::Woken => continue,
                    }
                }
            }
            let retry_at = monotonic_now_ns().saturating_add(remaining.min(1_000_000));
            if !self.wait_for_net(retry_at) {
                return Some(Ok(net_error(IoErrorKind::Cancelled)));
            }
        }
    }

    fn wait_for_net(&self, retry_at: u64) -> bool {
        if self.task_cancelled() {
            return false;
        }
        if let Some(fiber) = self.parking_fiber() {
            let tid = fiber.task_id();
            let _alarm = self.sync.pool().wake_at(tid, retry_at);
            self.yield_fiber_wait("Net wait", true, true);
            return !self.task_cancelled() && !fiber.is_cancelled();
        }
        std::thread::sleep(Duration::from_nanos(retry_at.saturating_sub(monotonic_now_ns())));
        !self.task_cancelled()
    }
}

fn yield_slot_wait(
    fiber: &crate::trampoline::fiber::FiberHandle,
    slot: Option<&TaskWaitSlot>,
    label: &str,
    has_timer: bool,
    has_socket: bool,
) {
    if let Some(slot) = slot {
        slot.begin(label, has_timer, has_socket);
    }
    fiber.yield_pending();
    if let Some(slot) = slot {
        slot.end();
    }
}

fn net_error(kind: IoErrorKind) -> Value {
    Value::Enum {
        id: slime_mir::EnumId(0),
        variant: 1,
        payload: vec![Value::U32(kind as u32)],
    }
}

fn spawn_child_host(
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    caps_slot: crate::trampoline::ScopedCapsSlot,
) -> JitHostState {
    let mut child = JitHostState::new_with_verify(module, false).unwrap_or_else(|_| unreachable!());
    child.collection_trace = sync.release_log.get().map(super::CollectionTrace::new);
    child.sync = sync;
    child.caps_slot = caps_slot;
    child
}

pub(super) extern "C" fn rt_atomic_u64_new(ctx: *mut JitContext, init: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        host.sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(AtomicU64::new(init)));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_u64_load(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u64(out, a.load(Ordering::SeqCst)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_u64_store(ctx: *mut JitContext, handle: u64, val: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        a.store(val, Ordering::SeqCst);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_u64_fetch_add(
    ctx: *mut JitContext,
    handle: u64,
    delta: u64,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u64(out, a.fetch_add(delta, Ordering::AcqRel)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_u64_cas(
    ctx: *mut JitContext,
    handle: u64,
    expected: u64,
    new_val: u64,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        let prev = match a.compare_exchange(expected, new_val, Ordering::AcqRel, Ordering::Acquire) {
            Ok(p) | Err(p) => p,
        };
        if write_raw_u64(out, prev) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_u64_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
            .is_none()
        {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_bool_new(ctx: *mut JitContext, init: u32, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        host.sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(AtomicBool::new(init != 0)));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_bool_load(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u8(out, u8::from(a.load(Ordering::SeqCst))) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_bool_store(ctx: *mut JitContext, handle: u64, val: u32) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        a.store(val != 0, Ordering::SeqCst);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_bool_swap(
    ctx: *mut JitContext,
    handle: u64,
    val: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        let prev = a.swap(val != 0, Ordering::AcqRel);
        if write_raw_u8(out, u8::from(prev)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_atomic_bool_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
            .is_none()
        {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_new(ctx: *mut JitContext, cap: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let timers = pool.timer_hooks();
        let ch = Chan::with_runtime_and_timers(
            cap.max(1) as usize,
            "mir_chan",
            wake,
            None,
            None,
            timers,
        );
        let id = host.sync.alloc_id();
        host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (ch, notify));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_new_rendezvous(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let timers = pool.timer_hooks();
        let ch = Chan::rendezvous_with_runtime("mir_chan_rdv", wake, None, None, Some(timers));
        let id = host.sync.alloc_id();
        host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (ch, notify));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_send(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let Some(item) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        let ok = matches!(ch.try_send(item), Ok(true));
        if ok {
            notify.notify();
        }
        if write_raw_u8(out, u8::from(ok)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_try_send_owned(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    rej_ptr: *mut u8,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(item) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        if host.task_cancelled() {
            let n = (elem_sz as usize).min(item.len());
            if n > 0 && with_bytes_mut(rej_ptr, n, |dst| dst.copy_from_slice(&item[..n])).is_none() {
                return TrapCode::Panic as u32;
            }
            return if write_raw_u32(out, (-1i32) as u32) { 0 } else { TrapCode::Panic as u32 };
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let (code, rejected) = match ch.try_send_owned(item) {
            SendOwnedResult::Ok => {
                notify.notify();
                (1i32, None)
            }
            SendOwnedResult::Full(v) => (0i32, Some(v)),
            SendOwnedResult::Closed(v) => (-1i32, Some(v)),
        };
        if let Some(rej) = rejected {
            let n = (elem_sz as usize).min(rej.len());
            if n > 0 && with_bytes_mut(rej_ptr, n, |dst| dst.copy_from_slice(&rej[..n])).is_none() {
                return TrapCode::Panic as u32;
            }
        }
        if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_recv(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        match ch.try_recv() {
            Ok(Some(bytes)) => {
                let n = (elem_sz as usize).min(bytes.len());
                if n > 0 && with_bytes_mut(dst_ptr, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                    return TrapCode::Panic as u32;
                }
                notify.notify();
                if write_raw_u8(out, 1) { 0 } else { TrapCode::Panic as u32 }
            }
            _ => {
                if write_raw_u8(out, 0) { 0 } else { TrapCode::Panic as u32 }
            }
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_try_recv(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let code = match ch.try_recv() {
            Ok(Some(bytes)) => {
                let n = (elem_sz as usize).min(bytes.len());
                if n > 0 && with_bytes_mut(dst_ptr, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                    return TrapCode::Panic as u32;
                }
                notify.notify();
                1u32
            }
            Ok(None) => 0u32,
            Err(_) => (-1i32) as u32,
        };
        if write_raw_u32(out, code) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn poll_stream_ready(ctx: *mut JitContext, stream: u64) -> Result<bool, u32> {
    let poll_res = with_host_mut(ctx, |host| {
        host.caps_slot.call_provider(|caps| {
            caps.call(
                "Net",
                "tcpstream_poll_ready",
                &[
                    slime_vm::Value::U64(stream),
                    slime_vm::Value::U32(1 | 8),
                    slime_vm::Value::U64(0),
                ],
            )
        })
    });
    match poll_res {
        Some(Some(Ok(slime_vm::Value::Enum { variant: 0, payload, .. }))) => Ok(matches!(
            payload.first(),
            Some(slime_vm::Value::U32(ev)) if *ev != 0
        )),
        Some(Some(Ok(slime_vm::Value::Enum { variant: 1, payload, .. }))) => match payload.first() {
            Some(slime_vm::Value::U32(3)) => Err(TrapCode::MissingCapability as u32),
            Some(slime_vm::Value::U32(16)) => Err(TrapCode::StaleHandle as u32),
            _ => Ok(false),
        },
        Some(Some(Err(code))) => Err(code as u32),
        Some(None) | None => Err(TrapCode::MissingCapability as u32),
        _ => Ok(false),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) extern "C" fn rt_net_wait(
    ctx: *mut JitContext,
    listener: u64,
    conns_ref_ptr: *const u8,
    chan_handle: u64,
    deadline_ns: u64,
    out_stream: *mut u8,
    out_ready_ref_ptr: *const u8,
    out_msg: *mut u8,
    elem_sz: u32,
    out_kind: *mut u8,
) -> u32 {
    let mut conns_h = 0u64;
    if with_bytes_mut(conns_ref_ptr as *mut u8, 8, |b| {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(b);
        conns_h = u64::from_le_bytes(arr);
    })
    .is_none()
    {
        return TrapCode::Panic as u32;
    }
    let mut ready_h = 0u64;
    if with_bytes_mut(out_ready_ref_ptr as *mut u8, 8, |b| {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(b);
        ready_h = u64::from_le_bytes(arr);
    })
    .is_none()
    {
        return TrapCode::Panic as u32;
    }
    let Some((entry, stream_handles)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&chan_handle).cloned();
        let mut hs = Vec::new();
        if let Some(buf) = host.read_buffer(conns_h) {
            let bytes = buf.data.as_bytes();
            hs.reserve(buf.len as usize);
            for i in 0..(buf.len as usize) {
                let off = i * 8;
                if off + 8 <= bytes.len() {
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(&bytes[off..off + 8]);
                    hs.push(u64::from_le_bytes(arr));
                }
            }
        }
        (entry, hs)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let has_fiber = with_host_mut(ctx, |host| host.parking_fiber().is_some()).unwrap_or(false);
    let tid = with_host_mut(ctx, |host| host.task_id()).unwrap_or(TaskId(0));
    let _watch = if has_fiber {
        notify.watch_net(tid);
        Some(NetWatchGuard { notify: Arc::clone(&notify), task: tid })
    } else {
        None
    };
    let mut chan_open = true;
    let mut ready_hint: Option<Vec<u64>> = None;
    let mut force_probe = false;
    loop {
        if chan_open {
            match ch.recv_state() {
                RecvState::Item(bytes) => {
                    let n = (elem_sz as usize).min(bytes.len());
                    if n > 0 && with_bytes_mut(out_msg, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                        return TrapCode::Panic as u32;
                    }
                    notify.notify();
                    return if write_raw_u32(out_kind, 2) { 0 } else { TrapCode::Panic as u32 };
                }
                RecvState::Empty => {}
                RecvState::Closed => {
                    chan_open = false;
                }
            }
        }
        if listener != 0 {
            let acc_res = with_host_mut(ctx, |host| {
                host.caps_slot.call_provider(|caps| {
                    caps.call(
                        "Net",
                        "tcplistener_accept",
                        &[slime_vm::Value::U64(listener), slime_vm::Value::U64(0)],
                    )
                })
            });
            match acc_res {
                Some(Some(Ok(slime_vm::Value::Enum { variant: 0, payload, .. }))) => {
                    if let Some(slime_vm::Value::Tuple(items)) = payload.first() {
                        if let Some(slime_vm::Value::U64(sh)) = items.first() {
                            return if write_raw_u64(out_stream, *sh) && write_raw_u32(out_kind, 0) {
                                0
                            } else {
                                TrapCode::Panic as u32
                            };
                        }
                    }
                }
                Some(Some(Ok(slime_vm::Value::Enum { variant: 1, payload, .. }))) => {
                    if let Some(slime_vm::Value::U32(code)) = payload.first() {
                        if *code == 3 {
                            return TrapCode::MissingCapability as u32;
                        }
                        if *code == 16 {
                            return TrapCode::StaleHandle as u32;
                        }
                    }
                }
                Some(Some(Err(code))) => return code as u32,
                Some(None) | None => return TrapCode::MissingCapability as u32,
                _ => {}
            }
        }
        // Other hosts expose no Unix descriptors and use timed provider probes.
        #[cfg(not(unix))]
        let plan: Option<()> = None;
        #[cfg(unix)]
        let plan = if deadline_ns != 0 {
            with_host_mut(ctx, |host| {
                let plan = host.network_wait_plan(listener, &stream_handles)?;
                host.sync.net_poller()?;
                Some(plan)
            })
            .flatten()
        } else {
            None
        };
        if plan.is_none() {
            ready_hint = None;
        }
        let mut ready: Vec<u64> = Vec::new();
        let mut probe_err = None;
        if let Some(tags) = ready_hint.take() {
            for tag in tags {
                if tag == 0 {
                    continue;
                }
                let idx = (tag - 1) as usize;
                if idx >= stream_handles.len() {
                    continue;
                }
                match poll_stream_ready(ctx, stream_handles[idx]) {
                    Ok(true) => ready.push(idx as u64),
                    Ok(false) => {}
                    Err(code) => {
                        probe_err = Some(code);
                        break;
                    }
                }
            }
        } else if force_probe || plan.is_none() || deadline_ns == 0 {
            force_probe = false;
            for (idx, &sh) in stream_handles.iter().enumerate() {
                match poll_stream_ready(ctx, sh) {
                    Ok(true) => ready.push(idx as u64),
                    Ok(false) => {}
                    Err(code) => {
                        probe_err = Some(code);
                        break;
                    }
                }
            }
        }
        if let Some(code) = probe_err {
            return code;
        }
        if !ready.is_empty() {
            let push_rc = with_host_mut(ctx, |host| {
                let module = Arc::clone(&host.module);
                let Some(buf) = host.buffers.get_mut(&ready_h) else {
                    return TrapCode::StaleHandle as u32;
                };
                let mut h_out = [0u8; 12];
                for idx in ready {
                    let b = idx.to_le_bytes();
                    if let Err(code) = buf.push(b.as_ptr(), 8, h_out.as_mut_ptr(), &mut host.shadow, &module) {
                        return code;
                    }
                }
                0
            })
            .unwrap_or(TrapCode::Panic as u32);
            if push_rc != 0 {
                return push_rc;
            }
            return if write_raw_u32(out_kind, 1) { 0 } else { TrapCode::Panic as u32 };
        }
        let now = monotonic_now_ns();
        if deadline_ns == 0 || (plan.is_none() && deadline_ns != u64::MAX && now >= deadline_ns) {
            return if write_raw_u32(out_kind, 3) { 0 } else { TrapCode::Panic as u32 };
        }
        #[cfg(unix)]
        if let Some(plan) = plan {
            if has_fiber {
                let parked = with_host_mut(ctx, |host| host.park_net(plan, deadline_ns));
                if let Some(Some(outcome)) = parked {
                    match outcome {
                        WaitOutcome::Cancelled => return TrapCode::Panic as u32,
                        WaitOutcome::TimedOut => {
                            return if write_raw_u32(out_kind, 3) {
                                0
                            } else {
                                TrapCode::Panic as u32
                            };
                        }
                        WaitOutcome::Ready(tags) => {
                            ready_hint = Some(tags);
                            continue;
                        }
                        WaitOutcome::Woken => continue,
                    }
                }
                force_probe = true;
            } else {
                let guard = with_host_mut(ctx, |host| {
                    let poller = host.sync.net_poller()?;
                    Some(BlockingNetGuard::new(poller, plan, deadline_ns, Arc::clone(&notify)))
                })
                .flatten();
                if let Some(guard) = guard {
                    // Re-check the channel once the guard is registered so a
                    // message sent between the first check and registration
                    // cannot be lost.
                    if chan_open {
                        match ch.recv_state() {
                            RecvState::Item(bytes) => {
                                let n = (elem_sz as usize).min(bytes.len());
                                if n > 0
                                    && with_bytes_mut(out_msg, n, |dst| dst.copy_from_slice(&bytes[..n]))
                                        .is_none()
                                {
                                    return TrapCode::Panic as u32;
                                }
                                notify.notify();
                                return if write_raw_u32(out_kind, 2) { 0 } else { TrapCode::Panic as u32 };
                            }
                            RecvState::Empty => {}
                            RecvState::Closed => {
                                chan_open = false;
                            }
                        }
                    }
                    match guard.wait() {
                        WaitOutcome::Cancelled => return TrapCode::Panic as u32,
                        WaitOutcome::TimedOut => {
                            return if write_raw_u32(out_kind, 3) {
                                0
                            } else {
                                TrapCode::Panic as u32
                            };
                        }
                        WaitOutcome::Ready(tags) => {
                            ready_hint = Some(tags);
                            continue;
                        }
                        WaitOutcome::Woken => continue,
                    }
                }
                force_probe = true;
            }
        }
        let retry_at = deadline_ns.min(now.saturating_add(500_000));
        if with_host_mut(ctx, |host| host.wait_for_net(retry_at)) != Some(true) {
            return TrapCode::Panic as u32;
        }
    }
}

pub(super) extern "C" fn rt_chan_recv_state(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let code = match ch.recv_state() {
            RecvState::Item(bytes) => {
                let n = (elem_sz as usize).min(bytes.len());
                if n > 0 && with_bytes_mut(dst_ptr, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                    return TrapCode::Panic as u32;
                }
                notify.notify();
                1u32
            }
            RecvState::Empty => 0u32,
            RecvState::Closed => (-1i32) as u32,
        };
        if write_raw_u32(out, code) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_recv_wait(
    ctx: *mut JitContext,
    handle: u64,
    deadline_ns: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    let Some((entry, fiber, tid, scope_failure, wait_slot)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        let wait_slot = host.wait_slot_for(tid);
        (entry, fiber, tid, host.scope_failure.clone(), wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
    let wait_label = format!("Chan.recv_wait(chan #{handle})");
    let code = loop {
        let seen = if fiber.is_some() { 0 } else { notify.gen() };
        let now = monotonic_now_ns();
        let cancelled = is_cancelled();
        let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
        match ch.poll_recv_wait(tid, dl, now, cancelled) {
            RecvWaitState::Item(bytes) => {
                let n = (elem_sz as usize).min(bytes.len());
                if n > 0 && with_bytes_mut(dst_ptr, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                    return TrapCode::Panic as u32;
                }
                notify.notify();
                break 1i32;
            }
            RecvWaitState::Closed => break -1i32,
            RecvWaitState::TimedOut => break -2i32,
            RecvWaitState::Cancelled => break -3i32,
            RecvWaitState::Pending => {
                if let Some(ref f) = fiber {
                    yield_slot_wait(f, wait_slot.as_deref(), &wait_label, deadline_ns != u64::MAX, false);
                } else {
                    let rem_ns = deadline_ns.saturating_sub(monotonic_now_ns());
                    notify.wait_since(seen, Duration::from_nanos(rem_ns));
                }
            }
        }
    };
    if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
}

pub(super) extern "C" fn rt_chan_send_wait(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    deadline_ns: u64,
    rej_ptr: *mut u8,
    out: *mut u8,
) -> u32 {
    let Some((entry, fiber, tid, scope_failure, item, wait_slot)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let item = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec());
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        let wait_slot = host.wait_slot_for(tid);
        (entry, fiber, tid, host.scope_failure.clone(), item, wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let Some(item) = item else { return TrapCode::Panic as u32 };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
    let wait_label = format!("Chan.send_wait(chan #{handle})");
    let seen0 = if fiber.is_some() { 0 } else { notify.gen() };
    let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
    let (code, rejected) = match ch.poll_send_wait(tid, item, dl, monotonic_now_ns(), is_cancelled()) {
        SendWaitState::Ok => {
            notify.notify();
            (1i32, None)
        }
        SendWaitState::Closed(v) => (-1i32, Some(v)),
        SendWaitState::TimedOut(v) => (-2i32, Some(v)),
        SendWaitState::Cancelled(v) => (-3i32, Some(v)),
        SendWaitState::Pending => {
            let mut last_seen = seen0;
            loop {
                if is_cancelled() {
                    if let Some(v) = ch.cancel_send_waiter(tid) {
                        break (-3i32, Some(v));
                    }
                    if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                        break match outcome {
                            SendWaitOutcome::Ok => (1i32, None),
                            SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                            SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                            SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                        };
                    }
                }
                if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                    break match outcome {
                        SendWaitOutcome::Ok => (1i32, None),
                        SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                        SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                        SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                    };
                }
                let now = monotonic_now_ns();
                if now >= deadline_ns {
                    ch.expire_waiters(now);
                    if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                        break match outcome {
                            SendWaitOutcome::Ok => (1i32, None),
                            SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                            SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                            SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                        };
                    }
                    continue;
                }
                if let Some(ref f) = fiber {
                    yield_slot_wait(f, wait_slot.as_deref(), &wait_label, deadline_ns != u64::MAX, false);
                } else {
                    let rem_ns = deadline_ns.saturating_sub(now);
                    notify.wait_since(last_seen, Duration::from_nanos(rem_ns));
                    last_seen = notify.gen();
                }
            }
        }
    };
    if let Some(rej) = rejected {
        let n = (elem_sz as usize).min(rej.len());
        if n > 0 && with_bytes_mut(rej_ptr, n, |dst| dst.copy_from_slice(&rej[..n])).is_none() {
            return TrapCode::Panic as u32;
        }
    }
    if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
}

pub(super) extern "C" fn rt_chan_close(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        ch.close(None);
        notify.notify();
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_chan_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let Some((_, notify)) = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).remove(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        notify.notify();
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_lock_new(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(data) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let lock = Lock::new(data, "mir_lock", Some(wake), Some(pool.ctx().wait_graph()), None);
        let id = host.sync.alloc_id();
        host.sync.locks.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (lock, notify));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_lock_acquire(ctx: *mut JitContext, handle: u64) -> u32 {
    match with_host_mut(ctx, |host| host.lock_acquire(handle)) {
        Some(Ok(_)) => 0,
        Some(Err(code)) => code as u32,
        None => TrapCode::Panic as u32,
    }
}

pub(super) extern "C" fn rt_lock_release(ctx: *mut JitContext, handle: u64) -> u32 {
    match with_host_mut(ctx, |host| host.lock_release(handle)) {
        Some(Ok(_)) => 0,
        Some(Err(code)) => code as u32,
        None => TrapCode::Panic as u32,
    }
}

pub(super) extern "C" fn rt_lock_with(
    ctx: *mut JitContext,
    handle: u64,
    callback_fid: u32,
    extra: u64,
    ret_sz: u32,
    out: *mut u8,
) -> u32 {
    let (lock, task) = match with_host_mut(ctx, |host| host.lock_acquire(handle)) {
        Some(Ok(held)) => held,
        Some(Err(code)) => return code as u32,
        None => return TrapCode::Panic as u32,
    };

    // Keep the ticket across suspension, never the Rust mutex protecting
    // the waiter queue. The callback runs in the caller's fiber and host.
    let Ok(mut data) = lock.with_owner(task, std::mem::take) else {
        return TrapCode::Panic as u32;
    };
    let ptr = data.as_mut_ptr() as usize;
    let region = with_host_mut(ctx, |host| {
        host.shadow.register_heap(None, ptr, data.len(), super::RegionKind::HostBuffer, true, true).0
    });
    let mut result = vec![0u8; ret_sz as usize];
    let status = call_dispatch(ctx, callback_fid, &[ptr as u64, extra], &mut result);
    if let Some(id) = region {
        with_host_mut(ctx, |host| host.shadow.retire_heap(id, super::RetireReason::ScopeExit));
    }
    if lock.with_owner(task, |slot| *slot = data).is_err() || lock.release(task).is_err() {
        return TrapCode::Panic as u32;
    }
    if status != 0 {
        return status;
    }
    if !result.is_empty() && with_bytes_mut(out, result.len(), |dst| dst.copy_from_slice(&result)).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}

pub(super) extern "C" fn rt_lock_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if !host.sync.lock_drop(handle) {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_task_scope_new(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        let (task_scope, cancel, wake) = {
            let pool = host.sync.pool();
            let task_scope = pool.scope();
            let cancel = task_scope.cancel_callback();
            let wake = pool.wake_callback();
            (task_scope, cancel, wake)
        };
        let runtime = Arc::new(ScopeRuntime {
            deadlock: OnceLock::new(),
            id,
            inner: Mutex::new(ScopeInner {
                scope: Some(task_scope),
                items: Vec::new(),
                limit: None,
                running_limit: None,
                running_live: 0,
                live: 0,
                wait_gen: 0,
                waiters: Vec::new(),
                joining: false,
            }),
            cv: Condvar::new(),
            failed: Arc::new(AtomicI32::new(0)),
            cancel,
            wake,
            types: Arc::new(host.type_pool.clone()),
        });
        host.sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, runtime);
        host.alloc_count += 1;
        if write_raw_u64(out, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_task_scope_set_limit(ctx: *mut JitContext, scope_id: u64, limit: u64, running: u32) -> u32 {
    if limit == 0 {
        return TrapCode::Panic as u32;
    }
    with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let Some(scope) = scope else {
            return TrapCode::StaleHandle as u32;
        };
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.scope.is_none() || inner.joining {
            return TrapCode::StaleHandle as u32;
        }
        if running != 0 {
            inner.running_limit = Some(limit as usize);
        } else {
            inner.limit = Some(limit as usize);
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn snapshot_scopes(sync: &JitSyncState, current: &Arc<ScopeRuntime>) -> Vec<Arc<ScopeRuntime>> {
    let mut by_id = HashMap::new();
    {
        let scopes = sync.scopes.lock().unwrap_or_else(|e| e.into_inner());
        for (&id, scope) in scopes.iter() {
            by_id.insert(id, Arc::clone(scope));
        }
    }
    by_id.insert(current.id, Arc::clone(current));
    by_id.into_values().collect()
}

fn detect_task_deadlock(
    sync: &JitSyncState,
    current: &Arc<ScopeRuntime>,
    observed_gen: u64,
    extra: &str,
) -> Option<String> {
    // Only the outer driver can know no more children will be admitted.
    // A child may have finished while we inspected the pool. In that case
    // retry admission before inferring anything from the remaining waiters.
    if !sync.pool().all_nonterminal_tasks_parked_except(None) {
        return None;
    }
    let scopes = snapshot_scopes(sync, current);
    if current.inner.lock().unwrap_or_else(|e| e.into_inner()).wait_gen != observed_gen {
        return None;
    }
    let mut lines = Vec::new();
    for scope in scopes {
        let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        for child in &inner.items {
            if child.finished.load(Ordering::Acquire) {
                continue;
            }
            let tid = TaskId(child.tid.load(Ordering::Acquire));
            if !child.wait_slot.is_indefinite_parked() {
                return None;
            }
            lines.push((tid.0, child.wait_slot.describe()));
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort();
    let mut report = String::from(
        "task deadlock: every admitted task is parked with no timer or socket pending",
    );
    for (tid, wait) in lines {
        report.push_str(&format!("\n  task #{tid} waits for {wait}"));
    }
    if !extra.is_empty() {
        report.push_str("\n  ");
        report.push_str(extra);
    }
    Some(report)
}

fn abort_deadlock(sync: &JitSyncState, current: &Arc<ScopeRuntime>, report: &str) {
    let _ = current.deadlock.set(report.to_string());
    for scope in snapshot_scopes(sync, current) {
        let _ = scope.failed.compare_exchange(
            0,
            TrapCode::Panic as i32,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        let cancel = Arc::clone(&scope.cancel);
        let waiters = {
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.wait_gen = inner.wait_gen.wrapping_add(1);
            std::mem::take(&mut inner.waiters)
        };
        cancel();
        scope.cv.notify_all();
        for tid in waiters {
            (scope.wake)(tid);
        }
    }
}

enum RunningPermit {
    Free,
    Acquired,
    Blocked,
}

fn try_acquire_running(scope: &Arc<ScopeRuntime>, tid: TaskId, priority: bool) -> RunningPermit {
    let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
    let Some(limit) = inner.running_limit else {
        return RunningPermit::Free;
    };
    if priority || inner.running_live < limit {
        inner.running_live += 1;
        RunningPermit::Acquired
    } else {
        if !inner.waiters.contains(&tid) {
            inner.waiters.push(tid);
        }
        RunningPermit::Blocked
    }
}

fn release_running(scope: &Arc<ScopeRuntime>) {
    let waiters = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.running_limit.is_none() {
            return;
        }
        inner.running_live = inner.running_live.saturating_sub(1);
        if inner
            .running_limit
            .is_some_and(|limit| inner.running_live < limit)
        {
            std::mem::take(&mut inner.waiters)
        } else {
            Vec::new()
        }
    };
    scope.cv.notify_all();
    for tid in waiters {
        (scope.wake)(tid);
    }
}

fn finish_child(
    scope: &Arc<ScopeRuntime>,
    child: &Arc<ScopeChild>,
    sync: &JitSyncState,
    had_permit: bool,
) {
    if child.finished.swap(true, Ordering::AcqRel) {
        return;
    }
    let tid = TaskId(child.tid.load(Ordering::Acquire));
    if tid.0 != 0 {
        sync.task_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tid);
    }
    let waiters = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if had_permit && inner.running_limit.is_some() {
            inner.running_live = inner.running_live.saturating_sub(1);
        }
        inner.live = inner.live.saturating_sub(1);
        inner.wait_gen = inner.wait_gen.wrapping_add(1);
        std::mem::take(&mut inner.waiters)
    };
    scope.cv.notify_all();
    for tid in waiters {
        (scope.wake)(tid);
    }
}

fn park_scope_tick(
    ctx: *mut JitContext,
    scope: &Arc<ScopeRuntime>,
    fiber_tid: Option<TaskId>,
    label: &str,
    observed_gen: u64,
) {
    match fiber_tid {
        Some(tid) => {
            {
                let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.wait_gen != observed_gen {
                    return;
                }
                inner.waiters.push(tid);
            }
            let _ = with_host_mut(ctx, |host| host.yield_fiber_wait(label, false, false));
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.waiters.retain(|waiting| *waiting != tid);
        }
        None => {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.wait_gen == observed_gen {
                let _ = scope.cv.wait_timeout(inner, Duration::from_millis(5));
            }
        }
    }
}

fn finalize_scope(
    ctx: *mut JitContext,
    hdr: DispatchHeader,
    module: &Arc<Module>,
    sync: &Arc<JitSyncState>,
    items: Vec<Arc<ScopeChild>>,
    failed: i32,
) -> i32 {
    let mut totals = ChildResult::default();
    for item in &items {
        let child = item.result.lock().unwrap_or_else(|e| e.into_inner());
        totals.stdout.push_str(&child.stdout);
        totals.allocs += child.allocs;
        totals.frees += child.frees;
        totals.drops += child.drops;
    }
    for item in items.iter().rev() {
        let cleanup = if item.started.load(Ordering::Acquire) {
            if failed == 0 { continue; }
            item.cleanup
        } else {
            item.discard
        };
        if let Some(cf) = cleanup {
            let mut ret = [0u8; 4];
            let mut child = spawn_child_host(Arc::clone(module), Arc::clone(sync), item.caps.share());
            child.inherit_inputs(item.inputs.clone());
            let _ = call_dispatch_with_child(hdr, &mut child, cf.0, &[item.ctx_arg], &mut ret);
            totals.add(&child);
        }
    }
    let _ = with_host_mut(ctx, |host| {
        host.stdout.push_str(&totals.stdout);
        host.alloc_count += totals.allocs;
        host.free_count += totals.frees;
        host.drop_count += totals.drops;
    });
    failed
}

// The scheduler wakes a cancelled parent. Its lexical child group has a
// different cancellation token and must also drain before the parent returns.
fn cancel_if_parent_stopped(ctx: *mut JitContext, scope: &ScopeRuntime) {
    if scope.failed.load(Ordering::Acquire) != 0 {
        return;
    }
    let stopped = with_host_mut(ctx, |host| {
        host.parking_fiber().is_some_and(|fiber| fiber.is_cancelled())
            || host.scope_failure.as_ref().is_some_and(|rc| rc.load(Ordering::Acquire) != 0)
    });
    if stopped == Some(true)
        && scope.failed.compare_exchange(0, TrapCode::Panic as i32, Ordering::AcqRel, Ordering::Acquire).is_ok()
    {
        (scope.cancel)();
    }
}

#[allow(clippy::too_many_arguments)]
fn close_scope_and_finalize(
    ctx: *mut JitContext,
    hdr: DispatchHeader,
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    scope: Arc<ScopeRuntime>,
    scope_id: u64,
    fiber_tid: Option<TaskId>,
    extra_join: &str,
) -> i32 {
    let mut extra_workers: Vec<std::thread::JoinHandle<()>> = Vec::new();
    let mut last_live = usize::MAX;
    let mut stalled_since = Instant::now();
    loop {
        let (live, wait_gen) = {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.live, inner.wait_gen)
        };
        if live == 0 {
            break;
        }
        if fiber_tid.is_some() {
            cancel_if_parent_stopped(ctx, &scope);
        } else if scope.failed.load(Ordering::Acquire) == 0 {
            if let Some(report) = detect_task_deadlock(&sync, &scope, wait_gen, extra_join) {
                abort_deadlock(&sync, &scope, &report);
                continue;
            }
            if live != last_live {
                last_live = live;
                stalled_since = Instant::now();
            } else if stalled_since.elapsed() >= Duration::from_millis(2) {
                stalled_since = Instant::now();
                let spawned = {
                    let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner
                        .scope
                        .as_ref()
                        .filter(|task_scope| task_scope.has_queued_tasks())
                        .map(|task_scope| task_scope.spawn_scope_worker())
                };
                match spawned {
                    Some(Ok(handle)) => extra_workers.push(handle),
                    Some(Err(_)) => {
                        abort_deadlock(
                            &sync,
                            &scope,
                            "task deadlock: could not start an extra task worker",
                        );
                        continue;
                    }
                    None => {}
                }
            }
        }
        let label = format!("join of scope #{scope_id}");
        park_scope_tick(ctx, &scope, fiber_tid, &label, wait_gen);
    }
    for handle in extra_workers {
        let _ = handle.join();
    }
    let task_scope = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.scope.take()
    };
    if let Some(mut task_scope) = task_scope {
        let _ = task_scope.join_all();
    }
    let removed = sync
        .scopes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&scope_id);
    if removed.is_some() {
        let _ = with_host_mut(ctx, |host| host.free_count += 1);
    }
    let items = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut inner.items)
    };
    let failed = scope.failed.load(Ordering::Acquire);
    let status = finalize_scope(ctx, hdr, &module, &sync, items, failed);
    if let Some(report) = scope.deadlock.get() {
        let _ = with_host_mut(ctx, |host| {
            if host.pending_trap_ops.is_none() {
                host.record_rt_trap_ops(TrapOperandKind::TaskFailure, status as u64, 0, Some(report.clone()));
            }
        });
    }
    status
}

pub(super) extern "C" fn rt_task_spawn(
    ctx: *mut JitContext,
    scope_id: u64,
    task_fid: u32,
    cancel_fid: i32,
    discard_fid: i32,
    ctx_arg: u64,
    out: *mut u8,
) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let Some((scope, module, sync)) = with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        (scope, Arc::clone(&host.module), Arc::clone(&host.sync))
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some(scope) = scope else {
        return TrapCode::StaleHandle as u32;
    };
    let fiber_tid = with_host_mut(ctx, |host| host.parking_fiber().map(|f| f.task_id())).flatten();
    let task_func = FuncId(task_fid);
    let cleanup = (cancel_fid >= 0).then_some(FuncId(cancel_fid as u32));
    loop {
        if fiber_tid.is_some() {
            cancel_if_parent_stopped(ctx, &scope);
        }
        if scope.failed.load(Ordering::Acquire) != 0 {
            return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
        }
        let (live, limit, gone, wait_gen) = {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.live,
                inner.limit,
                inner.scope.is_none() || inner.joining,
                inner.wait_gen,
            )
        };
        if gone {
            return TrapCode::StaleHandle as u32;
        }
        if limit.is_none_or(|lim| live < lim) {
            let (caps, buffers, parent_inputs, next_handle) = match with_host_mut(ctx, |host| {
                let caps = host.caps_slot.share();
                let buffers = host
                    .buffers
                    .iter()
                    .map(|(&id, buf)| (id, buf.share_for_scope()))
                    .collect();
                (caps, buffers, host.parent_inputs.clone(), host.next_table_handle)
            }) {
                Some(v) => v,
                None => return TrapCode::Panic as u32,
            };
            let wait_slot = Arc::new(TaskWaitSlot::new());
            let child = Arc::new(ScopeChild {
                cleanup,
                ctx_arg,
                inputs: Some(Arc::new(ScopedInputs {
                    types: Arc::clone(&scope.types),
                    buffers,
                    parent: parent_inputs,
                    next_handle,
                })),
                caps: caps.share(),
                result: Mutex::default(),
                discard: (discard_fid >= 0).then_some(FuncId(discard_fid as u32)),
                started: AtomicBool::new(false),
                wait_slot,
                tid: AtomicU64::new(0),
                finished: AtomicBool::new(false),
            });
            let scope_failed = Arc::clone(&scope.failed);
            let scope_cancel = Arc::clone(&scope.cancel);
            let scope_rt = Arc::clone(&scope);
            let sync_step = Arc::clone(&sync);
            let module_step = Arc::clone(&module);
            let child_setup = Arc::clone(&child);
            let child_step = Arc::clone(&child);
            let mut fiber: Option<Box<crate::trampoline::fiber::TaskFiber>> = None;
            let mut has_permit = false;
            let mut waiting_permit = false;
            let step = Box::new(move |frame: &mut slime_tasks::TaskFrame| -> TaskPoll {
                if child_step.finished.load(Ordering::Acquire) {
                    return TaskPoll::Completed;
                }
                let canceled = frame.cancelled || scope_failed.load(Ordering::Acquire) != 0;
                if !has_permit {
                    match try_acquire_running(&scope_rt, frame.id, canceled) {
                        RunningPermit::Free => {}
                        RunningPermit::Acquired => has_permit = true,
                        RunningPermit::Blocked => {
                            if !waiting_permit {
                                child_step.wait_slot.begin(
                                    &format!("task running limit in scope #{}", scope_rt.id),
                                    false,
                                    false,
                                );
                                waiting_permit = true;
                            }
                            return TaskPoll::Pending;
                        }
                    }
                }
                if waiting_permit {
                    child_step.wait_slot.end();
                    waiting_permit = false;
                }
                if fiber.is_none() {
                    sync_step
                        .task_waits
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(frame.id, Arc::clone(&child_step.wait_slot));
                    if canceled {
                        finish_child(&scope_rt, &child_step, &sync_step, has_permit);
                        has_permit = false;
                        return TaskPoll::Cancelled;
                    }
                    let mod_f = Arc::clone(&module_step);
                    let sync_f = Arc::clone(&sync_step);
                    let caps_f = child_step.caps.share();
                    let fail_f = Arc::clone(&scope_failed);
                    let cancel_f = Arc::clone(&scope_cancel);
                    let child_f = Arc::clone(&child_step);
                    let inputs_f = child_step.inputs.clone();
                    let created = crate::trampoline::fiber::TaskFiber::new(
                        frame.id,
                        Box::new(move |handle| {
                            let mut ret = [0u8; 4];
                            let mut host = spawn_child_host(mod_f, sync_f, caps_f);
                            host.inherit_inputs(inputs_f.clone());
                            host.scope_failure = Some(Arc::clone(&fail_f));
                            host.fiber = Some(handle);
                            child_f.started.store(true, Ordering::Release);
                            let st = call_dispatch_with_child(
                                hdr,
                                &mut host,
                                task_func.0,
                                &[ctx_arg],
                                &mut ret,
                            );
                            child_f.result.lock().unwrap_or_else(|e| e.into_inner()).add(&host);
                            let rc = if st != 0 { st as i32 } else { i32::from_ne_bytes(ret) };
                            if rc != 0 {
                                let _ = fail_f.compare_exchange(
                                    0,
                                    rc,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                );
                                cancel_f();
                            }
                        }),
                    );
                    let Some(f) = created else {
                        let _ = scope_failed.compare_exchange(
                            0,
                            TrapCode::Panic as i32,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        scope_cancel();
                        finish_child(&scope_rt, &child_step, &sync_step, has_permit);
                        has_permit = false;
                        return TaskPoll::Completed;
                    };
                    fiber = Some(f);
                }
                let Some(fib) = fiber.as_mut() else {
                    return TaskPoll::Completed;
                };
                fib.set_cancelled(frame.cancelled || scope_failed.load(Ordering::Acquire) != 0);
                frame.resumable = true;
                if fib.resume() {
                    finish_child(&scope_rt, &child_step, &sync_step, has_permit);
                    has_permit = false;
                    TaskPoll::Completed
                } else {
                    if has_permit {
                        release_running(&scope_rt);
                        has_permit = false;
                    }
                    TaskPoll::Pending
                }
            });
            let tid = {
                let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.scope.is_none() || inner.joining {
                    return TrapCode::StaleHandle as u32;
                }
                if scope.failed.load(Ordering::Acquire) != 0 {
                    drop(inner);
                    return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
                }
                if inner.limit.is_some_and(|lim| inner.live >= lim) {
                    continue;
                }
                inner.live += 1;
                inner.items.push(Arc::clone(&child));
                let setup_child = Arc::clone(&child_setup);
                inner.scope.as_ref().expect("live scope").spawn(
                    0,
                    move |frame| {
                        frame.resumable = true;
                        setup_child.tid.store(frame.id.0, Ordering::Release);
                    },
                    step,
                )
            };
            return if write_raw_u64(out, tid.0) { 0 } else { TrapCode::Panic as u32 };
        }
        if fiber_tid.is_none() {
            let extra = format!("caller waits for a task slot in scope #{scope_id}");
            if let Some(report) = detect_task_deadlock(&sync, &scope, wait_gen, &extra) {
                abort_deadlock(&sync, &scope, &report);
                // Return a rejected admission so the parent frees the pending
                // capture. The ordinary join drains children and reports it.
                return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
            }
        }
        let label = format!("task slot in scope #{scope_id}");
        park_scope_tick(ctx, &scope, fiber_tid, &label, wait_gen);
    }
}

pub(super) extern "C" fn rt_task_scope_join(ctx: *mut JitContext, scope_id: u64, out: *mut u8) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let Some((scope, module, sync)) = with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let scope = scope.and_then(|scope| {
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.scope.is_none() || inner.joining {
                return None;
            }
            inner.joining = true;
            drop(inner);
            Some(scope)
        });
        (scope, Arc::clone(&host.module), Arc::clone(&host.sync))
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some(scope) = scope else {
        return TrapCode::StaleHandle as u32;
    };
    let fiber_tid = with_host_mut(ctx, |host| host.parking_fiber().map(|f| f.task_id())).flatten();
    let extra = format!("caller waits for join of scope #{scope_id}");
    let trap_rc = close_scope_and_finalize(
        ctx,
        hdr,
        module,
        sync,
        scope,
        scope_id,
        fiber_tid,
        &extra,
    );
    if write_raw_u32(out, trap_rc as u32) {
        0
    } else {
        TrapCode::Panic as u32
    }
}

pub(super) extern "C" fn rt_par_for_reduce(
    ctx: *mut JitContext,
    threads: u64,
    len: u64,
    leaf: u64,
    id_ptr: *const u8,
    elem_sz: u32,
    map_fid: u32,
    merge_fid: u32,
    user_ctx: u64,
    out_ptr: *mut u8,
) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let Some((module, sync)) = with_host_mut(ctx, |host| {
        (Arc::clone(&host.module), Arc::clone(&host.sync))
    }) else {
        return TrapCode::Panic as u32;
    };
    let n = elem_sz as usize;
    let Some(identity) = with_bytes(id_ptr, n, |b| b.to_vec()) else {
        return TrapCode::Panic as u32;
    };
    let trapped = Arc::new(AtomicU64::new(0));
    let res = par_for_reduce(
        threads as usize,
        len as usize,
        leaf as usize,
        identity.clone(),
        |range| {
            let mut acc = identity.clone();
            let acc_ptr = acc.as_mut_ptr() as usize as u64;
            let mut child = spawn_child_host(
                Arc::clone(&module),
                Arc::clone(&sync),
                crate::trampoline::ScopedCapsSlot::default(),
            );
            let mut dummy = [0u8; 8];
            let st = call_dispatch_with_child(
                hdr,
                &mut child,
                map_fid,
                &[range.start as u64, range.end as u64, acc_ptr, user_ctx],
                &mut dummy,
            );
            if st != 0 {
                let _ = trapped.compare_exchange(0, u64::from(st), Ordering::AcqRel, Ordering::Acquire);
            }
            acc
        },
        |mut left, mut right| {
            let mut out = identity.clone();
            let lptr = left.as_mut_ptr() as usize as u64;
            let rptr = right.as_mut_ptr() as usize as u64;
            let optr = out.as_mut_ptr() as usize as u64;
            let mut child = spawn_child_host(
                Arc::clone(&module),
                Arc::clone(&sync),
                crate::trampoline::ScopedCapsSlot::default(),
            );
            let mut dummy = [0u8; 8];
            let st = call_dispatch_with_child(
                hdr,
                &mut child,
                merge_fid,
                &[lptr, rptr, optr, user_ctx],
                &mut dummy,
            );
            if st != 0 {
                let _ = trapped.compare_exchange(0, u64::from(st), Ordering::AcqRel, Ordering::Acquire);
            }
            out
        },
    );
    let tr = trapped.load(Ordering::Acquire);
    if tr != 0 {
        return tr as u32;
    }
    if n > 0 && with_bytes_mut(out_ptr, n, |dst| dst.copy_from_slice(&res[..n])).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_workers_keep_local_handles_and_share_release_order() {
        use crate::layout::CollectionHandle;
        use slime_vm::value::CollectionId::Table;

        let module = Arc::new(Module::new("worker_trace"));
        let mut parent = JitHostState::new(module.clone()).expect("host");
        let ordinary = spawn_child_host(module.clone(), parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
        assert!(ordinary.collection_trace.is_none());

        parent.trace_collections();
        let mut first = spawn_child_host(module.clone(), parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
        let mut second = spawn_child_host(module, parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
        let one = first.collection_trace.as_mut().expect("first worker");
        let two = second.collection_trace.as_mut().expect("second worker");
        let handle = CollectionHandle::Table(1);
        one.create(handle);
        two.create(handle);
        two.release(handle);
        one.release(handle);
        assert_eq!(parent.collection_releases(), Ok((2, vec![Table(2), Table(1)])));

        // An unknown owner in a worker must invalidate the shared transcript.
        one.release(CollectionHandle::Columns(1));
        assert!(parent.collection_releases().is_err());
    }

    #[test]
    fn lock_enforces_owner_and_clears_on_drop() {
        let module = Arc::new(Module::new("owners"));
        let mut host = JitHostState::new(module.clone()).expect("host");
        let mut bytes = [0u8; 8];
        let status = crate::trampoline::with_scoped_host(
            &crate::trampoline::DispatchTable::new(0), &mut host, 1,
            |ctx| rt_lock_new(ctx, [1u8; 8].as_ptr(), 8, bytes.as_mut_ptr()),
        );
        assert_eq!(status, 0);
        let id = u64::from_ne_bytes(bytes);

        assert!(host.lock_acquire(id).is_ok());
        assert!(matches!(host.lock_acquire(id), Err(TrapCode::Panic)));

        let sync = Arc::clone(&host.sync);
        let wrong_owner = std::thread::spawn(move || {
            let other = spawn_child_host(module, sync, Default::default());
            other.lock_release(id)
        }).join().expect("thread join");
        assert_eq!(wrong_owner, Err(TrapCode::Panic));
        assert_eq!(host.lock_release(id), Ok(()));
        assert_eq!(host.lock_release(id), Err(TrapCode::Panic));

        assert!(host.lock_acquire(id).is_ok());
        assert!(host.sync.lock_drop(id));
        assert!(matches!(host.lock_acquire(id), Err(TrapCode::StaleHandle)));
        assert_eq!(host.lock_release(id), Err(TrapCode::StaleHandle));
        assert!(!host.sync.lock_drop(id));
    }
}

#[cfg(all(test, unix, any(target_arch = "aarch64", target_arch = "x86_64")))]
#[path = "net_park_tests.rs"]
mod net_park_tests;
