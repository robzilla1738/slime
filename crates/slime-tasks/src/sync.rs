//! Bounded MPMC `Chan<T>`, fair ticket `Lock<T>`, and wait-for-graph deadlock detector.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::frame::{EventHook, RuntimeEvent, TaskError, TaskId};

static NEXT_SYNC_ID: AtomicU64 = AtomicU64::new(1);

/// Unique identifier for a synchronization primitive (`Chan` or `Lock`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SyncId(pub u64);

impl SyncId {
    /// Allocate a globally unique resource identifier.
    pub fn next() -> Self {
        Self(NEXT_SYNC_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// One edge in a detected wait-for deadlock cycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadlockEdge {
    /// Task blocked waiting for `resource`.
    pub task_id: TaskId,
    /// Resource identifier (`Chan` or `Lock`).
    pub resource_id: SyncId,
    /// Human-readable resource label.
    pub resource_label: String,
    /// Task currently holding/blocking `resource`.
    pub holder_id: TaskId,
    /// Call-site chain recorded for `task_id`.
    pub task_call_sites: Vec<String>,
    /// Call-site chain recorded for `holder_id`.
    pub holder_call_sites: Vec<String>,
}

/// Structured report describing a wait-for cycle discovered by [`WaitGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadlockReport {
    /// Ordered edges forming the closed cycle (`edge[i].holder_id == edge[(i+1)%n].task_id`).
    pub cycle: Vec<DeadlockEdge>,
    /// Human-readable summary containing the cycle and call-site chains.
    pub summary: String,
}

/// Cleanup hook invoked when a parked task finishes or cancels before acquiring a resource.
pub type WaiterCleanupFn = Arc<dyn Fn(TaskId) + Send + Sync>;

#[derive(Default)]
struct WaitGraphState {
    /// `waiter -> (resource_id, resource_label)`
    waiting: BTreeMap<TaskId, (SyncId, String)>,
    /// `resource_id -> set of holding/blocking task ids`
    holders: BTreeMap<SyncId, BTreeSet<TaskId>>,
    /// `task_id -> call-site chain`
    sites: BTreeMap<TaskId, Vec<String>>,
    /// `task_id -> cleanup hooks` removing cancelled/finished tasks from sync wait queues.
    cleanups: BTreeMap<TaskId, Vec<(SyncId, WaiterCleanupFn)>>,
}

/// Shared wait-for graph for deterministic dev/test deadlock cycle detection.
#[derive(Clone, Default)]
pub struct WaitGraph {
    inner: Arc<Mutex<WaitGraphState>>,
}

impl WaitGraph {
    /// Create an empty wait-for graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record call-site labels for `task_id` (used when formatting deadlock reports).
    pub fn set_call_sites(&self, task_id: TaskId, sites: Vec<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.sites.insert(task_id, sites);
        }
    }

    /// Record that `task_id` holds (or is the designated peer blocking) `resource_id`.
    pub fn add_holder(&self, resource_id: SyncId, task_id: TaskId) {
        if let Ok(mut g) = self.inner.lock() {
            g.holders.entry(resource_id).or_default().insert(task_id);
        }
    }

    /// Clear `task_id` as a holder of `resource_id`.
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

