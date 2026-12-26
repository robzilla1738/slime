//! Work-stealing and deterministic pin-free resumable task scheduler with structured scopes.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::frame::{EventHook, RuntimeEvent, TaskError, TaskFrame, TaskId, TaskPoll, TaskTrap};
use crate::sync::{DeadlockReport, WaitGraph, WakeFn};

/// Execution policy for a [`TaskPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleMode {
    /// Multi-threaded work-stealing pool with `threads` worker OS threads.
    WorkStealing {
        /// Number of OS worker threads (clamped to `>= 1`).
        threads: usize,
    },
    /// Deterministic single-thread scheduler suitable for `.slimerun` replay and `Sim`.
    Deterministic,
}

/// Boxed resumable step closure executed without holding scheduler locks.
pub type StepFn = Box<dyn FnMut(&mut TaskFrame) -> TaskPoll + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskStatus {
    Ready,
    Running,
    Parked,
    Done,
    Cancelled,
    Trapped,
}

struct TaskEntry {
    scope_id: u64,
    status: TaskStatus,
    woken: bool,
    frame: TaskFrame,
    step: Option<StepFn>,
}

struct ScopeState {
    remaining: usize,
    cancelled: bool,
    first_trap: Option<TaskTrap>,
    tasks: Vec<TaskId>,
}

struct PoolShared {
    next_task_id: AtomicU64,
    next_scope_id: AtomicU64,
    cancel_seq: AtomicU64,
    shutdown: AtomicBool,
    queues: Vec<Mutex<VecDeque<TaskId>>>,
    next_worker: AtomicU64,
    tasks: Mutex<BTreeMap<u64, TaskEntry>>,
    scopes: Mutex<BTreeMap<u64, ScopeState>>,
    notify_gen: AtomicU64,
    waiters: AtomicUsize,
    notify_mu: Mutex<()>,
    notify_cv: Condvar,
    wait_graph: WaitGraph,
    hook: Option<EventHook>,
    deterministic: bool,
}

impl PoolShared {
    fn push_ready(&self, id: TaskId, hint_worker: usize) {
        let idx = hint_worker % self.queues.len();
        {
            let mut q = self.queues[idx].lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(id);
        }
        self.wake_all();
    }

    fn push_yielded(&self, id: TaskId, worker_idx: usize) {
        let qlen = {
            let mut q = self.queues[worker_idx]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            q.push_back(id);
            q.len()
        };
        // Current worker loops right back to pop locally; only bounce notify_gen
        // when extra work is stealable and another worker is parked.
        if qlen > 1 && self.waiters.load(Ordering::Acquire) > 0 {
            self.wake_all();
        }
    }

