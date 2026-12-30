//! Record-and-replay multicore synchronization primitives (`Mutex`, `Channel`, `AtomicU64`,
//! `Barrier`, `Clock`) sharing a single program path across free recording and any-core replay.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::recorder::CoreRecorder;
use super::replay::ReplayCursor;
use super::{ReplayMismatch, SyncEvent, SyncKind, SyncOutcome};

/// Cooperative yield result returned by primitives during any-core replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskYield<T> {
    Ready(T),
    Wait,
    Diverged(ReplayMismatch),
}

/// Shared execution environment handed to a task step in either record or replay mode.
pub enum SyncRuntime<'r, 'a> {
    Record(&'r mut CoreRecorder),
    Replay(&'r mut ReplayContext<'r, 'a>),
}

/// Replay state wrapping a shared [`ReplayCursor`] for one logical core slot.
pub struct ReplayContext<'r, 'a> {
    pub core_slot: usize,
    pub cursor: &'r mut ReplayCursor<'a>,
}

/// Recorded/replayed channel transfer result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChanSendStatus {
    Ok,
    Full,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChanRecvStatus<T> {
    Item { msg_id: u64, value: T },
    Empty,
    Closed,
}

struct ChanInner<T> {
    cap: usize,
    closed: bool,
    next_seq: u64,
    queue: VecDeque<(u64, T, u32, u64)>,
}

/// Bounded MPMC channel logging exact message IDs, nonblocking outcomes, and sender edges.
pub struct RecordedChannel<T> {
    resource_id: u32,
    inner: Mutex<ChanInner<T>>,
}

impl<T> RecordedChannel<T> {
    pub fn new(resource_id: u32, cap: usize) -> Self {
        Self {
            resource_id,
            inner: Mutex::new(ChanInner {
                cap,
                closed: false,
                next_seq: 1,
                queue: VecDeque::new(),
            }),
        }
    }

    pub fn try_send(
        &self,
        rt: &mut SyncRuntime<'_, '_>,
        task_id: u32,
        msg_id: u64,
        value: T,
    ) -> TaskYield<Result<(), (ChanSendStatus, T)>> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                if g.closed {
                    rec.record(
                        task_id,
                        self.resource_id,
                        seq,
                        SyncKind::ChanTrySend,
                        SyncOutcome::Closed,
                        msg_id,
                        0,
                        None,
                    );
                    return TaskYield::Ready(Err((ChanSendStatus::Closed, value)));
                }
                if g.queue.len() >= g.cap {
                    rec.record(
                        task_id,
                        self.resource_id,
                        seq,
                        SyncKind::ChanTrySend,
                        SyncOutcome::Full,
                        msg_id,
                        0,
                        None,
                    );
                    return TaskYield::Ready(Err((ChanSendStatus::Full, value)));
                }
                let pt = rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::ChanTrySend,
                    SyncOutcome::Ok,
                    msg_id,
                    0,
                    None,
                );
                g.queue.push_back((msg_id, value, pt.core_id, pt.core_seq));
                TaskYield::Ready(Ok(()))
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::ChanTrySend) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::ChanTrySend) {
                    return TaskYield::Diverged(m);
                }
                if ev.value != 0 {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        ev.value.to_string(),
                        "0".to_owned(),
                        "unexpected non-zero value on ChanTrySend",
                    ));
                }
                if ev.msg_id != msg_id {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "msg_id",
                        ev.msg_id.to_string(),
                        msg_id.to_string(),
                        "channel try_send msg_id differed on replay",
                    ));
                }
                let outcome = ev.outcome;
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let res = match outcome {
                    SyncOutcome::Ok => {
                        if g.closed || g.queue.len() >= g.cap {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "outcome",
                                "Ok".to_owned(),
                                if g.closed { "Closed" } else { "Full" }.to_owned(),
                                "channel state disagreed with recorded ChanTrySend::Ok",
                            ));
                        }
                        g.queue.push_back((msg_id, value, ev.core_id, ev.core_seq));
                        Ok(())
                    }
                    SyncOutcome::Full => {
                        if g.closed || g.queue.len() < g.cap {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "outcome",
                                "Full".to_owned(),
                                if g.closed { "Closed" } else { "NotFull" }.to_owned(),
                                "channel state disagreed with recorded ChanTrySend::Full",
                            ));
                        }
                        Err((ChanSendStatus::Full, value))
                    }
                    SyncOutcome::Closed => {
                        if !g.closed {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "outcome",
                                "Closed".to_owned(),
                                "Open".to_owned(),
                                "channel state disagreed with recorded ChanTrySend::Closed",
                            ));
                        }
                        Err((ChanSendStatus::Closed, value))
                    }
                    other => {
                        return TaskYield::Diverged(mismatch(
                            ev,
                            "outcome",
                            format!("{other:?}"),
                            "Ok|Full|Closed".to_owned(),
                            "invalid outcome for ChanTrySend",
                        ));
                    }
                };
                drop(g);
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(res)
            }
        }
    }

    pub fn try_recv(
        &self,
        rt: &mut SyncRuntime<'_, '_>,
        task_id: u32,
    ) -> TaskYield<ChanRecvStatus<T>> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                if let Some((msg_id, value, dep_core, dep_seq)) = g.queue.pop_front() {
                    rec.record(
                        task_id,
                        self.resource_id,
                        seq,
                        SyncKind::ChanTryRecv,
                        SyncOutcome::Ok,
                        msg_id,
                        0,
                        Some((dep_core, dep_seq)),
                    );
                    TaskYield::Ready(ChanRecvStatus::Item { msg_id, value })
                } else if g.closed {
                    rec.record(
                        task_id,
                        self.resource_id,
                        seq,
                        SyncKind::ChanTryRecv,
                        SyncOutcome::Closed,
                        0,
                        0,
                        None,
                    );
                    TaskYield::Ready(ChanRecvStatus::Closed)
                } else {
                    rec.record(
                        task_id,
                        self.resource_id,
                        seq,
                        SyncKind::ChanTryRecv,
                        SyncOutcome::Empty,
                        0,
                        0,
                        None,
                    );
                    TaskYield::Ready(ChanRecvStatus::Empty)
                }
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::ChanTryRecv) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::ChanTryRecv) {
                    return TaskYield::Diverged(m);
                }
                if ev.value != 0 {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        ev.value.to_string(),
                        "0".to_owned(),
                        "unexpected non-zero value on ChanTryRecv",
                    ));
                }
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let res = match ev.outcome {
                    SyncOutcome::Ok => {
                        let Some((msg_id, value, _, _)) = g.queue.pop_front() else {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "msg_id",
                                ev.msg_id.to_string(),
                                "empty_queue".to_owned(),
                                "recorded message not queued at ChanTryRecv",
                            ));
                        };
                        if msg_id != ev.msg_id {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "msg_id",
                                ev.msg_id.to_string(),
                                msg_id.to_string(),
                                "head of channel disagreed with recorded msg_id (E02)",
                            ));
                        }
                        ChanRecvStatus::Item { msg_id, value }
                    }
                    SyncOutcome::Empty => {
                        if ev.msg_id != 0 {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "msg_id",
                                ev.msg_id.to_string(),
                                "0".to_owned(),
                                "unexpected non-zero msg_id on ChanTryRecv::Empty",
                            ));
                        }
                        if g.closed || !g.queue.is_empty() {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "outcome",
                                "Empty".to_owned(),
                                if g.closed { "Closed" } else { "NonEmpty" }.to_owned(),
                                "channel state disagreed with recorded ChanTryRecv::Empty",
                            ));
                        }
                        ChanRecvStatus::Empty
                    }
                    SyncOutcome::Closed => {
                        if ev.msg_id != 0 {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "msg_id",
                                ev.msg_id.to_string(),
                                "0".to_owned(),
                                "unexpected non-zero msg_id on ChanTryRecv::Closed",
                            ));
                        }
                        if !g.closed || !g.queue.is_empty() {
                            return TaskYield::Diverged(mismatch(
                                ev,
                                "outcome",
                                "Closed".to_owned(),
                                "OpenOrNonEmpty".to_owned(),
                                "channel state disagreed with recorded ChanTryRecv::Closed",
                            ));
                        }
                        ChanRecvStatus::Closed
                    }
                    other => {
                        return TaskYield::Diverged(mismatch(
                            ev,
                            "outcome",
                            format!("{other:?}"),
                            "Ok|Empty|Closed".to_owned(),
                            "invalid outcome for ChanTryRecv",
                        ));
                    }
                };
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(res)
            }
        }
    }

    pub fn close(&self, rt: &mut SyncRuntime<'_, '_>, task_id: u32) -> TaskYield<()> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                g.closed = true;
                rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::ChanClose,
                    SyncOutcome::Ok,
                    0,
                    0,
                    None,
                );
                TaskYield::Ready(())
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::ChanClose) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::ChanClose) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_ok_zero(ev, "ChanClose") {
                    return TaskYield::Diverged(m);
                }
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(())
            }
        }
    }
}

