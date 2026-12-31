//! Work-stealing and deterministic pin-free resumable task scheduler with structured scopes.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::foreign_wake::ForeignWakeHook;
use crate::frame::{
    EventHook, RuntimeEvent, TaskError, TaskFrame, TaskId, TaskPoll, TaskPriority, TaskTrap,
};
use crate::sync::{monotonic_now_ns, DeadlockReport, TimerHooks, WaitGraph, WakeFn};

const FAIR_PRIORITY_BURST: u32 = 16;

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
    /// Deterministic single-thread scheduler using a fixed `seed` to select among ready tasks.
    Seeded {
        /// Reproducible PRNG seed; equal seeds and spawns yield identical run order.
        seed: u64,
    },
}

/// Snapshot of scheduler residency, queue, and memory counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    /// Tasks currently queued and ready to run.
    pub ready: usize,
    /// Tasks currently parked on channels, locks, timers, or external events.
    pub parked: usize,
    /// Tasks currently executing on a worker.
    pub running: usize,
    /// Non-parked live tasks (`ready + running`).
    pub runnable: usize,
    /// Total unfinished tasks (`runnable + parked`).
    pub live: usize,
    /// Reserved heap backing estimate (entry metadata + frame buffers).
    pub reserved_bytes: usize,
    /// Committed bytes currently owned by live task descriptors and frame buffers.
    pub committed_bytes: usize,
    /// Total task polls executed since pool creation.
    pub total_switches: u64,
}

/// Boxed resumable step closure executed without holding scheduler locks.
pub type StepFn = Box<dyn FnMut(&mut TaskFrame) -> TaskPoll + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskStatus {
    Ready,
    Parked,
    Done,
    Cancelled,
    Trapped,
}

const TASK_SHARDS: usize = 32;

struct ReadyTask {
    id: TaskId,
    scope_id: u64,
    priority: TaskPriority,
    cancel_flag: Arc<AtomicBool>,
    frame: TaskFrame,
    step: Option<StepFn>,
}

struct TaskEntry {
    scope_id: u64,
    priority: TaskPriority,
    status: TaskStatus,
    woken: bool,
    cancel_flag: Arc<AtomicBool>,
    frame: Option<TaskFrame>,
    step: Option<StepFn>,
}

#[derive(Default)]
struct WorkerQueues {
    lanes: [VecDeque<ReadyTask>; TaskPriority::COUNT],
    fair_burst: u32,
}

impl WorkerQueues {
    fn total_len(&self) -> usize {
        self.lanes.iter().map(VecDeque::len).sum()
    }

    fn push_back(&mut self, task: ReadyTask) {
        self.lanes[task.priority.index()].push_back(task);
    }

    fn lane_order(&self) -> [TaskPriority; TaskPriority::COUNT] {
        // Every FAIR_PRIORITY_BURST higher-priority steps, check lower lanes first so Low never starves.
        if self.fair_burst >= FAIR_PRIORITY_BURST {
            [TaskPriority::Low, TaskPriority::Normal, TaskPriority::High]
        } else {
            [TaskPriority::High, TaskPriority::Normal, TaskPriority::Low]
        }
    }

    fn note_pop(&mut self, prio: TaskPriority) {
        if prio == TaskPriority::Low || self.fair_burst >= FAIR_PRIORITY_BURST {
            self.fair_burst = 0;
        } else {
            self.fair_burst = self.fair_burst.saturating_add(1);
        }
    }

    fn pop_fair(&mut self) -> Option<ReadyTask> {
        for prio in self.lane_order() {
            if let Some(t) = self.lanes[prio.index()].pop_front() {
                self.note_pop(prio);
                return Some(t);
            }
        }
        self.fair_burst = 0;
        None
    }

    fn pop_steal(&mut self) -> Option<ReadyTask> {
        for lane in &mut self.lanes {
            if let Some(t) = lane.pop_back() {
                return Some(t);
            }
        }
        None
    }

    fn pop_seeded(&mut self, rng: &mut u64) -> Option<ReadyTask> {
        // Pick reproducibly among ready tasks in the chosen lane while enforcing fairness burst.
        let prio = self
            .lane_order()
            .into_iter()
            .find(|&p| !self.lanes[p.index()].is_empty())?;
        self.note_pop(prio);
        let lane = &mut self.lanes[prio.index()];
        let n = lane.len();
        if n == 1 {
            return lane.pop_front();
        }
        let mut x = if *rng == 0 { 0x9e37_79b9_7f4a_7c15 } else { *rng };
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *rng = x;
        let idx = (x.wrapping_mul(0x2545_f491_4f6c_dd1d) as usize) % n;
        lane.remove(idx)
    }

    fn remove_task(&mut self, task_id: TaskId) -> Option<ReadyTask> {
        for lane in &mut self.lanes {
            if let Some(pos) = lane.iter().position(|t| t.id == task_id) {
                return lane.remove(pos);
            }
        }
        None
    }

    fn take_scoped(&mut self, scope_id: u64) -> Option<ReadyTask> {
        for lane in &mut self.lanes {
            if let Some(pos) = lane.iter().position(|t| t.scope_id == scope_id) {
                return lane.remove(pos);
            }
        }
        None
    }

    fn has_scoped(&self, scope_id: u64) -> bool {
        self.lanes
            .iter()
            .any(|lane| lane.iter().any(|t| t.scope_id == scope_id))
    }
}

/// Snapshot of a task's scheduling status for source-level inspection.
///
/// `Runnable` covers both queued and currently executing tasks without adding
/// a shard-lock round-trip to the hot dispatch path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatusSnapshot {
    /// Queued or actively executing on a worker.
    Runnable,
    /// Suspended waiting on a channel, lock, timer, or external event.
    Parked,
    /// Completed normally.
    Done,
    /// Terminated by cooperative cancellation.
    Cancelled,
    /// Terminated with a trap.
    Trapped,
}

