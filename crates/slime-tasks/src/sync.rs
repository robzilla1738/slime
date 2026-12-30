//! Bounded and rendezvous (zero-capacity) MPMC `Chan<T>`, fair ticket `Lock<T>`,
//! and wait-for-graph deadlock detector.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::frame::{EventHook, RuntimeEvent, TaskError, TaskId};

static NEXT_SYNC_ID: AtomicU64 = AtomicU64::new(1);

/// Process-wide monotonic clock in nanoseconds (`monotonic_abs_ns`), shared with `slime-io::OsClock`.
pub fn monotonic_now_ns() -> u64 {
    slime_io::monotonic_now_ns()
}

/// Unique identifier for a synchronization primitive (`Chan` or `Lock`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SyncId(pub u64);

impl SyncId {
    /// Allocate a globally unique resource identifier.
    pub fn next() -> Self {
        Self(NEXT_SYNC_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Result of nonblocking atomic `Chan<T>.recv_state()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecvState<T> {
    /// Oldest buffered (or rendezvous) item consumed by the caller.
    Item(T),
    /// Channel is open and currently empty.
    Empty,
    /// Channel is closed and all buffered items have been drained.
    Closed,
}

/// Result of nonblocking `Chan<T>.try_send_owned(value)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendOwnedResult<T> {
    /// Value was accepted into the buffer or handed directly to a waiting receiver.
    Ok,
    /// Channel was full (or zero-capacity with no waiting receiver); ownership returned.
    Full(T),
    /// Channel was closed; ownership returned.
    Closed(T),
}

/// Final outcome of a parked `Chan<T>.send_wait(value, deadline_ns)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendWaitOutcome<T> {
    /// Value was accepted exactly once.
    Ok,
    /// Channel closed before acceptance; original ownership returned.
    Closed(T),
    /// Monotonic deadline expired before acceptance; original ownership returned.
    TimedOut(T),
    /// Sender was cancelled before acceptance; original ownership returned.
    Cancelled(T),
}

/// Cooperative poll result of `Chan<T>.poll_send_wait(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendWaitState<T> {
    /// Value was accepted immediately (queued or rendezvous handoff).
    Ok,
    /// Task parked without holding a worker thread; wake will deliver `SendWaitOutcome<T>`.
    Pending,
    /// Channel was closed; ownership returned immediately.
    Closed(T),
    /// Deadline had already expired; ownership returned immediately.
    TimedOut(T),
    /// Task was already cancelled; ownership returned immediately.
    Cancelled(T),
}

/// Cooperative poll result of `Chan<T>.poll_recv_wait(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecvWaitState<T> {
    /// Value delivered to the caller.
    Item(T),
    /// Task parked without holding a worker thread.
    Pending,
    /// Channel is closed and completely drained.
    Closed,
    /// Monotonic deadline expired while open and empty.
    TimedOut,
    /// Task was cancelled before receiving a value.
    Cancelled,
}

/// Observability counters for contention, memory, and waiter-bound verification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct ChanStats {
    pub len: usize,
    pub cap: usize,
    pub closed: bool,
    pub send_waiters: usize,
    pub recv_waiters: usize,
    pub send_outcomes: usize,
    pub recv_handoffs: usize,
    pub peak_len: usize,
    pub peak_send_waiters: usize,
    pub peak_recv_waiters: usize,
    pub sent_total: u64,
    pub recv_total: u64,
    pub rejected_full_total: u64,
    pub rejected_closed_total: u64,
}

/// Timer registration callback invoked by `Chan` when parking with a monotonic deadline.
pub type TimerRegisterFn = Arc<dyn Fn(u64, Arc<dyn Fn(u64) + Send + Sync>) -> u64 + Send + Sync>;
/// Timer cancellation callback invoked when a parked waiter resolves before its deadline.
pub type TimerCancelFn = Arc<dyn Fn(u64) + Send + Sync>;

/// Generation-counted condition variable shared by multi-channel `select` waiters.
#[derive(Default)]
pub struct SelectNotify {
    gen: Mutex<u64>,
    cv: Condvar,
}

impl SelectNotify {
    /// Allocate a fresh notification handle.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Read the current generation before probing channels so concurrent wakes are never lost.
    pub fn version(&self) -> u64 {
        *self.gen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Bump the generation and wake all waiters attached to this handle.
    pub fn notify(&self) {
        let mut g = self.gen.lock().unwrap_or_else(|e| e.into_inner());
        *g = g.wrapping_add(1);
        self.cv.notify_all();
    }

    /// Block until generation advances past `seen` or `deadline_ns` expires.
    /// Returns `true` when the deadline was reached.
    pub fn wait_since(&self, seen: u64, deadline_ns: Option<u64>) -> bool {
        let g = self.gen.lock().unwrap_or_else(|e| e.into_inner());
        if *g != seen {
            return false;
        }
        match deadline_ns {
            None => {
                drop(self.cv.wait(g));
                false
            }
            Some(dl) => {
                let now = monotonic_now_ns();
                if now >= dl {
                    return true;
                }
                let dur = std::time::Duration::from_nanos(dl - now);
                let (_g, res) = self.cv.wait_timeout(g, dur).unwrap_or_else(|e| e.into_inner());
                res.timed_out()
            }
        }
    }
}

/// Optional deadline timer hooks bound to a [`crate::TaskPool`].
#[derive(Clone)]
#[allow(missing_docs)]
pub struct TimerHooks {
    pub register: TimerRegisterFn,
    pub cancel: TimerCancelFn,
}

/// One edge in a detected wait-for deadlock cycle.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct DeadlockEdge {
    pub task_id: TaskId,
    pub resource_id: SyncId,
    pub resource_label: String,
    pub holder_id: TaskId,
    pub task_call_sites: Vec<String>,
    pub holder_call_sites: Vec<String>,
}

/// Structured report describing a wait-for cycle discovered by [`WaitGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct DeadlockReport {
    pub cycle: Vec<DeadlockEdge>,
    pub summary: String,
}

/// Cleanup hook invoked when a parked task finishes or cancels before acquiring a resource.
pub type WaiterCleanupFn = Arc<dyn Fn(TaskId) + Send + Sync>;

#[derive(Default)]
struct WaitGraphState {
    waiting: BTreeMap<TaskId, (SyncId, String)>,
    holders: BTreeMap<SyncId, BTreeSet<TaskId>>,
    sites: BTreeMap<TaskId, Vec<String>>,
    cleanups: BTreeMap<TaskId, Vec<(SyncId, WaiterCleanupFn)>>,
}

/// Shared wait-for graph for deterministic dev/test deadlock cycle detection.
#[derive(Clone, Default)]
pub struct WaitGraph {
    inner: Arc<Mutex<WaitGraphState>>,
}

