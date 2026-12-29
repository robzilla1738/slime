//! Safe-Rust T12b concurrency runtime backing `AtomicU64`, `AtomicBool`, bounded MPMC
//! `Chan<T>`, fair ticket `Lock<T>`, structured `TaskScope` (`slime-tasks`), and
//! deterministic binary chunk-tree `ParForReduce` (`slime-tasks::par_for_reduce`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use slime_io::IoErrorKind;
use slime_mir::{FuncId, Module, TrapCode};
use slime_tasks::{
    monotonic_now_ns, par_for_reduce, Chan, Lock, RecvState, RecvWaitState, ScheduleMode,
    SendOwnedResult, SendWaitOutcome, SendWaitState, TaskId, TaskPool, TaskPoll,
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
    write_raw_u32, write_raw_u64, write_raw_u8, AlignedBuf, JitContext,
};

use super::JitHostState;

type ScopeItem = (FuncId, Option<FuncId>, u64);

/// A task can follow read-only handles in a borrowed parameter, including
/// nested vectors. Transfer the map once per scope, never the payload bytes.
/// Workers allocate above the parent's IDs and cannot free or mutate them.
pub(super) struct ScopedInputs {
    types: Vec<slime_mir::Type>,
    buffers: HashMap<u64, super::Buffer>,
    parent: Option<Arc<ScopedInputs>>,
    next_handle: u64,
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

/// Shared synchronization table across scoped worker threads spawned inside a `LiveSession`.
struct ScopeState {
    items: Vec<ScopeItem>,
    limit: Option<usize>,
    failed: i32,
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
    scopes: Mutex<HashMap<u64, ScopeState>>,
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
            next_shared_id: AtomicU64::new(1),
            shared_cells: Mutex::new(HashMap::new()),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn pool(&self) -> &TaskPool {
        self.pool
            .get_or_init(|| TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None))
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
        if cfg!(all(unix, any(target_arch = "aarch64", target_arch = "x86_64"))) {
            self.fiber.as_ref()
        } else {
            None
        }
    }