/// Replay-side channel helper matching [`RecordedChannel`]'s state representation.
pub type ReplayChannelState<T> = RecordedChannel<T>;

struct MutexInner<T> {
    value: T,
    next_seq: u64,
    last_release: Option<(u32, u64)>,
}

/// Ticketed mutex logging acquire/release linearization order and `try_lock` contention.
pub struct RecordedMutex<T> {
    resource_id: u32,
    inner: Mutex<MutexInner<T>>,
}

impl<T> RecordedMutex<T> {
    pub fn new(resource_id: u32, value: T) -> Self {
        Self {
            resource_id,
            inner: Mutex::new(MutexInner {
                value,
                next_seq: 1,
                last_release: None,
            }),
        }
    }

    /// Runs `f` while holding the recorded lock; in replay mode yields cleanly if another
    /// core holds an earlier ticket (never deadlocks even when `replay_cores < recorded_cores`).
    pub fn with_lock<R>(
        &self,
        rt: &mut SyncRuntime<'_, '_>,
        task_id: u32,
        f: impl FnOnce(&mut T) -> R,
    ) -> TaskYield<R> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let acq_seq = g.next_seq;
                g.next_seq += 1;
                let dep = g.last_release;
                let acq_pt = rec.record(
                    task_id,
                    self.resource_id,
                    acq_seq,
                    SyncKind::LockAcquire,
                    SyncOutcome::Ok,
                    0,
                    0,
                    dep,
                );
                let out = f(&mut g.value);
                let rel_seq = g.next_seq;
                g.next_seq += 1;
                let rel_pt = rec.record(
                    task_id,
                    self.resource_id,
                    rel_seq,
                    SyncKind::LockRelease,
                    SyncOutcome::Ok,
                    0,
                    0,
                    Some((acq_pt.core_id, acq_pt.core_seq)),
                );
                g.last_release = Some((rel_pt.core_id, rel_pt.core_seq));
                TaskYield::Ready(out)
            }
            SyncRuntime::Replay(ctx) => {
                let acq = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::LockAcquire) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(acq, self.resource_id, task_id, SyncKind::LockAcquire) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_ok_zero(acq, "LockAcquire") {
                    return TaskYield::Diverged(m);
                }
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let out = f(&mut g.value);
                drop(g);
                // Immediately advance the paired release (atomic critical section in cooperative replay).
                let Some(rel) = ctx.cursor.peek_if_ready(ctx.core_slot) else {
                    return TaskYield::Diverged(ReplayMismatch {
                        core_id: acq.core_id,
                        core_seq: acq.core_seq + 1,
                        resource_id: self.resource_id,
                        resource_seq: acq.resource_seq + 1,
                        field: "lock_release".to_owned(),
                        expected: "ready paired LockRelease".to_owned(),
                        actual: "blocked".to_owned(),
                        detail: "lock acquire was not immediately followed by its release ticket"
                            .to_owned(),
                    });
                };
                if let Some(m) = check_op(rel, self.resource_id, task_id, SyncKind::LockRelease) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_ok_zero(rel, "LockRelease") {
                    return TaskYield::Diverged(m);
                }
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(out)
            }
        }
    }

    pub fn snapshot(&self) -> T
    where
        T: Clone,
    {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).value.clone()
    }
}