#[allow(missing_docs)]
impl WaitGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_call_sites(&self, task_id: TaskId, sites: Vec<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.sites.insert(task_id, sites);
        }
    }

    pub fn add_holder(&self, resource_id: SyncId, task_id: TaskId) {
        if let Ok(mut g) = self.inner.lock() {
            g.holders.entry(resource_id).or_default().insert(task_id);
        }
    }

    pub fn remove_holder(&self, resource_id: SyncId, task_id: TaskId) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(set) = g.holders.get_mut(&resource_id) {
                set.remove(&task_id);
                if set.is_empty() {
                    g.holders.remove(&resource_id);
                }
            }
        }
    }

    pub fn set_waiting(&self, task_id: TaskId, resource_id: SyncId, label: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.waiting.insert(task_id, (resource_id, label.to_string()));
        }
    }

    pub fn set_waiting_with_cleanup(
        &self,
        task_id: TaskId,
        resource_id: SyncId,
        label: &str,
        cleanup: WaiterCleanupFn,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.waiting.insert(task_id, (resource_id, label.to_string()));
            let list = g.cleanups.entry(task_id).or_default();
            if !list.iter().any(|(rid, _)| *rid == resource_id) {
                list.push((resource_id, cleanup));
            }
        }
    }

    pub fn clear_waiting(&self, task_id: TaskId) {
        if let Ok(mut g) = self.inner.lock() {
            g.waiting.remove(&task_id);
            g.cleanups.remove(&task_id);
        }
    }

    pub fn remove_task(&self, task_id: TaskId) {
        let cleanups = if let Ok(mut g) = self.inner.lock() {
            g.waiting.remove(&task_id);
            g.sites.remove(&task_id);
            let empty_keys: Vec<SyncId> = g
                .holders
                .iter_mut()
                .filter_map(|(&rid, set)| {
                    set.remove(&task_id);
                    set.is_empty().then_some(rid)
                })
                .collect();
            for rid in empty_keys {
                g.holders.remove(&rid);
            }
            g.cleanups.remove(&task_id).unwrap_or_default()
        } else {
            Vec::new()
        };
        for (_, cb) in cleanups {
            cb(task_id);
        }
    }

    pub fn detect_cycle(&self) -> Option<DeadlockReport> {
        let g = self.inner.lock().ok()?;
        let mut color: BTreeMap<TaskId, u8> = BTreeMap::new();
        let mut stack: Vec<(TaskId, SyncId, String, TaskId)> = Vec::new();
        let starts: Vec<TaskId> = g.waiting.keys().copied().collect();

        for start in starts {
            if color.get(&start).copied().unwrap_or(0) != 0 {
                continue;
            }
            if let Some(cycle) = dfs_wait_cycle(&g, start, &mut color, &mut stack) {
                let mut summary = String::from("deadlock cycle detected: ");
                for (i, e) in cycle.iter().enumerate() {
                    if i > 0 {
                        summary.push_str(" -> ");
                    }
                    let _ = write!(
                        summary,
                        "task {} waiting on {} (held by task {})",
                        e.task_id.0, e.resource_label, e.holder_id.0
                    );
                }
                for e in &cycle {
                    let _ = write!(
                        summary,
                        "\n  task {} sites: [{}]",
                        e.task_id.0,
                        e.task_call_sites.join(" -> ")
                    );
                }
                return Some(DeadlockReport { cycle, summary });
            }
        }
        None
    }
}

fn dfs_wait_cycle(
    g: &WaitGraphState,
    task: TaskId,
    color: &mut BTreeMap<TaskId, u8>,
    stack: &mut Vec<(TaskId, SyncId, String, TaskId)>,
) -> Option<Vec<DeadlockEdge>> {
    color.insert(task, 1);
    if let Some((rid, label)) = g.waiting.get(&task) {
        if let Some(holders) = g.holders.get(rid) {
            for &holder in holders {
                stack.push((task, *rid, label.clone(), holder));
                match color.get(&holder).copied().unwrap_or(0) {
                    1 => {
                        let start = stack.iter().position(|(t, _, _, _)| *t == holder).unwrap_or(0);
                        let cycle = stack[start..]
                            .iter()
                            .map(|(tid, r, lbl, hid)| DeadlockEdge {
                                task_id: *tid,
                                resource_id: *r,
                                resource_label: lbl.clone(),
                                holder_id: *hid,
                                task_call_sites: g.sites.get(tid).cloned().unwrap_or_default(),
                                holder_call_sites: g.sites.get(hid).cloned().unwrap_or_default(),
                            })
                            .collect();
                        stack.pop();
                        return Some(cycle);
                    }
                    0 => {
                        if let Some(found) = dfs_wait_cycle(g, holder, color, stack) {
                            stack.pop();
                            return Some(found);
                        }
                    }
                    _ => {}
                }
                stack.pop();
            }
        }
    }
    color.insert(task, 2);
    None
}

/// Callback invoked by `Chan` / `Lock` to re-enqueue a parked `TaskId` onto its scheduler.
pub type WakeFn = Arc<dyn Fn(TaskId) + Send + Sync>;

struct SendWaiter<T> {
    task_id: TaskId,
    value: T,
    deadline_ns: Option<u64>,
    timer_id: Option<u64>,
}

struct RecvWaiter {
    task_id: TaskId,
    deadline_ns: Option<u64>,
    timer_id: Option<u64>,
}

struct WaitNode<T> {
    value: T,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Safe O(1) FIFO waiter queue keyed by `TaskId` (slab + HashMap + intrusive links).
struct WaitQueue<T> {
    nodes: Vec<Option<WaitNode<T>>>,
    free: Vec<usize>,
    index: HashMap<TaskId, usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<T> Default for WaitQueue<T> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            index: HashMap::new(),
            head: None,
            tail: None,
        }
    }
}

impl<T> WaitQueue<T> {
    fn len(&self) -> usize {
        self.index.len()
    }

    fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    fn contains(&self, id: TaskId) -> bool {
        self.index.contains_key(&id)
    }

    fn get_mut(&mut self, id: TaskId) -> Option<&mut T> {
        let &slot = self.index.get(&id)?;
        self.nodes[slot].as_mut().map(|n| &mut n.value)
    }

    fn push_back(&mut self, id: TaskId, value: T) {
        if let Some(existing) = self.get_mut(id) {
            *existing = value;
            return;
        }
        let prev = self.tail;
        let node = WaitNode {
            value,
            prev,
            next: None,
        };
        let slot = if let Some(free_slot) = self.free.pop() {
            self.nodes[free_slot] = Some(node);
            free_slot
        } else {
            let s = self.nodes.len();
            self.nodes.push(Some(node));
            s
        };
        if let Some(t) = prev {
            if let Some(tn) = self.nodes[t].as_mut() {
                tn.next = Some(slot);
            }
        } else {
            self.head = Some(slot);
        }
        self.tail = Some(slot);
        self.index.insert(id, slot);
    }

    fn unlink_slot(&mut self, slot: usize) -> Option<T> {
        let node = self.nodes[slot].take()?;
        if let Some(p) = node.prev {
            if let Some(pn) = self.nodes[p].as_mut() {
                pn.next = node.next;
            }
        } else {
            self.head = node.next;
        }
        if let Some(n) = node.next {
            if let Some(nn) = self.nodes[n].as_mut() {
                nn.prev = node.prev;
            }
        } else {
            self.tail = node.prev;
        }
        self.free.push(slot);
        Some(node.value)
    }

    fn pop_front(&mut self, task_id_of: impl Fn(&T) -> TaskId) -> Option<T> {
        let slot = self.head?;
        let val = self.unlink_slot(slot)?;
        self.index.remove(&task_id_of(&val));
        Some(val)
    }