    fn wake_all(&self) {
        self.notify_gen.fetch_add(1, Ordering::SeqCst);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            let _guard = self.notify_mu.lock().unwrap_or_else(|e| e.into_inner());
            self.notify_cv.notify_all();
        }
    }

    fn wait_for_wake(&self, seen_gen: u64, respect_shutdown: bool) {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let guard = self.notify_mu.lock().unwrap_or_else(|e| e.into_inner());
        let stopped = respect_shutdown && self.shutdown.load(Ordering::Acquire);
        if !stopped && self.notify_gen.load(Ordering::SeqCst) == seen_gen {
            let _ = self
                .notify_cv
                .wait_timeout(guard, std::time::Duration::from_millis(2));
        } else {
            drop(guard);
        }
        self.waiters.fetch_sub(1, Ordering::Release);
    }

    fn pop_task(&self, worker_idx: usize) -> Option<TaskId> {
        {
            let mut local = self.queues[worker_idx]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(id) = local.pop_front() {
                return Some(id);
            }
        }
        // Work stealing: scan siblings and steal from the back of their deque.
        let n = self.queues.len();
        for off in 1..n {
            let victim = (worker_idx + off) % n;
            let mut vq = self.queues[victim].lock().unwrap_or_else(|e| e.into_inner());
            if let Some(id) = vq.pop_back() {
                return Some(id);
            }
        }
        None
    }

    fn enqueue_wake(&self, id: TaskId) {
        let should_push = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = tasks.get_mut(&id.0) else {
                return;
            };
            match entry.status {
                TaskStatus::Parked => {
                    entry.status = TaskStatus::Ready;
                    entry.woken = false;
                    true
                }
                TaskStatus::Running => {
                    entry.woken = true;
                    false
                }
                _ => false,
            }
        };
        if should_push {
            let w = self.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
            self.push_ready(id, w);
        }
    }

    fn cancel_scope(&self, scope_id: u64) {
        let to_wake = {
            let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let Some(scope) = scopes.get_mut(&scope_id) else {
                return;
            };
            scope.cancelled = true;
            scope.tasks.clone()
        };
        let mut ready = Vec::new();
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            for id in to_wake {
                if let Some(entry) = tasks.get_mut(&id.0) {
                    if !matches!(
                        entry.status,
                        TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Trapped
                    ) {
                        entry.frame.cancelled = true;
                        if entry.status == TaskStatus::Parked {
                            entry.status = TaskStatus::Ready;
                            ready.push(id);
                        }
                    }
                }
            }
        }
        for id in ready {
            let w = self.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
            self.push_ready(id, w);
        }
    }

    fn run_one(&self, id: TaskId, worker_idx: usize) -> bool {
        let (scope_id, mut frame, mut step) = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = tasks.get_mut(&id.0) else {
                return false;
            };
            if entry.status != TaskStatus::Ready {
                return false;
            }
            entry.status = TaskStatus::Running;
            entry.woken = false;
            let frame = std::mem::replace(&mut entry.frame, TaskFrame::new(id, 0));
            let step = entry.step.take();
            (entry.scope_id, frame, step)
        };

        let poll = if frame.cancelled {
            frame.run_on_cancel(self.hook.as_ref(), &self.cancel_seq);
            TaskPoll::Cancelled
        } else if let Some(ref mut f) = step {
            f(&mut frame)
        } else {
            TaskPoll::Completed
        };

        match poll {
            TaskPoll::Yielded => {
                let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = tasks.get_mut(&id.0) {
                    frame.cancelled |= entry.frame.cancelled;
                    entry.frame = frame;
                    entry.step = step;
                    entry.status = TaskStatus::Ready;
                }
                drop(tasks);
                self.push_yielded(id, worker_idx);
            }
            TaskPoll::Pending => {
                let re_enqueue = {
                    let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = tasks.get_mut(&id.0) {
                        let cancel_flag = entry.frame.cancelled || frame.cancelled;
                        let woken = entry.woken;
                        entry.woken = false;
                        frame.cancelled = cancel_flag;
                        entry.frame = frame;
                        entry.step = step;
                        if cancel_flag || woken {
                            entry.status = TaskStatus::Ready;
                            true
                        } else {
                            entry.status = TaskStatus::Parked;
                            false
                        }
                    } else {
                        false
                    }
                };
                if re_enqueue {
                    self.push_ready(id, worker_idx);
                }
            }
            TaskPoll::Completed => {
                self.finish_task(scope_id, id, frame, TaskStatus::Done, None);
            }
            TaskPoll::Cancelled => {
                self.finish_task(scope_id, id, frame, TaskStatus::Cancelled, None);
            }
            TaskPoll::Trapped(msg) => {
                frame.run_on_cancel(self.hook.as_ref(), &self.cancel_seq);
                if let Some(h) = &self.hook {
                    h(RuntimeEvent::TaskTrap {
                        task_id: id,
                        message: msg.clone(),
                    });
                }
                let trap = TaskTrap {
                    task_id: id,
                    message: msg,
                };
                self.finish_task(scope_id, id, frame, TaskStatus::Trapped, Some(trap));
                self.cancel_scope(scope_id);
            }
        }
        true
    }

    fn finish_task(
        &self,
        scope_id: u64,
        id: TaskId,
        frame: TaskFrame,
        final_status: TaskStatus,
        trap: Option<TaskTrap>,
    ) {
        self.wait_graph.remove_task(id);
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = tasks.get_mut(&id.0) {
                entry.frame = frame;
                entry.step = None;
                entry.status = final_status;
            }
        }
        {
            let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(scope) = scopes.get_mut(&scope_id) {
                scope.remaining = scope.remaining.saturating_sub(1);
                if let Some(t) = trap {
                    if scope.first_trap.is_none() {
                        scope.first_trap = Some(t);
                    }
                    scope.cancelled = true;
                }
            }
        }
        self.wake_all();
    }
}