pub type ReplayMutexState<T> = RecordedMutex<T>;

struct AtomicInner {
    val: u64,
    next_seq: u64,
    last_write: Option<(u32, u64)>,
}

/// Linearized atomic `u64` recording exact observed values and reads-from edges without tearing.
pub struct RecordedAtomicU64 {
    resource_id: u32,
    inner: Mutex<AtomicInner>,
}

impl RecordedAtomicU64 {
    pub fn new(resource_id: u32, initial: u64) -> Self {
        Self {
            resource_id,
            inner: Mutex::new(AtomicInner {
                val: initial,
                next_seq: 1,
                last_write: None,
            }),
        }
    }

    pub fn load(&self, rt: &mut SyncRuntime<'_, '_>, task_id: u32) -> TaskYield<u64> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                let v = g.val;
                rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::AtomicLoad,
                    SyncOutcome::Value(v),
                    0,
                    v,
                    g.last_write,
                );
                TaskYield::Ready(v)
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::AtomicLoad) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::AtomicLoad) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_value_outcome(ev, "AtomicLoad") {
                    return TaskYield::Diverged(m);
                }
                let v = ev.value;
                let actual = self.inner.lock().unwrap_or_else(|e| e.into_inner()).val;
                if actual != v {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        v.to_string(),
                        actual.to_string(),
                        "atomic load observed different value on replay",
                    ));
                }
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(v)
            }
        }
    }

    pub fn store(&self, rt: &mut SyncRuntime<'_, '_>, task_id: u32, val: u64) -> TaskYield<()> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                let dep = g.last_write;
                g.val = val;
                let pt = rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::AtomicStore,
                    SyncOutcome::Value(val),
                    0,
                    val,
                    dep,
                );
                g.last_write = Some((pt.core_id, pt.core_seq));
                TaskYield::Ready(())
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::AtomicStore) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::AtomicStore) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_value_outcome(ev, "AtomicStore") {
                    return TaskYield::Diverged(m);
                }
                if ev.value != val {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        ev.value.to_string(),
                        val.to_string(),
                        "atomic store value differed on replay",
                    ));
                }
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).val = val;
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(())
            }
        }
    }

    pub fn fetch_add(&self, rt: &mut SyncRuntime<'_, '_>, task_id: u32, delta: u64) -> TaskYield<u64> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let seq = g.next_seq;
                g.next_seq += 1;
                let dep = g.last_write;
                let prev = g.val;
                g.val = prev.wrapping_add(delta);
                let pt = rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::AtomicRmw,
                    SyncOutcome::Value(prev),
                    0,
                    prev,
                    dep,
                );
                g.last_write = Some((pt.core_id, pt.core_seq));
                TaskYield::Ready(prev)
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::AtomicRmw) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::AtomicRmw) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_value_outcome(ev, "AtomicRmw") {
                    return TaskYield::Diverged(m);
                }
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if g.val != ev.value {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        ev.value.to_string(),
                        g.val.to_string(),
                        "atomic fetch_add observed different prior value on replay",
                    ));
                }
                let prev = g.val;
                g.val = prev.wrapping_add(delta);
                drop(g);
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(prev)
            }
        }
    }

    pub fn current(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).val
    }
}