    /// Record that `task_id` is parked waiting on `resource_id`, with optional cleanup hook.
    pub fn set_waiting(&self, task_id: TaskId, resource_id: SyncId, label: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.waiting.insert(task_id, (resource_id, label.to_string()));
        }
    }

    /// Record a wait edge and register a cleanup callback fired if `task_id` exits while waiting.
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

    /// Clear any pending wait edge for `task_id`.
    pub fn clear_waiting(&self, task_id: TaskId) {
        if let Ok(mut g) = self.inner.lock() {
            g.waiting.remove(&task_id);
            g.cleanups.remove(&task_id);
        }
    }

    /// Remove all wait and holder edges referencing a completed or cancelled `task_id`,
    /// invoking registered waiter cleanup hooks outside the wait-graph lock.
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

    /// Run deterministic DFS over the wait-for graph and return the first cycle found.
    pub fn detect_cycle(&self) -> Option<DeadlockReport> {
        let g = self.inner.lock().ok()?;
        let mut color: BTreeMap<TaskId, u8> = BTreeMap::new(); // 0=unvisited, 1=stack, 2=done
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

struct ChanState<T> {
    buf: VecDeque<T>,
    cap: usize,
    closed: bool,
    seq: u64,
    send_waiters: VecDeque<(TaskId, T)>,
    send_results: BTreeMap<TaskId, Result<(), TaskError>>,
    recv_waiters: VecDeque<TaskId>,
}

/// Bounded MPMC channel supporting cooperative pin-free parking and optional event hooks.
pub struct Chan<T> {
    id: SyncId,
    label: String,
    state: Mutex<ChanState<T>>,
    wake: Option<WakeFn>,
    wait_graph: Option<WaitGraph>,
    hook: Option<EventHook>,
}

impl<T: Send + 'static> Chan<T> {
    fn build(
        capacity: usize,
        label: impl Into<String>,
        wake: Option<WakeFn>,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
    ) -> Result<Arc<Self>, TaskError> {
        if capacity == 0 {
            return Err(TaskError::InvalidConfig("channel capacity must be >= 1"));
        }
        Ok(Arc::new(Self {
            id: SyncId::next(),
            label: label.into(),
            state: Mutex::new(ChanState {
                buf: VecDeque::with_capacity(capacity.min(64)),
                cap: capacity,
                closed: false,
                seq: 0,
                send_waiters: VecDeque::new(),
                send_results: BTreeMap::new(),
                recv_waiters: VecDeque::new(),
            }),
            wake,
            wait_graph,
            hook,
        }))
    }

    /// Create a bounded channel with `capacity >= 1`.
    pub fn new(capacity: usize, label: impl Into<String>) -> Result<Arc<Self>, TaskError> {
        Self::build(capacity, label, None, None, None)
    }

    /// Create a bounded channel attached to a scheduler waker, wait graph, and optional event hook.
    pub fn with_runtime(
        capacity: usize,
        label: impl Into<String>,
        wake: WakeFn,
        wait_graph: Option<WaitGraph>,
        hook: Option<EventHook>,
    ) -> Result<Arc<Self>, TaskError> {
        Self::build(capacity, label, Some(wake), wait_graph, hook)
    }

    /// Return this channel's unique resource ID.
    pub fn id(&self) -> SyncId {
        self.id
    }

    /// Register a task as a logical holder/peer blocking this channel (for deadlock detection).
    pub fn register_holder(&self, task_id: TaskId) {
        if let Some(wg) = &self.wait_graph {
            wg.add_holder(self.id, task_id);
        }
    }

    /// Remove a previously registered holder/peer from this channel.
    pub fn unregister_holder(&self, task_id: TaskId) {
        if let Some(wg) = &self.wait_graph {
            wg.remove_holder(self.id, task_id);
        }
    }

    /// Attempt a cooperative send. If full, parks `(task_id, value)` and returns `Ok(false)`.
    ///
    /// Lock order is strictly `chan.state -> wait_graph.inner` so wait-graph edges never race
    /// ahead of concurrent wake/clear calls.
    pub fn poll_send(self: &Arc<Self>, task_id: TaskId, value: T) -> Result<bool, TaskError> {
        let wake_recv;
        let seq;
        {
            let mut st = self.lock_state();
            if st.closed {
                return Err(TaskError::ChannelClosed);
            }
            if st.buf.len() < st.cap {
                st.buf.push_back(value);
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                wake_recv = st.recv_waiters.pop_front();
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    if let Some(target) = wake_recv {
                        wg.clear_waiting(target);
                    }
                }
            } else {
                if !st.send_waiters.iter().any(|(id, _)| *id == task_id) {
                    st.send_waiters.push_back((task_id, value));
                }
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
                return Ok(false);
            }
        }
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
        Ok(true)
    }

    /// Attempt a cooperative recv. If empty and open, parks `task_id` and returns `Ok(None)`.
    pub fn poll_recv(self: &Arc<Self>, task_id: TaskId) -> Result<Option<T>, TaskError> {
        let item: T;
        let seq: u64;
        let mut sender_event = None;
        {
            let mut st = self.lock_state();
            if let Some(v) = st.buf.pop_front() {
                item = v;
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                if let Some((sid, sval)) = st.send_waiters.pop_front() {
                    st.buf.push_back(sval);
                    st.seq = st.seq.saturating_add(1);
                    let sseq = st.seq;
                    st.send_results.insert(sid, Ok(()));
                    sender_event = Some((sid, sseq));
                }
                if let Some(wg) = &self.wait_graph {
                    wg.clear_waiting(task_id);
                    if let Some((sid, _)) = sender_event {
                        wg.clear_waiting(sid);
                    }
                }
            } else if st.closed {
                return Err(TaskError::ChannelClosed);
            } else {
                if !st.recv_waiters.contains(&task_id) {
                    st.recv_waiters.push_back(task_id);
                }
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
                return Ok(None);
            }
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::ChanRecv {
                sync_id: self.id.0,
                task_id,
                seq,
            });
            if let Some((sid, sseq)) = sender_event {
                h(RuntimeEvent::ChanSend {
                    sync_id: self.id.0,
                    task_id: sid,
                    seq: sseq,
                });
            }
        }
        if let (Some((sid, _)), Some(w)) = (sender_event, &self.wake) {
            w(sid);
        }
        Ok(Some(item))
    }

    /// Attempt a non-blocking, non-enqueueing send.
    ///
    /// Unlike [`Self::poll_send`], returns `Ok(false)` immediately when full without
    /// inserting into `send_waiters` or the deadlock wait-graph (preventing ghost sends
    /// and waiter growth when polled without a registered cooperative task).
    pub fn try_send(self: &Arc<Self>, value: T) -> Result<bool, TaskError> {
        let wake_recv;
        let seq;
        {
            let mut st = self.lock_state();
            if st.closed {
                return Err(TaskError::ChannelClosed);
            }
            if st.buf.len() >= st.cap {
                return Ok(false);
            }
            st.buf.push_back(value);
            st.seq = st.seq.saturating_add(1);
            seq = st.seq;
            wake_recv = st.recv_waiters.pop_front();
            if let (Some(wg), Some(target)) = (&self.wait_graph, wake_recv) {
                wg.clear_waiting(target);
            }
        }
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
        Ok(true)
    }

    /// Attempt a non-blocking, non-enqueueing receive.
    ///
    /// Unlike [`Self::poll_recv`], returns `Ok(None)` immediately when empty and open
    /// without inserting into `recv_waiters` or the deadlock wait-graph.
    pub fn try_recv(self: &Arc<Self>) -> Result<Option<T>, TaskError> {
        let item: T;
        let seq: u64;
        let mut sender_event = None;
        {
            let mut st = self.lock_state();
            if let Some(v) = st.buf.pop_front() {
                item = v;
                st.seq = st.seq.saturating_add(1);
                seq = st.seq;
                if let Some((sid, sval)) = st.send_waiters.pop_front() {
                    st.buf.push_back(sval);
                    st.seq = st.seq.saturating_add(1);
                    let sseq = st.seq;
                    st.send_results.insert(sid, Ok(()));
                    sender_event = Some((sid, sseq));
                }
                if let (Some(wg), Some((sid, _))) = (&self.wait_graph, sender_event) {
                    wg.clear_waiting(sid);
                }
            } else if st.closed {
                return Err(TaskError::ChannelClosed);
            } else {
                return Ok(None);
            }
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::ChanRecv {
                sync_id: self.id.0,
                task_id: TaskId(0),
                seq,
            });
            if let Some((sid, sseq)) = sender_event {
                h(RuntimeEvent::ChanSend {
                    sync_id: self.id.0,
                    task_id: sid,
                    seq: sseq,
                });
            }
        }
        if let (Some((sid, _)), Some(w)) = (sender_event, &self.wake) {
            w(sid);
        }
        Ok(Some(item))
    }

    /// Return `(send_waiters, recv_waiters)` counts currently parked on this channel.
    pub fn waiter_counts(&self) -> (usize, usize) {
        let st = self.lock_state();
        (st.send_waiters.len(), st.recv_waiters.len())
    }

    /// Remove a cancelled or finished task from channel wait queues.
    fn remove_waiter(&self, task_id: TaskId) {
        let mut st = self.lock_state();
        st.send_waiters.retain(|(id, _)| *id != task_id);
        st.recv_waiters.retain(|id| *id != task_id);
        st.send_results.remove(&task_id);
    }

    /// Collect the outcome of a previously parked `poll_send(task_id, value)`.
    pub fn take_send_result(&self, task_id: TaskId) -> Option<Result<(), TaskError>> {
        self.lock_state().send_results.remove(&task_id)
    }

    /// Close the channel and wake every parked sender and receiver.
    pub fn close(&self, by_task: Option<TaskId>) {
        let (senders, receivers, seq);
        {
            let mut st = self.lock_state();
            if st.closed {
                return;
            }
            st.closed = true;
            st.seq = st.seq.saturating_add(1);
            seq = st.seq;
            senders = st.send_waiters.drain(..).map(|(id, _)| id).collect::<Vec<_>>();
            for &sid in &senders {
                st.send_results.insert(sid, Err(TaskError::ChannelClosed));
            }
            receivers = st.recv_waiters.drain(..).collect::<Vec<_>>();
            if let Some(wg) = &self.wait_graph {
                for &id in senders.iter().chain(receivers.iter()) {
                    wg.clear_waiting(id);
                }
            }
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
    }

    /// Current buffered item count.
    pub fn len(&self) -> usize {
        self.lock_state().buf.len()
    }

    /// True if no items are buffered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of tasks currently parked waiting to send or receive.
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

impl<T: Send + 'static> Lock<T> {
    /// Create a fair ticket lock protecting `data`.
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
                data,
            }),
            wake,
            wait_graph,
            hook,
        })
    }

    /// Return this lock's unique resource ID.
    pub fn id(&self) -> SyncId {
        self.id
    }

    /// Attempt to acquire the lock in FIFO ticket order. Returns `true` if acquired,
    /// or `false` if parked waiting for the current holder.
    ///
    /// Lock order is strictly `lock.state -> wait_graph.inner` to prevent phantom wait edges.
    pub fn poll_acquire(self: &Arc<Self>, task_id: TaskId) -> bool {
        let ticket;
        {
            let mut st = self.lock_state();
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
                return false;
            }
        }
        if let Some(h) = &self.hook {
            h(RuntimeEvent::LockAcquire {
                sync_id: self.id.0,
                task_id,
                ticket,
            });
        }
        true
    }

    /// Remove a cancelled or finished task from the FIFO queue and wake the next waiter
    /// if the lock is currently unowned.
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

    /// Run `f` with exclusive mutable access if `task_id` currently owns the lock.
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

    /// Release the lock held by `task_id` and wake the next FIFO waiter.
    pub fn release(&self, task_id: TaskId) -> Result<(), TaskError> {
        let released_ticket;
        let next_waiter;
        {
            let mut st = self.lock_state();
            match st.owner {
                Some((owner, ticket)) if owner == task_id => {
                    released_ticket = ticket;
                    st.owner = None;
                    next_waiter = st.waiters.front().map(|&(id, _)| id);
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
        if let (Some(target), Some(w)) = (next_waiter, &self.wake) {
            w(target);
        }
        Ok(())
    }

    /// Inspect protected data (intended for post-join verification).
    pub fn inspect<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let st = self.lock_state();
        f(&st.data)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, LockState<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}