/// Handle passed into scope setup or channel construction.
#[derive(Clone)]
pub struct TaskCtx {
    shared: Arc<PoolShared>,
}

impl TaskCtx {
    /// Return a `WakeFn` bound to this task pool for `Chan` / `Lock` construction.
    pub fn waker(&self) -> WakeFn {
        let shared = Arc::clone(&self.shared);
        Arc::new(move |id| shared.enqueue_wake(id))
    }

    /// Return the pool's wait-for graph for deadlock detection.
    pub fn wait_graph(&self) -> WaitGraph {
        self.shared.wait_graph.clone()
    }

    /// Return the pool's optional event recorder hook.
    pub fn hook(&self) -> Option<EventHook> {
        self.shared.hook.clone()
    }
}

/// Pin-free resumable task scheduler pool (work-stealing or deterministic single-thread).
pub struct TaskPool {
    shared: Arc<PoolShared>,
    workers: Vec<JoinHandle<()>>,
}

impl TaskPool {
    /// Create a new task pool using `mode` and an optional T14 event recorder hook.
    pub fn new(mode: ScheduleMode, hook: Option<EventHook>) -> Self {
        let (num_queues, deterministic) = match mode {
            ScheduleMode::WorkStealing { threads } => (threads.max(1), false),
            ScheduleMode::Deterministic => (1, true),
        };
        let queues = (0..num_queues).map(|_| Mutex::new(VecDeque::new())).collect();
        let shared = Arc::new(PoolShared {
            next_task_id: AtomicU64::new(1),
            next_scope_id: AtomicU64::new(1),
            cancel_seq: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            queues,
            next_worker: AtomicU64::new(0),
            tasks: Mutex::new(BTreeMap::new()),
            scopes: Mutex::new(BTreeMap::new()),
            notify_gen: AtomicU64::new(0),
            waiters: AtomicUsize::new(0),
            notify_mu: Mutex::new(()),
            notify_cv: Condvar::new(),
            wait_graph: WaitGraph::new(),
            hook,
            deterministic,
        });

        let mut workers = Vec::new();
        if !deterministic {
            for widx in 0..num_queues {
                let s = Arc::clone(&shared);
                workers.push(std::thread::spawn(move || {
                    while !s.shutdown.load(Ordering::Acquire) {
                        let seen_gen = s.notify_gen.load(Ordering::SeqCst);
                        if let Some(id) = s.pop_task(widx) {
                            let _ = s.run_one(id, widx);
                        } else {
                            s.wait_for_wake(seen_gen, true);
                        }
                    }
                }));
            }
        }
        Self { shared, workers }
    }