struct BarrierInner {
    parties: usize,
    epoch: u64,
    arrived: usize,
    next_seq: u64,
    last_arrival: Option<(u32, u64)>,
}

/// Generation barrier logging arrival sequence and chaining happens-before edges per epoch.
pub struct RecordedBarrier {
    resource_id: u32,
    inner: Mutex<BarrierInner>,
    cv: std::sync::Condvar,
}

impl RecordedBarrier {
    pub fn new(resource_id: u32, parties: usize) -> Self {
        Self {
            resource_id,
            inner: Mutex::new(BarrierInner {
                parties,
                epoch: 1,
                arrived: 0,
                next_seq: 1,
                last_arrival: None,
            }),
            cv: std::sync::Condvar::new(),
        }
    }

    /// Waits for all `parties` in record mode; in replay mode enforces arrival order without
    /// blocking any worker slot (releasing everyone once the recorded epoch completes).
    pub fn wait(&self, rt: &mut SyncRuntime<'_, '_>, task_id: u32) -> TaskYield<u64> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let my_epoch = g.epoch;
                let seq = g.next_seq;
                g.next_seq += 1;
                let dep = g.last_arrival;
                let pt = rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::Barrier,
                    SyncOutcome::Value(my_epoch),
                    0,
                    my_epoch,
                    dep,
                );
                g.last_arrival = Some((pt.core_id, pt.core_seq));
                g.arrived += 1;
                if g.arrived == g.parties {
                    g.arrived = 0;
                    g.epoch += 1;
                    self.cv.notify_all();
                } else {
                    while g.epoch == my_epoch {
                        g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                }
                TaskYield::Ready(my_epoch)
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::Barrier) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::Barrier) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_value_outcome(ev, "Barrier") {
                    return TaskYield::Diverged(m);
                }
                let epoch = ev.value;
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if epoch != g.epoch {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        epoch.to_string(),
                        g.epoch.to_string(),
                        "barrier epoch differed on replay",
                    ));
                }
                g.arrived += 1;
                if g.arrived == g.parties {
                    g.arrived = 0;
                    g.epoch += 1;
                }
                drop(g);
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(epoch)
            }
        }
    }
}