    fn remove(&mut self, id: TaskId) -> Option<T> {
        let slot = self.index.remove(&id)?;
        self.unlink_slot(slot)
    }
}

type SelectWaiters = Vec<(u64, Arc<SelectNotify>)>;

struct ChanState<T> {
    buf: VecDeque<T>,
    cap: usize,
    closed: bool,
    seq: u64,
    send_waiters: WaitQueue<SendWaiter<T>>,
    send_deadlines: BinaryHeap<Reverse<(u64, TaskId)>>,
    send_outcomes: HashMap<TaskId, SendWaitOutcome<T>>,
    recv_waiters: WaitQueue<RecvWaiter>,
    recv_deadlines: BinaryHeap<Reverse<(u64, TaskId)>>,
    /// Values committed directly to a waiting receiver on a rendezvous (`cap == 0`) channel.
    /// Once placed here, the sender has already been granted `SendWaitOutcome::Ok`.
    recv_handoff: HashMap<TaskId, T>,
    recv_timed_out: HashSet<TaskId>,
    peak_len: usize,
    peak_send_waiters: usize,
    peak_recv_waiters: usize,
    sent_total: u64,
    recv_total: u64,
    rejected_full_total: u64,
    rejected_closed_total: u64,
    /// Lazily allocated only while at least one multi-channel `select` waiter is attached.
    select_waiters: Option<Box<SelectWaiters>>,
}

fn snapshot_select_waiters<T>(st: &ChanState<T>) -> Vec<Arc<SelectNotify>> {
    match st.select_waiters.as_deref() {
        Some(list) if !list.is_empty() => list.iter().map(|(_, n)| Arc::clone(n)).collect(),
        _ => Vec::new(),
    }
}

fn notify_selects(waiters: Vec<Arc<SelectNotify>>) {
    for n in waiters {
        n.notify();
    }
}

impl<T> ChanState<T> {
    fn note_len(&mut self) {
        if self.buf.len() > self.peak_len {
            self.peak_len = self.buf.len();
        }
    }

    fn note_send_waiters(&mut self) {
        if self.send_waiters.len() > self.peak_send_waiters {
            self.peak_send_waiters = self.send_waiters.len();
        }
    }

    fn note_recv_waiters(&mut self) {
        if self.recv_waiters.len() > self.peak_recv_waiters {
            self.peak_recv_waiters = self.recv_waiters.len();
        }
    }
}

/// Bounded or zero-capacity rendezvous MPMC channel supporting cooperative pin-free parking,
/// monotonic deadlines, ownership preservation on every unaccepted send, and optional event hooks.
pub struct Chan<T> {
    id: SyncId,
    label: String,
    state: Mutex<ChanState<T>>,
    wake: Option<WakeFn>,
    wait_graph: Option<WaitGraph>,
    hook: Option<EventHook>,
    timers: Option<TimerHooks>,
}