    /// Return a clonable context exposing this pool's waker, wait graph, and recorder hook.
    pub fn ctx(&self) -> TaskCtx {
        TaskCtx {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Allocate a fresh structured [`TaskScope`] bound to this pool.
    pub fn scope(&self) -> TaskScope {
        let id = self.shared.next_scope_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            scopes.insert(
                id,
                ScopeState {
                    remaining: 0,
                    cancelled: false,
                    first_trap: None,
                    tasks: Vec::new(),
                },
            );
        }
        TaskScope {
            id,
            shared: Arc::clone(&self.shared),
            joined: false,
        }
    }

    /// Check the wait-for graph for deadlock cycles.
    pub fn detect_deadlock(&self) -> Option<DeadlockReport> {
        self.shared.wait_graph.detect_cycle()
    }

    /// Step exactly one specified runnable task in `Deterministic` replay mode.
    pub fn step_specific(&self, task_id: TaskId) -> bool {
        let removed = {
            let mut q = self.shared.queues[0].lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = q.iter().position(|&id| id == task_id) {
                let _ = q.remove(pos);
                true
            } else {
                false
            }
        };
        if removed {
            self.shared.run_one(task_id, 0)
        } else {
            false
        }
    }

    /// Approximate heap bytes currently held by live task frames and metadata.
    pub fn approx_task_bytes(&self) -> usize {
        let tasks = self.shared.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .values()
            .map(|e| std::mem::size_of::<TaskEntry>() + e.frame.approx_heap_bytes())
            .sum()
    }

    /// Number of currently parked tasks across the pool.
    pub fn parked_count(&self) -> usize {
        let tasks = self.shared.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .values()
            .filter(|e| e.status == TaskStatus::Parked)
            .count()
    }
}

impl Drop for TaskPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.wake_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

/// Structured task scope guaranteeing every spawned child finishes before exit.
pub struct TaskScope {
    id: u64,
    shared: Arc<PoolShared>,
    joined: bool,
}

impl TaskScope {
    /// Allocate a fresh [`TaskId`] and spawn a resumable task inside this scope.
    pub fn spawn(
        &self,
        frame_bytes: usize,
        setup: impl FnOnce(&mut TaskFrame),
        step: StepFn,
    ) -> TaskId {
        let id = TaskId(self.shared.next_task_id.fetch_add(1, Ordering::Relaxed));
        let mut frame = TaskFrame::new(id, frame_bytes);
        setup(&mut frame);
        let sites = frame.call_sites().to_vec();
        if !sites.is_empty() {
            self.shared.wait_graph.set_call_sites(id, sites);
        }
        let cancelled = {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let scope = scopes.entry(self.id).or_insert(ScopeState {
                remaining: 0,
                cancelled: false,
                first_trap: None,
                tasks: Vec::new(),
            });
            scope.remaining += 1;
            scope.tasks.push(id);
            scope.cancelled
        };
        if cancelled {
            frame.cancelled = true;
        }
        {
            let mut tasks = self.shared.tasks.lock().unwrap_or_else(|e| e.into_inner());
            tasks.insert(
                id.0,
                TaskEntry {
                    scope_id: self.id,
                    status: TaskStatus::Ready,
                    woken: false,
                    frame,
                    step: Some(step),
                },
            );
        }
        if let Some(h) = &self.shared.hook {
            h(RuntimeEvent::TaskSpawn { task_id: id });
        }
        let w = self.shared.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
        self.shared.push_ready(id, w);
        id
    }

    /// Cooperatively cancel every unfinished task in this scope.
    pub fn cancel_all(&self) {
        self.shared.cancel_scope(self.id);
    }

    /// Inspect a finished task's final frame bytes.
    pub fn with_frame<R>(&self, id: TaskId, f: impl FnOnce(&TaskFrame) -> R) -> Option<R> {
        let tasks = self.shared.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.get(&id.0).map(|e| f(&e.frame))
    }

    /// Wait until every child task finishes (or detect a deadlock cycle in deterministic mode).
    pub fn join_all(&mut self) -> Result<(), TaskError> {
        self.joined = true;
        if self.shared.deterministic {
            loop {
                let remaining = {
                    let scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
                    scopes.get(&self.id).map_or(0, |s| s.remaining)
                };
                if remaining == 0 {
                    break;
                }
                if let Some(next_id) = self.shared.pop_task(0) {
                    let _ = self.shared.run_one(next_id, 0);
                } else if let Some(report) = self.shared.wait_graph.detect_cycle() {
                    return Err(TaskError::Deadlock(report));
                } else {
                    break;
                }
            }
        } else {
            loop {
                let seen_gen = self.shared.notify_gen.load(Ordering::SeqCst);
                let remaining = {
                    let scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
                    scopes.get(&self.id).map_or(0, |s| s.remaining)
                };
                if remaining == 0 {
                    break;
                }
                self.shared.wait_for_wake(seen_gen, false);
            }
        }

        let trap = {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            scopes.get_mut(&self.id).and_then(|s| s.first_trap.take())
        };
        match trap {
            Some(t) => Err(TaskError::Trapped(t)),
            None => Ok(()),
        }
    }
}

impl Drop for TaskScope {
    fn drop(&mut self) {
        if !self.joined {
            self.cancel_all();
            let _ = self.join_all();
        }
    }
}