pub type ReplayBarrierState = RecordedBarrier;

/// Monotonic clock and deadline-expiry recorder/replayer (fixes E02 `deadline_cancel`).
pub struct RecordedClock {
    resource_id: u32,
    next_seq: Mutex<u64>,
}

impl RecordedClock {
    pub fn new(resource_id: u32) -> Self {
        Self {
            resource_id,
            next_seq: Mutex::new(1),
        }
    }

    pub fn read_now(
        &self,
        rt: &mut SyncRuntime<'_, '_>,
        task_id: u32,
        live_now_ns: u64,
    ) -> TaskYield<u64> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut seq_g = self.next_seq.lock().unwrap_or_else(|e| e.into_inner());
                let seq = *seq_g;
                *seq_g += 1;
                drop(seq_g);
                rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::ClockRead,
                    SyncOutcome::Value(live_now_ns),
                    0,
                    live_now_ns,
                    None,
                );
                TaskYield::Ready(live_now_ns)
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::ClockRead) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::ClockRead) {
                    return TaskYield::Diverged(m);
                }
                if let Some(m) = check_exact_value_outcome(ev, "ClockRead") {
                    return TaskYield::Diverged(m);
                }
                let val = ev.value;
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(val)
            }
        }
    }

    pub fn check_deadline(
        &self,
        rt: &mut SyncRuntime<'_, '_>,
        task_id: u32,
        deadline_ns: u64,
        live_now_ns: u64,
    ) -> TaskYield<bool> {
        match rt {
            SyncRuntime::Record(rec) => {
                let mut seq_g = self.next_seq.lock().unwrap_or_else(|e| e.into_inner());
                let seq = *seq_g;
                *seq_g += 1;
                drop(seq_g);
                let expired = live_now_ns >= deadline_ns;
                let outcome = if expired {
                    SyncOutcome::TimedOut
                } else {
                    SyncOutcome::Ok
                };
                rec.record(
                    task_id,
                    self.resource_id,
                    seq,
                    SyncKind::DeadlineCheck,
                    outcome,
                    0,
                    deadline_ns,
                    None,
                );
                TaskYield::Ready(expired)
            }
            SyncRuntime::Replay(ctx) => {
                let ev = match next_ready_or_eof(ctx, self.resource_id, task_id, SyncKind::DeadlineCheck) {
                    Ok(ev) => ev,
                    Err(y) => return y,
                };
                if let Some(m) = check_op(ev, self.resource_id, task_id, SyncKind::DeadlineCheck) {
                    return TaskYield::Diverged(m);
                }
                if ev.msg_id != 0 {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "msg_id",
                        ev.msg_id.to_string(),
                        "0".to_owned(),
                        "unexpected non-zero msg_id on DeadlineCheck",
                    ));
                }
                if ev.value != deadline_ns {
                    return TaskYield::Diverged(mismatch(
                        ev,
                        "value",
                        ev.value.to_string(),
                        deadline_ns.to_string(),
                        "deadline_ns differed on replay",
                    ));
                }
                let expired = match ev.outcome {
                    SyncOutcome::TimedOut => true,
                    SyncOutcome::Ok => false,
                    other => {
                        return TaskYield::Diverged(mismatch(
                            ev,
                            "outcome",
                            format!("{other:?}"),
                            "Ok|TimedOut".to_owned(),
                            "invalid outcome for DeadlineCheck",
                        ));
                    }
                };
                let _ = ctx.cursor.advance_next_ready(ctx.core_slot);
                TaskYield::Ready(expired)
            }
        }
    }
}