/// Read-only inspection view of a single task registered in a [`TaskPool`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSnapshot {
    /// Unique task identifier.
    pub id: TaskId,
    /// Owning structured scope identifier.
    pub scope_id: u64,
    /// Configured priority lane.
    pub priority: TaskPriority,
    /// Current lifecycle state.
    pub status: TaskStatusSnapshot,
    /// True once cooperative cancellation has been requested for this task.
    pub cancelled: bool,
    /// Retained frame byte size (0 if currently executing on a worker).
    pub frame_bytes: usize,
    /// Recorded call-site labels, if available (when parked or completed).
    pub call_sites: Vec<String>,
}

/// Read-only inspection view of a structured [`TaskScope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeSnapshot {
    /// Unique scope identifier.
    pub id: u64,
    /// Parent scope identifier, or `None` for a root scope.
    pub parent_id: Option<u64>,
    /// True once cancellation has been requested for this scope or an ancestor.
    pub cancelled: bool,
    /// True if this scope's deadline expired.
    pub timed_out: bool,
    /// Unfinished direct children still counted against this scope's join.
    pub remaining: usize,
    /// Total direct child tasks spawned into this scope.
    pub task_count: usize,
    /// Live nested child scope identifiers.
    pub child_scopes: Vec<u64>,
    /// Number of direct children that recorded a trap.
    pub trapped_count: usize,
}

struct ScopeState {
    parent_scope: Option<u64>,
    child_scopes: Vec<u64>,
    remaining: usize,
    cancelled: bool,
    cancel_flag: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    deadline_timer: Option<u64>,
    traps: BTreeMap<u64, TaskTrap>,
    tasks: Vec<TaskId>,
}

enum Timer {
    Callback(Arc<dyn Fn(u64) + Send + Sync>),
    Wake(TaskId),
}

/// Keep callback ownership separate from deadline ordering. Cancelling
/// releases the callback immediately, even when it was scheduled far ahead.
/// The heap root is always live, with at most one stale key per live timer.
#[derive(Default)]
struct TimerQueue {
    deadlines: BinaryHeap<Reverse<(u64, u64)>>,
    live: HashMap<u64, Timer>,
}

impl TimerQueue {
    fn next_deadline(&self) -> Option<u64> {
        self.deadlines.peek().map(|&Reverse((deadline, _))| deadline)
    }

    fn insert(&mut self, id: u64, deadline: u64, timer: Timer) -> bool {
        let earlier = self.next_deadline().map_or(true, |next| deadline < next);
        self.live.insert(id, timer);
        self.deadlines.push(Reverse((deadline, id)));
        earlier
    }

    fn cancel(&mut self, id: u64) -> Option<Timer> {
        let timer = self.live.remove(&id)?;
        self.prune();
        Some(timer)
    }

    fn take_due(&mut self, now: u64) -> Vec<Timer> {
        let mut due = Vec::new();
        while let Some(&Reverse((deadline, id))) = self.deadlines.peek() {
            if deadline > now {
                break;
            }
            self.deadlines.pop();
            if let Some(timer) = self.live.remove(&id) {
                due.push(timer);
            }
        }
        self.prune();
        due
    }

    fn prune(&mut self) {
        if self.deadlines.len() == self.live.len() {
            return;
        }
        if self.deadlines.len() - self.live.len() > self.live.len() {
            self.deadlines.retain(|&Reverse((_, id))| self.live.contains_key(&id));
            return;
        }
        while let Some(&Reverse((_, id))) = self.deadlines.peek() {
            if self.live.contains_key(&id) {
                break;
            }
            self.deadlines.pop();
        }
    }
}

struct PoolShared {
    next_task_id: AtomicU64,
    next_scope_id: AtomicU64,
    next_timer_id: AtomicU64,
    cancel_seq: AtomicU64,
    shutdown: AtomicBool,
    queues: Vec<Mutex<WorkerQueues>>,
    queue_lens: Vec<AtomicUsize>,
    next_worker: AtomicU64,
    tasks: Vec<Mutex<HashMap<u64, TaskEntry>>>,
    scopes: Mutex<BTreeMap<u64, ScopeState>>,
    timers: Mutex<TimerQueue>,
    ready_count: AtomicUsize,
    parked_count: AtomicUsize,
    running_count: AtomicUsize,
    live_count: AtomicUsize,
    frame_bytes_live: AtomicUsize,
    total_switches: AtomicU64,
    seeded: bool,
    rng_state: Mutex<Option<u64>>,
    notify_gen: AtomicU64,
    waiters: AtomicUsize,
    idle_workers: AtomicUsize,
    notify_mu: Mutex<()>,
    notify_cv: Condvar,
    wait_graph: WaitGraph,
    hook: Option<EventHook>,
    deterministic: bool,
}

impl PoolShared {
    fn task_shard(&self, id: TaskId) -> &Mutex<HashMap<u64, TaskEntry>> {
        &self.tasks[(id.0 as usize) & (TASK_SHARDS - 1)]
    }

    fn push_ready(&self, task: ReadyTask, hint_worker: usize) {
        let idx = hint_worker % self.queues.len();
        {
            let mut q = self.queues[idx].lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(task);
            self.ready_count.fetch_add(1, Ordering::Relaxed);
            self.queue_lens[idx].store(q.total_len(), Ordering::Release);
        }
        self.wake_all();
    }