impl<T: Send + 'static> Chan<T> {
    fn build(
        capacity: usize,
        label: impl Into<String>,
        wake: Option<WakeFn>,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
        timers: Option<TimerHooks>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: SyncId::next(),
            label: label.into(),
            state: Mutex::new(ChanState {
                buf: VecDeque::with_capacity(capacity.min(64)),
                cap: capacity,
                closed: false,
                seq: 0,
                send_waiters: WaitQueue::default(),
                send_deadlines: BinaryHeap::new(),
                send_outcomes: HashMap::new(),
                recv_waiters: WaitQueue::default(),
                recv_deadlines: BinaryHeap::new(),
                recv_handoff: HashMap::new(),
                recv_timed_out: HashSet::new(),
                peak_len: 0,
                peak_send_waiters: 0,
                peak_recv_waiters: 0,
                sent_total: 0,
                recv_total: 0,
                rejected_full_total: 0,
                rejected_closed_total: 0,
                select_waiters: None,
            }),
            wake,
            wait_graph,
            hook,
            timers,
        })
    }

    /// Create a bounded channel with `capacity >= 1`.
    pub fn new(capacity: usize, label: impl Into<String>) -> Result<Arc<Self>, TaskError> {
        if capacity == 0 {
            return Err(TaskError::InvalidConfig(
                "channel capacity must be >= 1; use Chan::rendezvous for zero-capacity channels",
            ));
        }
        Ok(Self::build(capacity, label, None, None, None, None))
    }

    /// Create a zero-capacity rendezvous channel (direct sender-to-receiver handoff).
    pub fn rendezvous(label: impl Into<String>) -> Arc<Self> {
        Self::build(0, label, None, None, None, None)
    }

    /// Create a bounded channel attached to a scheduler waker, wait graph, and optional event hook.
    pub fn with_runtime(
        capacity: usize,
        label: impl Into<String>,
        wake: WakeFn,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
    ) -> Result<Arc<Self>, TaskError> {
        if capacity == 0 {
            return Err(TaskError::InvalidConfig(
                "channel capacity must be >= 1; use Chan::rendezvous_with_runtime for zero-capacity channels",
            ));
        }
        Ok(Self::build(capacity, label, Some(wake), wait_graph, hook, None))
    }

    /// Create a bounded or zero-capacity channel wired to full scheduler timer hooks.
    pub fn with_runtime_and_timers(
        capacity: usize,
        label: impl Into<String>,
        wake: WakeFn,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
        timers: TimerHooks,
    ) -> Arc<Self> {
        Self::build(capacity, label, Some(wake), wait_graph, hook, Some(timers))
    }

    /// Create a zero-capacity rendezvous channel wired to a scheduler.
    pub fn rendezvous_with_runtime(
        label: impl Into<String>,
        wake: WakeFn,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
        timers: Option<TimerHooks>,
    ) -> Arc<Self> {
        Self::build(0, label, Some(wake), wait_graph, hook, timers)
    }

    /// Unique resource ID for this channel.
    pub fn id(&self) -> SyncId {
        self.id
    }

    /// Configured queue capacity (`0` for rendezvous channels).
    pub fn capacity(&self) -> usize {
        self.lock_state().cap
    }

    /// True if `close` has been called on this channel.
    pub fn is_closed(&self) -> bool {
        self.lock_state().closed
    }

    /// True if a sender is currently parked waiting for rendezvous handoff or buffer space.
    pub fn has_send_waiter(&self) -> bool {
        !self.lock_state().send_waiters.is_empty()
    }

    /// Register a `SelectNotify` woken on item arrival, removal, rendezvous arrival, or close.
    pub fn attach_select_waiter(&self, token: u64, notify: Arc<SelectNotify>) {
        let mut st = self.lock_state();
        let list = st.select_waiters.get_or_insert_with(|| Box::new(Vec::new()));
        if let Some(entry) = list.iter_mut().find(|(t, _)| *t == token) {
            entry.1 = notify;
        } else {
            list.push((token, notify));
        }
    }

    /// Remove a previously attached `SelectNotify` (releases heap storage when last waiter leaves).
    pub fn detach_select_waiter(&self, token: u64) {
        let mut st = self.lock_state();
        let empty = if let Some(list) = st.select_waiters.as_mut() {
            list.retain(|(t, _)| *t != token);
            list.is_empty()
        } else {
            false
        };
        if empty {
            st.select_waiters = None;
        }
    }

    /// Snapshot of queue length, waiter counts, peaks, and transfer counters.
    pub fn stats(&self) -> ChanStats {
        let st = self.lock_state();
        ChanStats {
            len: st.buf.len(),
            cap: st.cap,
            closed: st.closed,
            send_waiters: st.send_waiters.len(),
            recv_waiters: st.recv_waiters.len(),
            send_outcomes: st.send_outcomes.len(),
            recv_handoffs: st.recv_handoff.len(),
            peak_len: st.peak_len,
            peak_send_waiters: st.peak_send_waiters,
            peak_recv_waiters: st.peak_recv_waiters,
            sent_total: st.sent_total,
            recv_total: st.recv_total,
            rejected_full_total: st.rejected_full_total,
            rejected_closed_total: st.rejected_closed_total,
        }
    }

    /// Register a logical peer holding/blocking this channel for deadlock detection.
    pub fn register_holder(&self, task_id: TaskId) {
        if let Some(wg) = &self.wait_graph {
            wg.add_holder(self.id, task_id);
        }
    }

    /// Remove a previously registered peer from this channel.
    pub fn unregister_holder(&self, task_id: TaskId) {
        if let Some(wg) = &self.wait_graph {
            wg.remove_holder(self.id, task_id);
        }
    }

    fn cancel_timer(&self, timer_id: Option<u64>) {
        if let (Some(id), Some(timers)) = (timer_id, &self.timers) {
            (timers.cancel)(id);
        }
    }

    fn register_timer(self: &Arc<Self>, deadline_ns: Option<u64>) -> Option<u64> {
        let (Some(dl), Some(timers)) = (deadline_ns, &self.timers) else {
            return None;
        };
        let weak = Arc::downgrade(self);
        let id = (timers.register)(
            dl,
            Arc::new(move |now_ns| {
                if let Some(ch) = weak.upgrade() {
                    ch.expire_waiters(now_ns);
                }
            }),
        );
        Some(id)
    }

    fn pop_next_recv_waiter(st: &mut ChanState<T>) -> Option<RecvWaiter> {
        st.recv_waiters.pop_front(|w| w.task_id)
    }

    fn pop_next_send_waiter(st: &mut ChanState<T>) -> Option<SendWaiter<T>> {
        st.send_waiters.pop_front(|w| w.task_id)
    }

    fn register_wait_cleanup(self: &Arc<Self>, task_id: TaskId) {
        if let Some(wg) = &self.wait_graph {
            let weak = Arc::downgrade(self);
            wg.set_waiting_with_cleanup(
                task_id,
                self.id,
                &self.label,
                Arc::new(move |tid| {
                    if let Some(ch) = weak.upgrade() {
                        ch.remove_waiter(tid);
                    }
                }),
            );
        }
    }

    /// Atomic nonblocking receive returning `Item(T)`, `Empty`, or `Closed`.
    /// Delivers all buffered values (and parked rendezvous senders) before reporting `Closed`.
    pub fn recv_state(self: &Arc<Self>) -> RecvState<T> {
        let item: T;
        let seq: u64;
        let mut sender_event = None;
        let mut cancel_tid = None;
        let mut wake_recv = None;
        let mut cancel_recv_tid = None;
        let selects;
        {
            let mut st = self.lock_state();
            if let Some(v) = st.buf.pop_front() {
                item = v;
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.recv_total = st.recv_total.saturating_add(1);
                if let Some(sw) = Self::pop_next_send_waiter(&mut st) {
                    cancel_tid = sw.timer_id;
                    st.buf.push_back(sw.value);
                    st.note_len();
                    st.seq = st.seq.saturating_add(1);
                    let sseq = st.seq;
                    st.sent_total = st.sent_total.saturating_add(1);
                    st.send_outcomes.insert(sw.task_id, SendWaitOutcome::Ok);
                    sender_event = Some((sw.task_id, sseq));
                }
                if !st.buf.is_empty() {
                    if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                        cancel_recv_tid = rw.timer_id;
                        st.recv_timed_out.remove(&rw.task_id);
                        wake_recv = Some(rw.task_id);
                        if let Some(wg) = &self.wait_graph {
                            wg.clear_waiting(rw.task_id);
                        }
                    }
                }
                if let (Some(wg), Some((sid, _))) = (&self.wait_graph, sender_event) {
                    wg.clear_waiting(sid);
                }
                selects = snapshot_select_waiters(&st);
            } else if st.cap == 0 {
                if let Some(sw) = Self::pop_next_send_waiter(&mut st) {
                    cancel_tid = sw.timer_id;
                    item = sw.value;
                    st.seq = st.seq.saturating_add(1);
                    let sseq = st.seq;
                    st.seq = st.seq.saturating_add(1);
                    seq = st.seq;
                    st.sent_total = st.sent_total.saturating_add(1);
                    st.recv_total = st.recv_total.saturating_add(1);
                    st.send_outcomes.insert(sw.task_id, SendWaitOutcome::Ok);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(sw.task_id);
                    }
                    sender_event = Some((sw.task_id, sseq));
                    selects = snapshot_select_waiters(&st);
                } else if st.closed {
                    return RecvState::Closed;
                } else {
                    return RecvState::Empty;
                }
            } else if st.closed {
                return RecvState::Closed;
            } else {
                return RecvState::Empty;
            }
        }
        self.cancel_timer(cancel_tid);
        self.cancel_timer(cancel_recv_tid);
        if let Some(h) = &self.hook {
            if let Some((sid, sseq)) = sender_event {
                h(RuntimeEvent::ChanSend {
                    sync_id: self.id.0,
                    task_id: sid,
                    seq: sseq,
                });
            }
            h(RuntimeEvent::ChanRecv {
                sync_id: self.id.0,
                task_id: TaskId(0),
                seq,
            });
        }
        if let (Some((sid, _)), Some(w)) = (sender_event, &self.wake) {
            w(sid);
        }
        if let (Some(rid), Some(w)) = (wake_recv, &self.wake) {
            w(rid);
        }
        notify_selects(selects);
        RecvState::Item(item)
    }

    /// Atomic nonblocking send that returns ownership of `value` on `Full` or `Closed`.
    /// On a zero-capacity channel, succeeds only when a parked receiver is waiting for handoff.
    pub fn try_send_owned(self: &Arc<Self>, value: T) -> SendOwnedResult<T> {
        let wake_recv: Option<TaskId>;
        let cancel_tid: Option<u64>;
        let seq: u64;
        let selects;
        {
            let mut st = self.lock_state();
            if st.closed {
                st.rejected_closed_total = st.rejected_closed_total.saturating_add(1);
                return SendOwnedResult::Closed(value);
            }
            if st.cap == 0 {
                if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                    cancel_tid = rw.timer_id;
                    st.recv_handoff.insert(rw.task_id, value);
                    st.recv_timed_out.remove(&rw.task_id);
                    st.seq = st.seq.saturating_add(1);
                    seq = st.seq;
                    st.sent_total = st.sent_total.saturating_add(1);
                    wake_recv = Some(rw.task_id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(rw.task_id);
                    }
                } else {
                    st.rejected_full_total = st.rejected_full_total.saturating_add(1);
                    return SendOwnedResult::Full(value);
                }
            } else if st.buf.len() >= st.cap {
                st.rejected_full_total = st.rejected_full_total.saturating_add(1);
                return SendOwnedResult::Full(value);
            } else {
                st.buf.push_back(value);
                st.note_len();
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.sent_total = st.sent_total.saturating_add(1);
                if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                    cancel_tid = rw.timer_id;
                    st.recv_timed_out.remove(&rw.task_id);
                    wake_recv = Some(rw.task_id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(rw.task_id);
                    }
                } else {
                    cancel_tid = None;
                    wake_recv = None;
                }
            }
            selects = snapshot_select_waiters(&st);
        }
        self.cancel_timer(cancel_tid);
        if let Some(h) = &self.hook {
            h(RuntimeEvent::ChanSend {
                sync_id: self.id.0,
                task_id: TaskId(0),
                seq,
            });
        }
        if let (Some(target), Some(w)) = (wake_recv, &self.wake) {
            w(target);
        }
        notify_selects(selects);
        SendOwnedResult::Ok
    }

    /// Cooperative cancellable send with optional monotonic absolute deadline (`monotonic_abs_ns`).
    /// Never blocks the calling OS thread; returns `Pending` after parking `(task_id, value)`.
    /// Every unaccepted outcome returns ownership of `value`.
    pub fn poll_send_wait(
        self: &Arc<Self>,
        task_id: TaskId,
        value: T,
        deadline_ns: Option<u64>,
        now_ns: u64,
        cancelled: bool,
    ) -> SendWaitState<T> {
        let wake_recv: Option<TaskId>;
        let cancel_tid: Option<u64>;
        let seq: u64;
        let selects;
        {
            let mut st = self.lock_state();
            if cancelled {
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return SendWaitState::Cancelled(value);
            }
            if st.closed {
                st.rejected_closed_total = st.rejected_closed_total.saturating_add(1);
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return SendWaitState::Closed(value);
            }
            if st.cap == 0 {
                if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                    cancel_tid = rw.timer_id;
                    st.recv_handoff.insert(rw.task_id, value);
                    st.recv_timed_out.remove(&rw.task_id);
                    st.seq = st.seq.saturating_add(1);
                    seq = st.seq;
                    st.sent_total = st.sent_total.saturating_add(1);
                    wake_recv = Some(rw.task_id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(task_id);
                        wg.clear_waiting(rw.task_id);
                    }
                } else if deadline_ns.is_some_and(|dl| now_ns >= dl) {
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(task_id);
                    }
                    return SendWaitState::TimedOut(value);
                } else {
                    st.send_waiters.push_back(task_id, SendWaiter {
                        task_id,
                        value,
                        deadline_ns,
                        timer_id: None,
                    });
                    if let Some(dl) = deadline_ns {
                        st.send_deadlines.push(Reverse((dl, task_id)));
                    }
                    st.note_send_waiters();
                    let need_timer = deadline_ns.is_some();
                    let rdv_selects = snapshot_select_waiters(&st);
                    self.register_wait_cleanup(task_id);
                    drop(st);
                    if need_timer {
                        if let Some(tid) = self.register_timer(deadline_ns) {
                            self.attach_send_timer(task_id, tid);
                        }
                    }
                    notify_selects(rdv_selects);
                    return SendWaitState::Pending;
                }
            } else if st.buf.len() < st.cap {
                st.buf.push_back(value);
                st.note_len();
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.sent_total = st.sent_total.saturating_add(1);
                if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                    cancel_tid = rw.timer_id;
                    st.recv_timed_out.remove(&rw.task_id);
                    wake_recv = Some(rw.task_id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(task_id);
                        wg.clear_waiting(rw.task_id);
                    }
                } else {
                    cancel_tid = None;
                    wake_recv = None;
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(task_id);
                    }
                }
            } else if deadline_ns.is_some_and(|dl| now_ns >= dl) {
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return SendWaitState::TimedOut(value);
            } else {
                st.send_waiters.push_back(task_id, SendWaiter {
                    task_id,
                    value,
                    deadline_ns,
                    timer_id: None,
                });
                if let Some(dl) = deadline_ns {
                    st.send_deadlines.push(Reverse((dl, task_id)));
                }
                st.note_send_waiters();
                let need_timer = deadline_ns.is_some();
                self.register_wait_cleanup(task_id);
                drop(st);
                if need_timer {
                    if let Some(tid) = self.register_timer(deadline_ns) {
                        self.attach_send_timer(task_id, tid);
                    }
                }
                return SendWaitState::Pending;
            }
            selects = snapshot_select_waiters(&st);
        }
        self.cancel_timer(cancel_tid);
        if let Some(h) = &self.hook {
            h(RuntimeEvent::ChanSend {
                sync_id: self.id.0,
                task_id,
                seq,
            });
        }
        if let (Some(target), Some(w)) = (wake_recv, &self.wake) {
            w(target);
        }
        notify_selects(selects);
        SendWaitState::Ok
    }

    fn attach_send_timer(&self, task_id: TaskId, timer_id: u64) {
        let mut stale = false;
        {
            let mut st = self.lock_state();
            if let Some(w) = st.send_waiters.get_mut(task_id) {
                w.timer_id = Some(timer_id);
            } else {
                stale = true;
            }
        }
        if stale {
            self.cancel_timer(Some(timer_id));
        }
    }

    fn attach_recv_timer(&self, task_id: TaskId, timer_id: u64) {
        let mut stale = false;
        {
            let mut st = self.lock_state();
            if let Some(w) = st.recv_waiters.get_mut(task_id) {
                w.timer_id = Some(timer_id);
            } else {
                stale = true;
            }
        }
        if stale {
            self.cancel_timer(Some(timer_id));
        }
    }

    /// Cooperative cancellable receive returning the linearized dequeue sequence alongside state.
    pub fn poll_recv_wait_sequenced(
        self: &Arc<Self>,
        task_id: TaskId,
        deadline_ns: Option<u64>,
        now_ns: u64,
        cancelled: bool,
    ) -> (RecvWaitState<T>, u64) {
        let item: T;
        let seq: u64;
        let mut sender_event = None;
        let mut cancel_tid = None;
        let mut wake_recv = None;
        let mut wake_recv_cancel = None;
        let selects;
        {
            let mut st = self.lock_state();
            // Expiry already unlinked the waiter and cleared its wait edge.
            // Deliver that outcome once, even if data or EOF arrived before
            // rescheduling. Fresh polls still prefer immediate readiness.
            if st.recv_timed_out.remove(&task_id) {
                return (RecvWaitState::TimedOut, 0);
            }
            if let Some(v) = st.recv_handoff.remove(&task_id) {
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.recv_total = st.recv_total.saturating_add(1);
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                drop(st);
                if let Some(h) = &self.hook {
                    h(RuntimeEvent::ChanRecv {
                        sync_id: self.id.0,
                        task_id,
                        seq,
                    });
                }
                return (RecvWaitState::Item(v), seq);
            }
            if let Some(v) = st.buf.pop_front() {
                item = v;
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.recv_total = st.recv_total.saturating_add(1);
                if let Some(sw) = Self::pop_next_send_waiter(&mut st) {
                    cancel_tid = sw.timer_id;
                    st.buf.push_back(sw.value);
                    st.note_len();
                    st.seq = st.seq.saturating_add(1);
                    let sseq = st.seq;
                    st.sent_total = st.sent_total.saturating_add(1);
                    st.send_outcomes.insert(sw.task_id, SendWaitOutcome::Ok);
                    sender_event = Some((sw.task_id, sseq));
                }
                if !st.buf.is_empty() {
                    if let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                        wake_recv_cancel = rw.timer_id;
                        st.recv_timed_out.remove(&rw.task_id);
                        wake_recv = Some(rw.task_id);
                        if let Some(wg) = &self.wait_graph {
                            wg.clear_waiting(rw.task_id);
                        }
                    }
                }
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    if let Some((sid, _)) = sender_event {
                        wg.clear_waiting(sid);
                    }
                }
                selects = snapshot_select_waiters(&st);
            } else if st.cap == 0 && !st.send_waiters.is_empty() {
                let sw = Self::pop_next_send_waiter(&mut st).expect("checked non-empty");
                cancel_tid = sw.timer_id;
                item = sw.value;
                st.seq = st.seq.saturating_add(1);
                let sseq = st.seq;
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                st.sent_total = st.sent_total.saturating_add(1);
                st.recv_total = st.recv_total.saturating_add(1);
                st.send_outcomes.insert(sw.task_id, SendWaitOutcome::Ok);
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    wg.clear_waiting(sw.task_id);
                }
                sender_event = Some((sw.task_id, sseq));
                selects = snapshot_select_waiters(&st);
            } else if st.closed {
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return (RecvWaitState::Closed, 0);
            } else if cancelled {
                st.recv_waiters.remove(task_id);
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return (RecvWaitState::Cancelled, 0);
            } else if deadline_ns.is_some_and(|dl| now_ns >= dl) {
                st.recv_waiters.remove(task_id);
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                return (RecvWaitState::TimedOut, 0);
            } else {
                if !st.recv_waiters.contains(task_id) {
                    st.recv_waiters.push_back(
                        task_id,
                        RecvWaiter {
                            task_id,
                            deadline_ns,
                            timer_id: None,
                        },
                    );
                    if let Some(dl) = deadline_ns {
                        st.recv_deadlines.push(Reverse((dl, task_id)));
                    }
                    st.note_recv_waiters();
                } else if let Some(existing) = st.recv_waiters.get_mut(task_id) {
                    existing.deadline_ns = deadline_ns;
                    if let Some(dl) = deadline_ns {
                        st.recv_deadlines.push(Reverse((dl, task_id)));
                    }
                }
                let need_timer = deadline_ns.is_some();
                self.register_wait_cleanup(task_id);
                drop(st);
                if need_timer {
                    if let Some(tid) = self.register_timer(deadline_ns) {
                        self.attach_recv_timer(task_id, tid);
                    }
                }
                return (RecvWaitState::Pending, 0);
            }
        }
        self.cancel_timer(cancel_tid);
        self.cancel_timer(wake_recv_cancel);
        if let Some(h) = &self.hook {
            if let Some((sid, sseq)) = sender_event {
                h(RuntimeEvent::ChanSend {
                    sync_id: self.id.0,
                    task_id: sid,
                    seq: sseq,
                });
            }
            h(RuntimeEvent::ChanRecv {
                sync_id: self.id.0,
                task_id,
                seq,
            });
        }
        if let (Some((sid, _)), Some(w)) = (sender_event, &self.wake) {
            w(sid);
        }
        if let (Some(rid), Some(w)) = (wake_recv, &self.wake) {
            w(rid);
        }
        notify_selects(selects);
        (RecvWaitState::Item(item), seq)
    }

    /// Cooperative cancellable receive with optional monotonic absolute deadline (`monotonic_abs_ns`).
    /// Never blocks the calling OS thread. Delivers buffered/handed-off items before `Closed`/`Cancelled`.
    pub fn poll_recv_wait(
        self: &Arc<Self>,
        task_id: TaskId,
        deadline_ns: Option<u64>,
        now_ns: u64,
        cancelled: bool,
    ) -> RecvWaitState<T> {
        self.poll_recv_wait_sequenced(task_id, deadline_ns, now_ns, cancelled).0
    }

    /// Collect the outcome of a previously parked `poll_send_wait` (preserving ownership on failure).
    pub fn take_send_wait_outcome(&self, task_id: TaskId) -> Option<SendWaitOutcome<T>> {
        self.lock_state().send_outcomes.remove(&task_id)
    }

    /// Retrieve a rendezvous item that was already committed to `task_id` before cancellation.
    pub fn take_recv_handoff(&self, task_id: TaskId) -> Option<T> {
        self.lock_state().recv_handoff.remove(&task_id)
    }

    /// Cancel a parked sender or receiver without losing an already-accepted value.
    /// Returns `Some(val)` for a cancelled sender if the value was NOT yet accepted;
    /// returns `None` if the sender was already accepted (`take_send_wait_outcome` holds `Ok`) or not parked.
    pub fn cancel_send_waiter(&self, task_id: TaskId) -> Option<T> {
        let mut timer_id = None;
        let removed_val = {
            let mut st = self.lock_state();
            if let Some(sw) = st.send_waiters.remove(task_id) {
                timer_id = sw.timer_id;
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                }
                Some(sw.value)
            } else {
                None
            }
        };
        self.cancel_timer(timer_id);
        removed_val
    }

    /// Cancel a parked receiver. Returns `Some(item)` if a sender ALREADY committed a handoff
    /// before cancellation won the queue lock (so the value is never dropped silently).
    pub fn cancel_recv_waiter(&self, task_id: TaskId) -> Option<T> {
        let mut timer_id = None;
        let handoff = {
            let mut st = self.lock_state();
            if let Some(rw) = st.recv_waiters.remove(task_id) {
                timer_id = rw.timer_id;
            }
            st.recv_timed_out.remove(&task_id);
            if let Some(wg) = &self.wait_graph {
                wg.clear_waiting(task_id);
            }
            st.recv_handoff.remove(&task_id)
        };
        self.cancel_timer(timer_id);
        handoff
    }

    /// Atomically expire all parked senders/receivers whose monotonic deadline `<= now_ns`.
    /// Returns the woken task IDs. Unaccepted sender payloads move into `send_outcomes` as `TimedOut(T)`.
    pub fn expire_waiters(&self, now_ns: u64) -> Vec<TaskId> {
        let mut woken = Vec::new();
        let mut cancel_timers = Vec::new();
        {
            let mut st = self.lock_state();
            while let Some(&Reverse((dl, id))) = st.send_deadlines.peek() {
                if dl > now_ns {
                    break;
                }
                let _ = st.send_deadlines.pop();
                let due = st
                    .send_waiters
                    .get_mut(id)
                    .is_some_and(|w| w.deadline_ns.is_some_and(|w_dl| w_dl == dl && now_ns >= w_dl));
                if !due {
                    continue;
                }
                if let Some(sw) = st.send_waiters.remove(id) {
                    if let Some(tid) = sw.timer_id {
                        cancel_timers.push(tid);
                    }
                    st.send_outcomes.insert(id, SendWaitOutcome::TimedOut(sw.value));
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(id);
                    }
                    woken.push(id);
                }
            }
            while let Some(&Reverse((dl, id))) = st.recv_deadlines.peek() {
                if dl > now_ns {
                    break;
                }
                let _ = st.recv_deadlines.pop();
                let due = st
                    .recv_waiters
                    .get_mut(id)
                    .is_some_and(|w| w.deadline_ns.is_some_and(|w_dl| w_dl == dl && now_ns >= w_dl));
                if !due {
                    continue;
                }
                if let Some(rw) = st.recv_waiters.remove(id) {
                    if let Some(tid) = rw.timer_id {
                        cancel_timers.push(tid);
                    }
                    st.recv_timed_out.insert(id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(id);
                    }
                    woken.push(id);
                }
            }
        }
        for tid in cancel_timers {
            self.cancel_timer(Some(tid));
        }
        if let Some(w) = &self.wake {
            for &id in &woken {
                w(id);
            }
        }
        woken
    }

    /// Legacy v0.0.6 cooperative send. Preserves exact return contract.
    pub fn poll_send(self: &Arc<Self>, task_id: TaskId, value: T) -> Result<bool, TaskError> {
        match self.poll_send_wait(task_id, value, None, 0, false) {
            SendWaitState::Ok => Ok(true),
            SendWaitState::Pending => Ok(false),
            SendWaitState::Closed(_) => Err(TaskError::ChannelClosed),
            SendWaitState::Cancelled(_) => Err(TaskError::Cancelled),
            SendWaitState::TimedOut(_) => Err(TaskError::Cancelled),
        }
    }

    /// Legacy v0.0.6 cooperative recv. Preserves exact return contract.
    pub fn poll_recv(self: &Arc<Self>, task_id: TaskId) -> Result<Option<T>, TaskError> {
        match self.poll_recv_wait(task_id, None, 0, false) {
            RecvWaitState::Item(v) => Ok(Some(v)),
            RecvWaitState::Pending => Ok(None),
            RecvWaitState::Closed => Err(TaskError::ChannelClosed),
            RecvWaitState::Cancelled | RecvWaitState::TimedOut => Err(TaskError::Cancelled),
        }
    }

    /// Legacy v0.0.6 nonblocking send.
    pub fn try_send(self: &Arc<Self>, value: T) -> Result<bool, TaskError> {
        match self.try_send_owned(value) {
            SendOwnedResult::Ok => Ok(true),
            SendOwnedResult::Full(_) => Ok(false),
            SendOwnedResult::Closed(_) => Err(TaskError::ChannelClosed),
        }
    }

    /// Legacy v0.0.6 nonblocking receive.
    pub fn try_recv(self: &Arc<Self>) -> Result<Option<T>, TaskError> {
        match self.recv_state() {
            RecvState::Item(v) => Ok(Some(v)),
            RecvState::Empty => Ok(None),
            RecvState::Closed => Err(TaskError::ChannelClosed),
        }
    }

    /// Return `(send_waiters, recv_waiters)` counts currently parked.
    pub fn waiter_counts(&self) -> (usize, usize) {
        let st = self.lock_state();
        (st.send_waiters.len(), st.recv_waiters.len())
    }

    fn remove_waiter(&self, task_id: TaskId) {
        let mut cancel_timers = Vec::new();
        {
            let mut st = self.lock_state();
            if let Some(sw) = st.send_waiters.remove(task_id) {
                if let Some(tid) = sw.timer_id {
                    cancel_timers.push(tid);
                }
                st.send_outcomes
                    .insert(task_id, SendWaitOutcome::Cancelled(sw.value));
            }
            if let Some(rw) = st.recv_waiters.remove(task_id) {
                if let Some(tid) = rw.timer_id {
                    cancel_timers.push(tid);
                }
            }
            st.recv_timed_out.remove(&task_id);
        }
        for tid in cancel_timers {
            self.cancel_timer(Some(tid));
        }
    }

    /// Legacy v0.0.6 send result check (translates `SendWaitOutcome<T>`).
    pub fn take_send_result(&self, task_id: TaskId) -> Option<Result<(), TaskError>> {
        self.take_send_wait_outcome(task_id).map(|out| match out {
            SendWaitOutcome::Ok => Ok(()),
            SendWaitOutcome::Closed(_) => Err(TaskError::ChannelClosed),
            SendWaitOutcome::TimedOut(_) | SendWaitOutcome::Cancelled(_) => {
                Err(TaskError::Cancelled)
            }
        })
    }

    /// Close the channel and wake every parked sender and receiver.
    /// Preserves ownership of every unaccepted sender value inside `send_outcomes`.
    /// Buffered items remain available until drained.
    pub fn close(&self, by_task: Option<TaskId>) {
        let (senders, receivers, seq);
        let selects;
        let mut cancel_timers = Vec::new();
        {
            let mut st = self.lock_state();
            if st.closed {
                return;
            }
            st.closed = true;
            st.seq = st.seq.saturating_add(1);
            seq = st.seq;
            let mut s_ids = Vec::with_capacity(st.send_waiters.len());
            while let Some(sw) = Self::pop_next_send_waiter(&mut st) {
                if let Some(tid) = sw.timer_id {
                    cancel_timers.push(tid);
                }
                s_ids.push(sw.task_id);
                st.send_outcomes
                    .insert(sw.task_id, SendWaitOutcome::Closed(sw.value));
            }
            st.send_deadlines.clear();
            senders = s_ids;
            let mut r_ids = Vec::with_capacity(st.recv_waiters.len());
            while let Some(rw) = Self::pop_next_recv_waiter(&mut st) {
                if let Some(tid) = rw.timer_id {
                    cancel_timers.push(tid);
                }
                r_ids.push(rw.task_id);
            }
            st.recv_deadlines.clear();
            receivers = r_ids;
            if let Some(wg) = &self.wait_graph {
                for &id in senders.iter().chain(receivers.iter()) {
                    wg.clear_waiting(id);
                }
            }
            selects = snapshot_select_waiters(&st);
        }
        for tid in cancel_timers {
            self.cancel_timer(Some(tid));
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::ChanClose {
                sync_id: self.id.0,
                task_id: by_task,
                seq,
            });
        }
        if let Some(w) = &self.wake {
            for id in senders.into_iter().chain(receivers) {
                w(id);
            }
        }
        notify_selects(selects);
    }

    /// Current buffered item count.
    pub fn len(&self) -> usize {
        self.lock_state().buf.len()
    }

    /// True if no items are buffered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Total parked sender and receiver waiters.
    pub fn waiter_count(&self) -> usize {
        let st = self.lock_state();
        st.send_waiters.len() + st.recv_waiters.len()
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ChanState<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct LockState<T> {
    owner: Option<(TaskId, u64)>,
    next_ticket: u64,
    serving_ticket: u64,
    waiters: VecDeque<(TaskId, u64)>,
    poisoned: Option<crate::containment::LockPoisonInfo>,
    data: T,
}

/// Fair FIFO ticket lock supporting cooperative parking and deadlock cycle detection.
pub struct Lock<T> {
    id: SyncId,
    label: String,
    state: Mutex<LockState<T>>,
    wake: Option<WakeFn>,
    wait_graph: Option<WaitGraph>,
    hook: Option<EventHook>,
}

#[allow(missing_docs)]
impl<T: Send + 'static> Lock<T> {
    pub fn new(
        data: T,
        label: impl Into<String>,
        wake: Option<WakeFn>,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: SyncId::next(),
            label: label.into(),
            state: Mutex::new(LockState {
                owner: None,
                next_ticket: 0,
                serving_ticket: 0,
                waiters: VecDeque::new(),
                poisoned: None,
                data,
            }),
            wake,
            wait_graph,
            hook,
        })
    }

    pub fn id(&self) -> SyncId {
        self.id
    }

    /// Check for recursive acquisition before joining the ticket queue.
    pub fn is_owned_by(&self, task_id: TaskId) -> bool {
        self.lock_state().owner.is_some_and(|(owner, _)| owner == task_id)
    }

    /// Return the current owner task ID, if held.
    pub fn owner_task_id(&self) -> Option<TaskId> {
        self.lock_state().owner.map(|(owner, _)| owner)
    }

    /// Mark the lock poisoned (releasing current owner if any and waking waiters).
    pub fn mark_poisoned(&self, poison: crate::containment::LockPoisonInfo) {
        let to_wake: Vec<TaskId>;
        {
            let mut st = self.lock_state();
            st.poisoned = Some(poison);
            if let Some((owner, _)) = st.owner.take() {
                if let Some(wg) = &self.wait_graph {
                    wg.remove_holder(self.id, owner);
                }
            }
            to_wake = st.waiters.drain(..).map(|(id, _)| id).collect();
            if let Some(wg) = &self.wait_graph {
                for &wid in &to_wake {
                    wg.clear_waiting(wid);
                }
            }
        }
        if let Some(w) = &self.wake {
            for wid in to_wake {
                w(wid);
            }
        }
    }

    pub fn poll_acquire(self: &Arc<Self>, task_id: TaskId) -> bool {
        self.poll_acquire_inner(task_id, false).unwrap_or(false)
    }

    fn poll_acquire_inner(
        self: &Arc<Self>,
        task_id: TaskId,
        reject_poisoned: bool,
    ) -> Result<bool, TaskError> {
        let ticket;
        {
            let mut st = self.lock_state();
            if reject_poisoned {
                if let Some(info) = st.poisoned.clone() {
                    st.waiters.retain(|&(id, _)| id != task_id);
                    if let Some(wg) = &self.wait_graph {
                        wg.clear_waiting(task_id);
                    }
                    return Err(TaskError::LockPoisoned(info));
                }
            }
            if st.owner.is_none() && st.waiters.is_empty() {
                ticket = st.next_ticket;
                st.next_ticket = st.next_ticket.saturating_add(1);
                st.serving_ticket = ticket;
                st.owner = Some((task_id, ticket));
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    wg.add_holder(self.id, task_id);
                }
            } else if st.owner.is_none()
                && st.waiters.front().is_some_and(|&(id, _)| id == task_id)
            {
                let (_, t) = st.waiters.pop_front().unwrap_or((task_id, st.serving_ticket));
                ticket = t;
                st.serving_ticket = t;
                st.owner = Some((task_id, t));
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    wg.add_holder(self.id, task_id);
                }
            } else {
                if !st.waiters.iter().any(|&(id, _)| id == task_id) {
                    let t = st.next_ticket;
                    st.next_ticket = st.next_ticket.saturating_add(1);
                    st.waiters.push_back((task_id, t));
                }
                if let Some(wg) = &self.wait_graph {
                    let weak = Arc::downgrade(self);
                    wg.set_waiting_with_cleanup(
                        task_id,
                        self.id,
                        &self.label,
                        Arc::new(move |tid| {
                            if let Some(lk) = weak.upgrade() {
                                lk.remove_waiter(tid);
                            }
                        }),
                    );
                }
                return Ok(false);
            }
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::LockAcquire {
                sync_id: self.id.0,
                task_id,
                ticket,
            });
        }
        Ok(true)
    }

    fn remove_waiter(&self, task_id: TaskId) {
        let next_waiter = {
            let mut st = self.lock_state();
            let was_front = st.waiters.front().is_some_and(|&(id, _)| id == task_id);
            st.waiters.retain(|&(id, _)| id != task_id);
            if was_front && st.owner.is_none() {
                st.waiters.front().map(|&(id, _)| id)
            } else {
                None
            }
        };
        if let (Some(target), Some(w)) = (next_waiter, &self.wake) {
            w(target);
        }
    }

    pub fn with_owner<R>(&self, task_id: TaskId, f: impl FnOnce(&mut T) -> R) -> Result<R, TaskError> {
        let mut st = self.lock_state();
        match st.owner {
            Some((owner, _)) if owner == task_id => Ok(f(&mut st.data)),
            other => Err(TaskError::NotLockOwner {
                task_id,
                owner: other.map(|(id, _)| id),
            }),
        }
    }

    /// Returns poison metadata if a previous owner faulted while holding this lock.
    pub fn is_poisoned(&self) -> Option<crate::containment::LockPoisonInfo> {
        self.lock_state().poisoned.clone()
    }

    /// Clear any recorded poison state and return the previous metadata.
    pub fn clear_poison(&self) -> Option<crate::containment::LockPoisonInfo> {
        self.lock_state().poisoned.take()
    }

    /// Acquire variant that atomically checks poison and acquires under the
    /// same lock guard, surfacing [`TaskError::LockPoisoned`] instead of
    /// granting access to state left behind by a faulting owner.
    pub fn poll_acquire_checked(self: &Arc<Self>, task_id: TaskId) -> Result<bool, TaskError> {
        self.poll_acquire_inner(task_id, true)
    }

    pub fn release(&self, task_id: TaskId) -> Result<(), TaskError> {
        self.release_inner(task_id, None)
    }

    /// Release ownership, mark the lock poisoned, and wake every waiter so
    /// subsequent acquirers observe [`TaskError::LockPoisoned`] without deadlocking.
    pub fn release_poisoned(
        &self,
        task_id: TaskId,
        poison: crate::containment::LockPoisonInfo,
    ) -> Result<(), TaskError> {
        self.release_inner(task_id, Some(poison))
    }

    fn release_inner(
        &self,
        task_id: TaskId,
        poison: Option<crate::containment::LockPoisonInfo>,
    ) -> Result<(), TaskError> {
        let released_ticket;
        let to_wake: Vec<TaskId>;
        {
            let mut st = self.lock_state();
            match st.owner {
                Some((owner, ticket)) if owner == task_id => {
                    released_ticket = ticket;
                    st.owner = None;
                    if let Some(info) = poison {
                        st.poisoned = Some(info);
                        to_wake = st.waiters.drain(..).map(|(id, _)| id).collect();
                        if let Some(wg) = &self.wait_graph {
                            for &wid in &to_wake {
                                wg.clear_waiting(wid);
                            }
                        }
                    } else {
                        to_wake = st.waiters.front().map(|&(id, _)| id).into_iter().collect();
                    }
                    if let Some(wg) = &self.wait_graph {
                        wg.remove_holder(self.id, task_id);
                    }
                }
                other => {
                    return Err(TaskError::NotLockOwner {
                        task_id,
                        owner: other.map(|(id, _)| id),
                    });
                }
            }
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::LockRelease {
                sync_id: self.id.0,
                task_id,
                ticket: released_ticket,
            });
        }
        if let Some(w) = &self.wake {
            for target in to_wake {
                w(target);
            }
        }
        Ok(())
    }

    pub fn inspect<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let st = self.lock_state();
        f(&st.data)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, LockState<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}