    fn lock_acquire(&self, handle: u64) -> Result<(SharedLock, TaskId), TrapCode> {
        let (lock, notify) = self.sync.lock_entry(handle)?;
        let task = self.task_id();
        if lock.is_owned_by(task) {
            return Err(TrapCode::Panic);
        }
        let fiber = self.parking_fiber();
        loop {
            if self.task_cancelled() || fiber.is_some_and(|f| f.is_cancelled()) {
                return Err(TrapCode::Panic);
            }
            let seen = if fiber.is_some() { 0 } else { notify.gen() };
            if lock.poll_acquire(task) {
                return Ok((lock, task));
            }
            if let Some(fiber) = fiber {
                fiber.yield_pending();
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
            let _alarm = self.sync.pool().wake_at(fiber.task_id(), retry_at);
            fiber.yield_pending();
            return !self.task_cancelled() && !fiber.is_cancelled();
        }
        std::thread::sleep(Duration::from_nanos(retry_at.saturating_sub(monotonic_now_ns())));
        !self.task_cancelled()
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
                if host.sync.net_poller().is_none() {
                    return None;
                }
                host.network_wait_plan(listener, &stream_handles)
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
    let Some((entry, fiber, tid, scope_failure)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        (entry, fiber, tid, host.scope_failure.clone())
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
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
                    f.yield_pending();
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
    let Some((entry, fiber, tid, scope_failure, item)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let item = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec());
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        (entry, fiber, tid, host.scope_failure.clone(), item)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let Some(item) = item else { return TrapCode::Panic as u32 };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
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
                    f.yield_pending();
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
        host.sync.scopes.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id,
            ScopeState { items: Vec::new(), limit: None, failed: 0 },
        );
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(super) extern "C" fn rt_task_scope_set_limit(ctx: *mut JitContext, scope_id: u64, limit: u64) -> u32 {
    if limit == 0 {
        return TrapCode::Panic as u32;
    }
    with_host_mut(ctx, |host| {
        let mut scopes = host.sync.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = scopes.get_mut(&scope_id) else {
            return TrapCode::StaleHandle as u32;
        };
        state.limit = Some(limit as usize);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn run_batch_with_host_inputs(
    ctx: *mut JitContext,
    hdr: crate::trampoline::DispatchHeader,
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    items: &[ScopeItem],
) -> Result<i32, u32> {
    let (inputs, parent_caps) = with_host_mut(ctx, |host| {
        let shared_caps = host.caps_slot.share();
        let inputs = if host.buffers.is_empty() && host.type_pool.is_empty() && host.parent_inputs.is_none() {
            None
        } else {
            Some(Arc::new(ScopedInputs {
                types: std::mem::take(&mut host.type_pool),
                buffers: std::mem::take(&mut host.buffers),
                parent: host.parent_inputs.clone(),
                next_handle: host.next_table_handle,
            }))
        };
        (inputs, shared_caps)
    })
    .unwrap_or_else(|| (None, crate::trampoline::ScopedCapsSlot::default()));
    let trap_rc = run_tasks_on_pool(hdr, module, sync, parent_caps, items, inputs.as_ref(), ctx);
    if let Some(shared) = inputs {
        let Ok(layer) = Arc::try_unwrap(shared) else {
            return Err(TrapCode::Panic as u32);
        };
        with_host_mut(ctx, |host| {
            host.buffers = layer.buffers;
            host.type_pool = layer.types;
        });
    }
    Ok(trap_rc)
}

pub(super) extern "C" fn rt_task_spawn(
    ctx: *mut JitContext,
    scope_id: u64,
    task_fid: u32,
    cancel_fid: i32,
    ctx_arg: u64,
    out: *mut u8,
) -> u32 {
    let prep = with_host_mut(ctx, |host| {
        let mut scopes = host.sync.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = scopes.get_mut(&scope_id) else {
            return Err(TrapCode::StaleHandle as u32);
        };
        if state.failed != 0 {
            return Ok((0u64, None, Arc::clone(&host.module), Arc::clone(&host.sync)));
        }
        let cancel = (cancel_fid >= 0).then_some(FuncId(cancel_fid as u32));
        let tid = state.items.len() as u64 + 1;
        state.items.push((FuncId(task_fid), cancel, ctx_arg));
        let batch = state
            .limit
            .filter(|&lim| state.items.len() >= lim)
            .map(|_| std::mem::take(&mut state.items));
        Ok((tid, batch, Arc::clone(&host.module), Arc::clone(&host.sync)))
    });
    let (tid, batch, module, sync) = match prep {
        Some(Ok(v)) => v,
        Some(Err(rc)) => return rc,
        None => return TrapCode::Panic as u32,
    };
    if let Some(items) = batch {
        let Some(hdr) = snapshot_dispatch_header(ctx) else {
            return TrapCode::Panic as u32;
        };
        match run_batch_with_host_inputs(ctx, hdr, module, sync, &items) {
            Ok(trap_rc) if trap_rc != 0 => {
                let _ = with_host_mut(ctx, |host| {
                    if let Some(state) = host.sync.scopes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&scope_id) {
                        state.failed = trap_rc;
                    }
                });
            }
            Ok(_) => {}
            Err(rc) => return rc,
        }
    }
    if write_raw_u64(out, tid) { 0 } else { TrapCode::Panic as u32 }
}

pub(super) extern "C" fn rt_task_scope_join(ctx: *mut JitContext, scope_id: u64, out: *mut u8) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let (state, module, sync) = match with_host_mut(ctx, |host| {
        let state = host.sync.scopes.lock().unwrap_or_else(|e| e.into_inner()).remove(&scope_id);
        if state.is_some() {
            host.free_count += 1;
        }
        (state, Arc::clone(&host.module), Arc::clone(&host.sync))
    }) {
        Some((Some(state), m, s)) => (state, m, s),
        Some((None, _, _)) => return TrapCode::StaleHandle as u32,
        None => return TrapCode::Panic as u32,
    };
    let trap_rc = if state.failed != 0 {
        state.failed
    } else {
        match run_batch_with_host_inputs(ctx, hdr, module, sync, &state.items) {
            Ok(rc) => rc,
            Err(rc) => return rc,
        }
    };
    if write_raw_u32(out, trap_rc as u32) { 0 } else { TrapCode::Panic as u32 }
}

fn run_tasks_on_pool(
    hdr: crate::trampoline::DispatchHeader,
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    parent_caps: crate::trampoline::ScopedCapsSlot,
    items: &[ScopeItem],
    inputs: Option<&Arc<ScopedInputs>>,
    parent_ctx: *mut JitContext,
) -> i32 {
    if items.is_empty() {
        return 0;
    }
    let pool = sync.pool();
    let mut scope = pool.scope();
    let cancel_scope = scope.cancel_callback();
    let first_trap = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let mut task_outs = Vec::with_capacity(items.len());
    for &(tf, _, ctx_arg) in items {
        let parent_inputs = inputs.cloned();
        let mod_c = Arc::clone(&module);
        let sync_c = Arc::clone(&sync);
        let caps_c = parent_caps.share();
        let trap_c = Arc::clone(&first_trap);
        let cancel_c = Arc::clone(&cancel_scope);
        let out_slot = Arc::new(Mutex::new(String::new()));
        let out_c = Arc::clone(&out_slot);
        task_outs.push(out_slot);
        let mut fiber: Option<Box<crate::trampoline::fiber::TaskFiber>> = None;
        let _ = scope.spawn(0, move |_f| {}, Box::new(move |frame| {
            let fib = match fiber.as_mut() {
                Some(f) => f,
                None => {
                    let inputs = parent_inputs.clone();
                    let mod_f = Arc::clone(&mod_c);
                    let sync_f = Arc::clone(&sync_c);
                    let caps_f = caps_c.share();
                    let trap_f = Arc::clone(&trap_c);
                    let cancel_f = Arc::clone(&cancel_c);
                    let out_f = Arc::clone(&out_c);
                    let created = crate::trampoline::fiber::TaskFiber::new(frame.id, Box::new(move |handle| {
                        let mut ret = [0u8; 4];
                        let mut child = spawn_child_host(mod_f, sync_f, caps_f);
                        child.inherit_inputs(inputs);
                        child.scope_failure = Some(Arc::clone(&trap_f));
                        child.fiber = Some(handle);
                        let st = call_dispatch_with_child(hdr, &mut child, tf.0, &[ctx_arg], &mut ret);
                        if !child.stdout.is_empty() {
                            out_f.lock().unwrap_or_else(|e| e.into_inner()).push_str(&child.stdout);
                        }
                        let rc = if st != 0 {
                            st as i32
                        } else {
                            i32::from_ne_bytes(ret)
                        };
                        if rc != 0 {
                            let _ = trap_f.compare_exchange(0, rc, Ordering::AcqRel, Ordering::Acquire);
                            cancel_f();
                        }
                    }));
                    let Some(f) = created else {
                        let _ = trap_c.compare_exchange(0, TrapCode::Panic as i32, Ordering::AcqRel, Ordering::Acquire);
                        cancel_c();
                        return TaskPoll::Completed;
                    };
                    fiber = Some(f);
                    match fiber.as_mut() {
                        Some(f) => f,
                        None => return TaskPoll::Completed,
                    }
                }
            };
            fib.set_cancelled(frame.cancelled);
            frame.resumable = true;
            if fib.resume() {
                frame.resumable = false;
                TaskPoll::Completed
            } else {
                TaskPoll::Pending
            }
        }));
    }
    let fail = || {
        let _ = first_trap.compare_exchange(0, TrapCode::Panic as i32, Ordering::AcqRel, Ordering::Acquire);
    };
    if scope.join_blocking(fail).is_err() { fail(); }
    let trap_rc = first_trap.load(Ordering::Acquire);
    let mut captured = String::new();
    for out_slot in task_outs {
        let chunk = out_slot.lock().unwrap_or_else(|e| e.into_inner());
        captured.push_str(&chunk);
    }
    if trap_rc != 0 {
        for &(_, cleanup, ctx_arg) in items.iter().rev() {
            let Some(cf) = cleanup else { continue };
            let mut ret = [0u8; 4];
            let mut child = spawn_child_host(Arc::clone(&module), Arc::clone(&sync), parent_caps.share());
            child.inherit_inputs(inputs.cloned());
            let _ = call_dispatch_with_child(hdr, &mut child, cf.0, &[ctx_arg], &mut ret);
            captured.push_str(&child.stdout);
        }
    }
    if !captured.is_empty() {
        let _ = with_host_mut(parent_ctx, |host| {
            host.stdout.push_str(&captured);
        });
    }
    trap_rc
}

#[allow(clippy::too_many_arguments)]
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