pub type ReplayClockState = RecordedClock;

fn next_ready_or_eof<'a, T>(
    ctx: &ReplayContext<'_, 'a>,
    resource_id: u32,
    task_id: u32,
    kind: SyncKind,
) -> Result<&'a SyncEvent, TaskYield<T>> {
    if ctx.cursor.is_core_done(ctx.core_slot) {
        return Err(TaskYield::Diverged(ReplayMismatch {
            core_id: ctx.cursor.core_id_for_slot(ctx.core_slot),
            core_seq: 0,
            resource_id,
            resource_seq: 0,
            field: "extra_event".to_owned(),
            expected: "end_of_stream".to_owned(),
            actual: format!("task {task_id} {}", kind.as_str()),
            detail: "replayed core emitted a sync event after its recorded stream ended".to_owned(),
        }));
    }
    match ctx.cursor.peek_if_ready(ctx.core_slot) {
        Some(ev) => Ok(ev),
        None => Err(TaskYield::Wait),
    }
}

fn check_exact_ok_zero(ev: &SyncEvent, label: &str) -> Option<ReplayMismatch> {
    if ev.outcome != SyncOutcome::Ok {
        return Some(mismatch(
            ev,
            "outcome",
            format!("{:?}", ev.outcome),
            "Ok".to_owned(),
            &format!("expected SyncOutcome::Ok for {label}"),
        ));
    }
    if ev.msg_id != 0 {
        return Some(mismatch(
            ev,
            "msg_id",
            ev.msg_id.to_string(),
            "0".to_owned(),
            &format!("unexpected non-zero msg_id on {label}"),
        ));
    }
    if ev.value != 0 {
        return Some(mismatch(
            ev,
            "value",
            ev.value.to_string(),
            "0".to_owned(),
            &format!("unexpected non-zero value on {label}"),
        ));
    }
    None
}

fn check_exact_value_outcome(ev: &SyncEvent, label: &str) -> Option<ReplayMismatch> {
    if ev.outcome != SyncOutcome::Value(ev.value) {
        return Some(mismatch(
            ev,
            "outcome",
            format!("{:?}", ev.outcome),
            format!("Value({})", ev.value),
            &format!("{label} outcome did not match recorded value"),
        ));
    }
    if ev.msg_id != 0 {
        return Some(mismatch(
            ev,
            "msg_id",
            ev.msg_id.to_string(),
            "0".to_owned(),
            &format!("unexpected non-zero msg_id on {label}"),
        ));
    }
    None
}

fn check_op(
    ev: &SyncEvent,
    resource_id: u32,
    task_id: u32,
    kind: SyncKind,
) -> Option<ReplayMismatch> {
    if ev.resource_id != resource_id {
        return Some(mismatch(
            ev,
            "resource_id",
            ev.resource_id.to_string(),
            resource_id.to_string(),
            "unexpected sync resource on replay",
        ));
    }
    if ev.task_id != task_id {
        return Some(mismatch(
            ev,
            "task_id",
            ev.task_id.to_string(),
            task_id.to_string(),
            "unexpected task_id on replay",
        ));
    }
    if ev.kind != kind {
        return Some(mismatch(
            ev,
            "kind",
            ev.kind.as_str().to_owned(),
            kind.as_str().to_owned(),
            "unexpected SyncKind on replay",
        ));
    }
    None
}

fn mismatch(
    ev: &SyncEvent,
    field: &str,
    expected: String,
    actual: String,
    detail: &str,
) -> ReplayMismatch {
    ReplayMismatch {
        core_id: ev.core_id,
        core_seq: ev.core_seq,
        resource_id: ev.resource_id,
        resource_seq: ev.resource_seq,
        field: field.to_owned(),
        expected,
        actual,
        detail: detail.to_owned(),
    }
}