    fn push_yielded(&self, task: ReadyTask, worker_idx: usize) {
        let qlen = {
            let mut q = self.queues[worker_idx]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            q.push_back(task);
            self.ready_count.fetch_add(1, Ordering::Relaxed);
            let len = q.total_len();
            self.queue_lens[worker_idx].store(len, Ordering::Release);
            len
        };
        // Current worker loops right back to pop locally; only bounce notify_gen
        // when extra work is stealable and another worker is parked.
        if qlen > 1 && self.idle_workers.load(Ordering::SeqCst) > 0 {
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

    fn register_timer(&self, deadline_ns: u64, timer: Timer) -> u64 {
        let id = self.next_timer_id.fetch_add(1, Ordering::Relaxed);
        let earlier = self.timers.lock().unwrap_or_else(|e| e.into_inner()).insert(id, deadline_ns, timer);
        if earlier {
            self.wake_all();
        }
        id
    }

    fn cancel_timer(&self, id: u64) {
        // A callback may own resources whose destructor re-enters the pool.
        let removed = self.timers.lock().unwrap_or_else(|e| e.into_inner()).cancel(id);
        drop(removed);
    }

    fn fire_expired_timers(&self, now_ns: u64) -> usize {
        let due = self.timers.lock().unwrap_or_else(|e| e.into_inner()).take_due(now_ns);
        let count = due.len();
        for timer in due {
            match timer {
                Timer::Callback(cb) => cb(now_ns),
                Timer::Wake(task) => self.enqueue_wake(task),
            }
        }
        count
    }

    /// Absolute next timer wait, or `None` when no timer is armed. Idle
    /// workers block until explicitly notified instead of polling every 2 ms.
    fn next_wait_duration(&self) -> Option<std::time::Duration> {
        let next_dl = {
            let timers = self.timers.lock().unwrap_or_else(|e| e.into_inner());
            timers.next_deadline()
        }?;
        let now = monotonic_now_ns();
        if next_dl <= now {
            Some(std::time::Duration::ZERO)
        } else {
            Some(std::time::Duration::from_nanos(next_dl - now))
        }
    }

    fn wait_for_wake(&self, seen_gen: u64, is_worker: bool) {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        if is_worker {
            self.idle_workers.fetch_add(1, Ordering::SeqCst);
        }
        let sleep_dur = self.next_wait_duration();
        let guard = self.notify_mu.lock().unwrap_or_else(|e| e.into_inner());
        let stopped = is_worker && self.shutdown.load(Ordering::Acquire);
        if !stopped && self.notify_gen.load(Ordering::SeqCst) == seen_gen {
            match sleep_dur {
                Some(dur) if !dur.is_zero() => {
                    drop(self.notify_cv.wait_timeout(guard, dur));
                }
                Some(_) => drop(guard),
                None => {
                    drop(self.notify_cv.wait(guard));
                }
            }
        } else {
            drop(guard);
        }
        if is_worker {
            self.idle_workers.fetch_sub(1, Ordering::Release);
        }
        self.waiters.fetch_sub(1, Ordering::Release);
    }

    fn take_scoped(&self, scope_id: u64) -> Option<(ReadyTask, usize)> {
        for (index, queue) in self.queues.iter().enumerate() {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = q.take_scoped(scope_id) {
                self.queue_lens[index].store(q.total_len(), Ordering::Release);
                self.ready_count.fetch_sub(1, Ordering::Relaxed);
                return Some((task, index));
            }
        }
        None
    }

    fn pop_local_queue(&self, worker_idx: usize) -> Option<ReadyTask> {
        let mut local = self.queues[worker_idx]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let task = if self.seeded {
            if let Ok(mut rng) = self.rng_state.lock() {
                if let Some(ref mut state) = *rng {
                    local.pop_seeded(state)
                } else {
                    local.pop_fair()
                }
            } else {
                local.pop_fair()
            }
        } else {
            local.pop_fair()
        }?;
        self.queue_lens[worker_idx].store(local.total_len(), Ordering::Release);
        self.ready_count.fetch_sub(1, Ordering::Relaxed);
        Some(task)
    }

    fn pop_task(&self, worker_idx: usize) -> Option<ReadyTask> {
        if let Some(task) = self.pop_local_queue(worker_idx) {
            return Some(task);
        }
        self.steal_task(worker_idx)
    }

    fn steal_task(&self, worker_idx: usize) -> Option<ReadyTask> {
        let n = self.queues.len();
        for off in 1..n {
            let victim = (worker_idx + off) % n;
            let mut vq = self.queues[victim].lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = vq.pop_steal() {
                self.queue_lens[victim].store(vq.total_len(), Ordering::Release);
                self.ready_count.fetch_sub(1, Ordering::Relaxed);
                return Some(task);
            }
        }
        None
    }

    fn enqueue_wake(&self, id: TaskId) {
        let woke = {
            let mut tasks = self.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = tasks.get_mut(&id.0) else {
                return;
            };
            match entry.status {
                TaskStatus::Parked => {
                    entry.status = TaskStatus::Ready;
                    entry.woken = false;
                    self.parked_count.fetch_sub(1, Ordering::Relaxed);
                    let frame = entry.frame.take().unwrap_or_else(|| TaskFrame::new(id, 0));
                    let step = entry.step.take();
                    Some(ReadyTask {
                        id,
                        scope_id: entry.scope_id,
                        priority: entry.priority,
                        cancel_flag: Arc::clone(&entry.cancel_flag),
                        frame,
                        step,
                    })
                }
                TaskStatus::Ready => {
                    entry.woken = true;
                    None
                }
                _ => None,
            }
        };
        if let Some(task) = woke {
            let w = self.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
            self.push_ready(task, w);
        }
    }

    fn cancel_scope(&self, scope_id: u64) {
        let mut to_wake = Vec::new();
        let mut cancel_timers = Vec::new();
        {
            // Walk the entire scope subtree iteratively so deep cancellation trees cannot overflow.
            let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let mut stack = vec![scope_id];
            while let Some(cur_id) = stack.pop() {
                let Some(scope) = scopes.get_mut(&cur_id) else {
                    continue;
                };
                scope.cancelled = true;
                scope.cancel_flag.store(true, Ordering::SeqCst);
                if let Some(tid) = scope.deadline_timer.take() {
                    cancel_timers.push(tid);
                }
                to_wake.extend(scope.tasks.iter().copied());
                stack.extend(scope.child_scopes.iter().copied());
            }
        }
        for tid in cancel_timers {
            self.cancel_timer(tid);
        }
        let mut ready = Vec::new();
        for id in to_wake {
            let mut tasks = self.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = tasks.get_mut(&id.0) {
                if !matches!(
                    entry.status,
                    TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Trapped
                ) {
                    entry.cancel_flag.store(true, Ordering::SeqCst);
                    if let Some(frame) = entry.frame.as_mut() {
                        frame.cancelled = true;
                    }
                    if entry.status == TaskStatus::Parked {
                        entry.status = TaskStatus::Ready;
                        self.parked_count.fetch_sub(1, Ordering::Relaxed);
                        let mut frame = entry.frame.take().unwrap_or_else(|| TaskFrame::new(id, 0));
                        frame.cancelled = true;
                        let step = entry.step.take();
                        ready.push(ReadyTask {
                            id,
                            scope_id: entry.scope_id,
                            priority: entry.priority,
                            cancel_flag: Arc::clone(&entry.cancel_flag),
                            frame,
                            step,
                        });
                    }
                }
            }
        }
        for task in ready {
            let w = self.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
            self.push_ready(task, w);
        }
    }

    fn run_one(&self, task: ReadyTask, worker_idx: usize) -> bool {
        if let Some(yielded) = self.run_one_local(task) {
            self.push_yielded(yielded, worker_idx);
        }
        true
    }

    fn run_one_local(&self, task: ReadyTask) -> Option<ReadyTask> {
        let ReadyTask {
            id,
            scope_id,
            priority,
            cancel_flag,
            mut frame,
            mut step,
        } = task;

        self.running_count.fetch_add(1, Ordering::Relaxed);
        self.total_switches.fetch_add(1, Ordering::Relaxed);
        let poll = if !frame.resumable && (frame.cancelled || cancel_flag.load(Ordering::Acquire)) {
            TaskPoll::Cancelled
        } else if let Some(ref mut f) = step {
            f(&mut frame)
        } else {
            TaskPoll::Completed
        };
        self.running_count.fetch_sub(1, Ordering::Relaxed);

        match poll {
            TaskPoll::Yielded => Some(ReadyTask {
                id,
                scope_id,
                priority,
                cancel_flag,
                frame,
                step,
            }),
            TaskPoll::Pending => {
                let re_enqueue = {
                    let mut tasks = self.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = tasks.get_mut(&id.0) {
                        let cancel_req = cancel_flag.load(Ordering::Acquire) || frame.cancelled;
                        let woken = entry.woken;
                        entry.woken = false;
                        frame.cancelled = cancel_req;
                        if cancel_req || woken {
                            entry.status = TaskStatus::Ready;
                            Some(ReadyTask {
                                id,
                                scope_id,
                                priority,
                                cancel_flag,
                                frame,
                                step,
                            })
                        } else {
                            entry.frame = Some(frame);
                            entry.step = step;
                            entry.status = TaskStatus::Parked;
                            self.parked_count.fetch_add(1, Ordering::Relaxed);
                            None
                        }
                    } else {
                        None
                    }
                };
                re_enqueue
            }
            TaskPoll::Completed => {
                // Release worker captures before publishing completion. In
                // particular, a JIT callback can hold the pool's final Arc
                // if its parent tears the session down just after join.
                drop(step);
                self.finish_task(scope_id, id, frame, TaskStatus::Done, None);
                None
            }
            TaskPoll::Cancelled => {
                frame.cancelled = true;
                frame.run_on_cancel(self.hook.as_ref(), &self.cancel_seq);
                drop(step);
                self.finish_task(scope_id, id, frame, TaskStatus::Cancelled, None);
                None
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
                drop(step);
                self.finish_task(scope_id, id, frame, TaskStatus::Trapped, Some(trap));
                self.cancel_scope(scope_id);
                None
            }
        }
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
        self.live_count.fetch_sub(1, Ordering::Relaxed);
        {
            let mut tasks = self.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = tasks.get_mut(&id.0) {
                entry.frame = Some(frame);
                entry.step = None;
                entry.status = final_status;
            }
        }
        {
            let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(scope) = scopes.get_mut(&scope_id) {
                scope.remaining = scope.remaining.saturating_sub(1);
                if let Some(t) = trap {
                    scope.traps.insert(t.task_id.0, t);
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

    /// Return a safe C-ABI wake hook mapping `rust_bind` async wakes onto this pool.
    /// Captures a `Weak` reference so a forgotten or long-lived hook never pins the pool.
    pub fn foreign_wake_hook(&self) -> ForeignWakeHook {
        let weak = Arc::downgrade(&self.shared);
        ForeignWakeHook::new(Arc::new(move |id| {
            if let Some(shared) = weak.upgrade() {
                shared.enqueue_wake(id);
            }
        }))
    }

    /// Return the pool's wait-for graph for deadlock detection.
    pub fn wait_graph(&self) -> WaitGraph {
        self.shared.wait_graph.clone()
    }

    /// Return the pool's optional event recorder hook.
    pub fn hook(&self) -> Option<EventHook> {
        self.shared.hook.clone()
    }

    /// Return monotonic deadline timer hooks bound to this pool (zero extra OS threads).
    pub fn timer_hooks(&self) -> TimerHooks {
        let reg_shared = Arc::clone(&self.shared);
        let can_shared = Arc::clone(&self.shared);
        TimerHooks {
            register: Arc::new(move |dl, cb| reg_shared.register_timer(dl, Timer::Callback(cb))),
            cancel: Arc::new(move |id| can_shared.cancel_timer(id)),
        }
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
        let (num_queues, deterministic, rng_seed) = match mode {
            ScheduleMode::WorkStealing { threads } => (threads.max(1), false, None),
            ScheduleMode::Deterministic => (1, true, None),
            ScheduleMode::Seeded { seed } => (1, true, Some(seed)),
        };
        let queues = (0..num_queues)
            .map(|_| Mutex::new(WorkerQueues::default()))
            .collect();
        let queue_lens = (0..num_queues).map(|_| AtomicUsize::new(0)).collect();
        let tasks = (0..TASK_SHARDS).map(|_| Mutex::new(HashMap::new())).collect();
        let shared = Arc::new(PoolShared {
            next_task_id: AtomicU64::new(1),
            next_scope_id: AtomicU64::new(1),
            next_timer_id: AtomicU64::new(1),
            cancel_seq: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            queues,
            queue_lens,
            next_worker: AtomicU64::new(0),
            tasks,
            scopes: Mutex::new(BTreeMap::new()),
            timers: Mutex::new(TimerQueue::default()),
            ready_count: AtomicUsize::new(0),
            parked_count: AtomicUsize::new(0),
            running_count: AtomicUsize::new(0),
            live_count: AtomicUsize::new(0),
            frame_bytes_live: AtomicUsize::new(0),
            total_switches: AtomicU64::new(0),
            seeded: rng_seed.is_some(),
            rng_state: Mutex::new(rng_seed),
            notify_gen: AtomicU64::new(0),
            waiters: AtomicUsize::new(0),
            idle_workers: AtomicUsize::new(0),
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
                    let mut local_q: VecDeque<ReadyTask> = VecDeque::new();
                    let mut polls_since_check = 0u32;
                    while !s.shutdown.load(Ordering::Acquire) {
                        if let Some(task) = local_q.pop_front() {
                            if let Some(yielded) = s.run_one_local(task) {
                                local_q.push_back(yielded);
                            }
                            polls_since_check = polls_since_check.wrapping_add(1);
                            // Periodically absorb newly pushed tasks or share load with idle siblings.
                            if (polls_since_check & 255) == 0 {
                                if s.queue_lens[widx].load(Ordering::Relaxed) > 0 {
                                    while let Some(extra) = s.pop_local_queue(widx) {
                                        local_q.push_back(extra);
                                    }
                                }
                                if local_q.len() > 1
                                    && s.idle_workers.load(Ordering::Relaxed) > 0
                                    && s.idle_workers.load(Ordering::SeqCst) > 0
                                {
                                    let share = local_q.len() / 2;
                                    for _ in 0..share {
                                        if let Some(stolen) = local_q.pop_back() {
                                            s.push_ready(stolen, widx);
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(task) = s.pop_task(widx) {
                            if let Some(yielded) = s.run_one_local(task) {
                                local_q.push_back(yielded);
                            }
                            continue;
                        }
                        s.fire_expired_timers(monotonic_now_ns());
                        let seen_gen = s.notify_gen.load(Ordering::SeqCst);
                        if let Some(task) = s.pop_task(widx) {
                            if let Some(yielded) = s.run_one_local(task) {
                                local_q.push_back(yielded);
                            }
                        } else {
                            s.wait_for_wake(seen_gen, true);
                            s.fire_expired_timers(monotonic_now_ns());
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

    /// Reserve a distinct identity for a synchronous caller sharing the
    /// pool's locks and channels. Its wake callback does not enqueue a task.
    pub fn reserve_task_id(&self) -> TaskId {
        TaskId(self.shared.next_task_id.fetch_add(1, Ordering::Relaxed))
    }

    /// Return a waker callback that re-enqueues parked tasks on this pool.
    pub fn wake_callback(&self) -> WakeFn {
        let shared = Arc::clone(&self.shared);
        Arc::new(move |id| shared.enqueue_wake(id))
    }

    /// Return a safe C-ABI wake hook mapping `rust_bind` async wakes onto this pool.
    /// Captures a `Weak` reference so a forgotten or long-lived hook never pins the pool.
    pub fn foreign_wake_hook(&self) -> ForeignWakeHook {
        let weak = Arc::downgrade(&self.shared);
        ForeignWakeHook::new(Arc::new(move |id| {
            if let Some(shared) = weak.upgrade() {
                shared.enqueue_wake(id);
            }
        }))
    }

    /// Schedule a task wake at an absolute monotonic deadline. Keep the guard
    /// across suspension. Dropping it after an early wake cancels the timer.
    #[must_use = "keep the guard until the task resumes"]
    pub fn wake_at(&self, task: TaskId, deadline_ns: u64) -> impl Drop + '_ {
        struct Alarm<'a>(&'a PoolShared, u64);

        impl Drop for Alarm<'_> {
            fn drop(&mut self) {
                self.0.cancel_timer(self.1);
            }
        }

        let id = self.shared.register_timer(deadline_ns, Timer::Wake(task));
        Alarm(&self.shared, id)
    }

    /// Return timer hooks backed by this pool's deadline wheel.
    pub fn timer_hooks(&self) -> TimerHooks {
        let reg = Arc::clone(&self.shared);
        let can = Arc::clone(&self.shared);
        TimerHooks {
            register: Arc::new(move |dl, cb| reg.register_timer(dl, Timer::Callback(cb))),
            cancel: Arc::new(move |id| can.cancel_timer(id)),
        }
    }

    /// Allocate a fresh structured [`TaskScope`] bound to this pool.
    pub fn scope(&self) -> TaskScope {
        Self::create_scope(&self.shared, None)
    }

    /// Allocate a fresh root [`TaskScope`] configured with an absolute monotonic deadline.
    pub fn scope_with_deadline(&self, deadline_ns: u64) -> TaskScope {
        let scope = self.scope();
        scope.set_deadline(deadline_ns);
        scope
    }

    fn create_scope(shared: &Arc<PoolShared>, parent_scope: Option<u64>) -> TaskScope {
        let id = shared.next_scope_id.fetch_add(1, Ordering::Relaxed);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let mut scopes = shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let inherited_cancel = parent_scope
                .and_then(|pid| scopes.get(&pid).map(|p| p.cancelled))
                .unwrap_or(false);
            if inherited_cancel {
                cancel_flag.store(true, Ordering::SeqCst);
            }
            if let Some(pid) = parent_scope {
                if let Some(parent) = scopes.get_mut(&pid) {
                    parent.child_scopes.push(id);
                }
            }
            scopes.insert(
                id,
                ScopeState {
                    parent_scope,
                    child_scopes: Vec::new(),
                    remaining: 0,
                    cancelled: inherited_cancel,
                    cancel_flag: Arc::clone(&cancel_flag),
                    timed_out: Arc::clone(&timed_out),
                    deadline_timer: None,
                    traps: BTreeMap::new(),
                    tasks: Vec::new(),
                },
            );
        }
        TaskScope {
            id,
            shared: Arc::clone(shared),
            cancel_flag,
            timed_out,
            joined: false,
        }
    }

    /// Snapshot all tasks currently registered across every scope in this pool.
    pub fn inspect_tasks(&self) -> Vec<TaskSnapshot> {
        let mut out = Vec::new();
        for shard in &self.shared.tasks {
            let tasks = shard.lock().unwrap_or_else(|e| e.into_inner());
            for (&id, entry) in tasks.iter() {
                let status = match entry.status {
                    TaskStatus::Ready => TaskStatusSnapshot::Runnable,
                    TaskStatus::Parked => TaskStatusSnapshot::Parked,
                    TaskStatus::Done => TaskStatusSnapshot::Done,
                    TaskStatus::Cancelled => TaskStatusSnapshot::Cancelled,
                    TaskStatus::Trapped => TaskStatusSnapshot::Trapped,
                };
                let (frame_bytes, call_sites) = match entry.frame.as_ref() {
                    Some(f) => (f.bytes.len(), f.call_sites().to_vec()),
                    None => (0, Vec::new()),
                };
                out.push(TaskSnapshot {
                    id: TaskId(id),
                    scope_id: entry.scope_id,
                    priority: entry.priority,
                    status,
                    cancelled: entry.cancel_flag.load(Ordering::Acquire),
                    frame_bytes,
                    call_sites,
                });
            }
        }
        out.sort_by_key(|t| t.id.0);
        out
    }

    /// Snapshot a single live scope by ID.
    pub fn inspect_scope(&self, scope_id: u64) -> Option<ScopeSnapshot> {
        let scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.get(&scope_id).map(|s| ScopeSnapshot {
            id: scope_id,
            parent_id: s.parent_scope,
            cancelled: s.cancelled,
            timed_out: s.timed_out.load(Ordering::Acquire),
            remaining: s.remaining,
            task_count: s.tasks.len(),
            child_scopes: s.child_scopes.clone(),
            trapped_count: s.traps.len(),
        })
    }

    /// Snapshot all live scopes in ascending scope ID order.
    pub fn inspect_scopes(&self) -> Vec<ScopeSnapshot> {
        let scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes
            .iter()
            .map(|(&id, s)| ScopeSnapshot {
                id,
                parent_id: s.parent_scope,
                cancelled: s.cancelled,
                timed_out: s.timed_out.load(Ordering::Acquire),
                remaining: s.remaining,
                task_count: s.tasks.len(),
                child_scopes: s.child_scopes.clone(),
                trapped_count: s.traps.len(),
            })
            .collect()
    }

    /// Check the wait-for graph for deadlock cycles.
    pub fn detect_deadlock(&self) -> Option<DeadlockReport> {
        self.shared.wait_graph.detect_cycle()
    }

    /// Fire all registered deadline timers with `deadline_ns <= now_ns` (useful in deterministic mode).
    pub fn fire_expired_timers(&self, now_ns: u64) -> usize {
        self.shared.fire_expired_timers(now_ns)
    }

    /// Step exactly one specified runnable task in `Deterministic` replay mode.
    pub fn step_specific(&self, task_id: TaskId) -> bool {
        let removed = {
            let mut q = self.shared.queues[0].lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = q.remove_task(task_id) {
                self.shared.queue_lens[0].store(q.total_len(), Ordering::Release);
                self.shared.ready_count.fetch_sub(1, Ordering::Relaxed);
                Some(task)
            } else {
                None
            }
        };
        if let Some(task) = removed {
            self.shared.run_one(task, 0)
        } else {
            false
        }
    }

    /// Return a lock-free snapshot of scheduler counters and memory usage.
    pub fn stats(&self) -> PoolStats {
        let ready = self.shared.ready_count.load(Ordering::Relaxed);
        let parked = self.shared.parked_count.load(Ordering::Relaxed);
        let running = self.shared.running_count.load(Ordering::Relaxed);
        let live = self.shared.live_count.load(Ordering::Relaxed);
        let frame_bytes = self.shared.frame_bytes_live.load(Ordering::Relaxed);
        let committed = live
            .saturating_mul(std::mem::size_of::<TaskEntry>())
            .saturating_add(frame_bytes);
        PoolStats {
            ready,
            parked,
            running,
            runnable: ready.saturating_add(running),
            live,
            reserved_bytes: committed,
            committed_bytes: committed,
            total_switches: self.shared.total_switches.load(Ordering::Relaxed),
        }
    }

    /// Approximate heap bytes currently held by live task frames and metadata.
    pub fn approx_task_bytes(&self) -> usize {
        self.shared
            .tasks
            .iter()
            .map(|shard| {
                let tasks = shard.lock().unwrap_or_else(|e| e.into_inner());
                tasks
                    .values()
                    .map(|e| {
                        std::mem::size_of::<TaskEntry>()
                            + e.frame.as_ref().map_or(0, TaskFrame::approx_heap_bytes)
                    })
                    .sum::<usize>()
            })
            .sum()
    }

    /// True when every unfinished task other than `exclude` is parked and at least one is parked.
    pub fn all_nonterminal_tasks_parked_except(&self, exclude: Option<TaskId>) -> bool {
        // Observe all shards at one instant. Otherwise a wake can transfer
        // work from an unvisited shard into one already counted as parked.
        // Take shard locks in index order and release them before inspecting
        // any runtime wait metadata or acquiring a scope lock.
        let snapshot: Vec<_> = self.shared.tasks.iter()
            .map(|shard| shard.lock().unwrap_or_else(|e| e.into_inner()))
            .collect();
        let mut parked = 0usize;
        for tasks in &snapshot {
            for (&id, entry) in tasks.iter() {
                let excluded = exclude.is_some_and(|task| task.0 == id);
                match entry.status {
                    TaskStatus::Parked => {
                        if !excluded {
                            parked += 1;
                        }
                    }
                    TaskStatus::Ready => {
                        if !excluded {
                            return false;
                        }
                    }
                    TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Trapped => {}
                }
            }
        }
        parked > 0
    }

    /// Number of currently parked tasks across the pool.
    pub fn parked_count(&self) -> usize {
        self.shared.parked_count.load(Ordering::Relaxed)
    }
}

impl Drop for TaskPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.wake_all();
        let current = std::thread::current().id();
        for w in self.workers.drain(..) {
            // A callback can itself release the last owner. This worker
            // retains PoolShared until it observes shutdown and exits.
            if w.thread().id() != current {
                let _ = w.join();
            }
        }
    }
}

/// Structured task scope guaranteeing every spawned child finishes before exit.
pub struct TaskScope {
    id: u64,
    shared: Arc<PoolShared>,
    cancel_flag: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    joined: bool,
}

impl TaskScope {
    /// Unique identifier for this structured scope.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Create a nested child scope whose cancellation is linked to this scope.
    ///
    /// Cancelling this scope immediately propagates to every descendant scope
    /// and task before the enclosing join completes.
    pub fn child_scope(&self) -> TaskScope {
        TaskPool::create_scope(&self.shared, Some(self.id))
    }

    /// Shared lock-free cancellation token toggled when this scope or any ancestor cancels.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    /// True once this scope or an ancestor has requested cancellation.
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }

    /// True once this scope's configured deadline expired.
    pub fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Acquire)
    }

    /// Attach or replace an absolute monotonic deadline that cancels this scope subtree on expiry.
    ///
    /// In `Deterministic` / `Seeded` modes, the deadline fires when `fire_expired_timers(now_ns)`
    /// reaches `deadline_ns` (never sleeps or reads wall clock implicitly).
    pub fn set_deadline(&self, deadline_ns: u64) {
        if !self.shared.deterministic && deadline_ns <= monotonic_now_ns() {
            self.timed_out.store(true, Ordering::SeqCst);
            self.shared.cancel_scope(self.id);
            return;
        }
        let shared = Arc::clone(&self.shared);
        let timed_out = Arc::clone(&self.timed_out);
        let id = self.id;
        let timer_id = self.shared.register_timer(
            deadline_ns,
            Timer::Callback(Arc::new(move |_| {
                timed_out.store(true, Ordering::SeqCst);
                shared.cancel_scope(id);
            })),
        );
        let mut stale = None;
        let mut cancel_now = false;
        {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(scope) = scopes.get_mut(&self.id) {
                if scope.cancelled {
                    cancel_now = true;
                } else {
                    stale = scope.deadline_timer.replace(timer_id);
                }
            } else {
                cancel_now = true;
            }
        }
        if cancel_now {
            self.shared.cancel_timer(timer_id);
        }
        if let Some(old) = stale {
            self.shared.cancel_timer(old);
        }
    }

    /// Snapshot this scope's current task counts, children, and cancellation state.
    pub fn snapshot(&self) -> ScopeSnapshot {
        let scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes
            .get(&self.id)
            .map(|s| ScopeSnapshot {
                id: self.id,
                parent_id: s.parent_scope,
                cancelled: s.cancelled,
                timed_out: s.timed_out.load(Ordering::Acquire),
                remaining: s.remaining,
                task_count: s.tasks.len(),
                child_scopes: s.child_scopes.clone(),
                trapped_count: s.traps.len(),
            })
            .unwrap_or(ScopeSnapshot {
                id: self.id,
                parent_id: None,
                cancelled: self.is_cancelled(),
                timed_out: self.timed_out(),
                remaining: 0,
                task_count: 0,
                child_scopes: Vec::new(),
                trapped_count: 0,
            })
    }

    /// Access this scope's pool context for constructing channels, locks, or timers.
    pub fn ctx(&self) -> TaskCtx {
        TaskCtx {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Expose the pool wake callback for channel construction inside composed helpers.
    pub(crate) fn wake_callback(&self) -> WakeFn {
        let shared = Arc::clone(&self.shared);
        Arc::new(move |id| shared.enqueue_wake(id))
    }

    /// True if this scope belongs to a single-thread deterministic/seeded pool.
    pub(crate) fn is_deterministic(&self) -> bool {
        self.shared.deterministic
    }

    /// Drive one ready task in deterministic mode (used by bounded composition helpers).
    pub(crate) fn step_one_deterministic(&self) -> bool {
        if let Some(task) = self.shared.pop_task(0) {
            self.shared.run_one(task, 0)
        } else {
            false
        }
    }

    /// Allocate a fresh [`TaskId`] and spawn a resumable task inside this scope at `Normal` priority.
    pub fn spawn(
        &self,
        frame_bytes: usize,
        setup: impl FnOnce(&mut TaskFrame),
        step: StepFn,
    ) -> TaskId {
        self.spawn_with_priority(frame_bytes, TaskPriority::Normal, setup, step)
    }

    /// Allocate a fresh [`TaskId`] and spawn a resumable task at the given [`TaskPriority`].
    pub fn spawn_with_priority(
        &self,
        frame_bytes: usize,
        priority: TaskPriority,
        setup: impl FnOnce(&mut TaskFrame),
        step: StepFn,
    ) -> TaskId {
        let id = TaskId(self.shared.next_task_id.fetch_add(1, Ordering::Relaxed));
        let mut frame = TaskFrame::new(id, frame_bytes);
        setup(&mut frame);
        let retained_bytes = frame.bytes.len();
        let sites = frame.call_sites().to_vec();
        if !sites.is_empty() {
            self.shared.wait_graph.set_call_sites(id, sites);
        }
        // Install the flag before publishing the id. Concurrent cancellation
        // either sees the entry or sets scope.cancelled before registration.
        let cancel_flag = Arc::new(AtomicBool::new(false));
        {
            let mut tasks = self.shared.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
            tasks.insert(
                id.0,
                TaskEntry {
                    scope_id: self.id,
                    priority,
                    status: TaskStatus::Ready,
                    woken: false,
                    cancel_flag: Arc::clone(&cancel_flag),
                    frame: None,
                    step: None,
                },
            );
        }
        self.shared.live_count.fetch_add(1, Ordering::Relaxed);
        self.shared
            .frame_bytes_live
            .fetch_add(retained_bytes, Ordering::Relaxed);
        {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let scope = scopes.get_mut(&self.id).expect("live task scope");
            scope.remaining += 1;
            scope.tasks.push(id);
            if scope.cancelled {
                cancel_flag.store(true, Ordering::Release);
            }
        }
        if let Some(h) = &self.shared.hook {
            h(RuntimeEvent::TaskSpawn { task_id: id });
        }
        let w = self.shared.next_worker.fetch_add(1, Ordering::Relaxed) as usize;
        self.shared.push_ready(
            ReadyTask {
                id,
                scope_id: self.id,
                priority,
                cancel_flag,
                frame,
                step: Some(step),
            },
            w,
        );
        id
    }

    /// Cooperatively cancel every unfinished task in this scope.
    pub fn cancel_all(&self) {
        self.shared.cancel_scope(self.id);
    }

    /// Return a callback that cancels all tasks in this scope from within a sibling task.
    pub fn cancel_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::clone(&self.shared);
        let id = self.id;
        Arc::new(move || shared.cancel_scope(id))
    }

    /// Inspect a finished task's final frame bytes.
    pub fn with_frame<R>(&self, id: TaskId, f: impl FnOnce(&TaskFrame) -> R) -> Option<R> {
        let tasks = self.shared.task_shard(id).lock().unwrap_or_else(|e| e.into_inner());
        tasks.get(&id.0).and_then(|e| e.frame.as_ref().map(f))
    }

    /// True when at least one ready task of this scope is still queued.
    pub fn has_queued_tasks(&self) -> bool {
        self.shared.queues.iter().any(|queue| {
            queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .has_scoped(self.id)
        })
    }

    /// Start an extra worker confined to this scope. Callers use this when
    /// synchronous children occupy every pool worker and joining would stall.
    pub fn spawn_scope_worker(&self) -> std::io::Result<std::thread::JoinHandle<()>> {
        let shared = Arc::clone(&self.shared);
        let id = self.id;
        std::thread::Builder::new().name("slime-scope".into()).spawn(move || {
            while let Some((task, index)) = shared.take_scoped(id) {
                shared.run_one(task, index);
            }
        })
    }

    /// Join synchronous callbacks which cannot return Pending while waiting
    /// for a sibling. After a stalled interval, lend this scope one extra
    /// worker. It can only claim jobs from this scope, never unrelated work.
    /// Callers must check a cancellation signal in waits and set it in
    /// `on_exhaustion` if the OS cannot supply another stack.
    pub fn join_blocking(&mut self, on_exhaustion: impl FnOnce()) -> Result<(), TaskError> {
        if self.shared.deterministic {
            return self.join_all();
        }
        let shared = &self.shared;
        let id = self.id;
        let remaining = || {
            shared.scopes.lock().unwrap_or_else(|e| e.into_inner())
                .get(&id).map_or(0, |scope| scope.remaining)
        };
        std::thread::scope(|threads| {
            let mut last = remaining();
            let mut since = std::time::Instant::now();
            while last != 0 {
                // Workers can be busy with a steady stream of runnable siblings.
                shared.fire_expired_timers(monotonic_now_ns());
                let seen = shared.notify_gen.load(Ordering::SeqCst);
                if remaining() == last {
                    shared.wait_for_wake(seen, false);
                }
                let now = remaining();
                if now != last {
                    last = now;
                    since = std::time::Instant::now();
                    continue;
                }
                if since.elapsed() < std::time::Duration::from_millis(2) {
                    continue;
                }
                since = std::time::Instant::now();
                let ready = shared.queues.iter().any(|queue| {
                    queue.lock().unwrap_or_else(|e| e.into_inner()).has_scoped(id)
                });
                if !ready { continue; }
                let worker = std::thread::Builder::new().name("slime-scope".into())
                    .spawn_scoped(threads, move || {
                        while let Some((task, index)) = shared.take_scoped(id) {
                            shared.run_one(task, index);
                        }
                    });
                if worker.is_err() {
                    on_exhaustion();
                    shared.cancel_scope(id);
                    // Queued steps are cancelled before dispatch. They can
                    // be drained here even when every worker is occupied.
                    while let Some((task, index)) = shared.take_scoped(id) {
                        shared.run_one(task, index);
                    }
                    break;
                }
            }
        });
        self.join_all()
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
                self.shared.fire_expired_timers(monotonic_now_ns());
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
            scopes.get_mut(&self.id).and_then(|s| {
                let first = s.traps.keys().next().copied()?;
                s.traps.remove(&first)
            })
        };
        match trap {
            Some(t) => Err(TaskError::Trapped(t)),
            None if self.timed_out.load(Ordering::Acquire) => Err(TaskError::TimedOut),
            None => Ok(()),
        }
    }
}

impl Drop for TaskScope {
    fn drop(&mut self) {
        let unfinished = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner())
            .get(&self.id).is_some_and(|scope| scope.remaining != 0);
        if !self.joined || unfinished {
            self.cancel_all();
            let _ = self.join_all();
        }
        // with_frame remains valid until the scope handle is dropped.
        // Release the scope lock before taking any task shard or timer locks.
        let (scope, deadline_timer) = {
            let mut scopes = self.shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
            let removed = scopes.remove(&self.id);
            let timer = removed.as_ref().and_then(|s| s.deadline_timer);
            if let Some(parent_id) = removed.as_ref().and_then(|s| s.parent_scope) {
                if let Some(parent) = scopes.get_mut(&parent_id) {
                    parent.child_scopes.retain(|&cid| cid != self.id);
                }
            }
            (removed, timer)
        };
        if let Some(tid) = deadline_timer {
            self.shared.cancel_timer(tid);
        }
        if let Some(scope) = scope {
            let mut freed_bytes = 0usize;
            for id in scope.tasks {
                let entry = self.shared.task_shard(id).lock().unwrap_or_else(|e| e.into_inner()).remove(&id.0);
                if let Some(e) = entry {
                    if let Some(f) = e.frame {
                        freed_bytes = freed_bytes.saturating_add(f.bytes.len());
                    }
                }
            }
            self.shared
                .frame_bytes_live
                .fetch_sub(freed_bytes, Ordering::Relaxed);
        }
    }
}
