//! Deterministic cooperative task scheduler for `slime-vm`.
//!
//! Uses a cactus stack over `Vm::frames` so every ancestor frame index in
//! `RefTarget::Local { frame, .. }` remains strictly invariant for the entire
//! lifetime of every task. When a task parks, its own stack frames are encoded
//! into [`CompactFrameBuf`] (pin-free, ~1 KB target) and indexed in explicit
//! channel, lock, timer, socket, slot, and join wait sets.

use std::collections::{BTreeMap, VecDeque};

use slime_mir::{
    BlockId, FuncId, Place, Span, TrapCode, TrapOperandKind,
};

use crate::caps::CapabilityProvider;
use crate::conc::parked::{
    CompactFrameBuf, CompactRef, CompactTaskHeader, LockWithGuard, NetWaitArgs, ParkRequest,
    ParkedWaitKind, SlotArgs, SocketArgs, VmParkedBytesReport, WaitOutcome, WaitPayload,
    WaitState,
};
use crate::trace::WriteTraceHook;
use crate::value::{RefTarget, Value};
use crate::vm::{Vm, VmError};

/// Default cooperative step quantum used only when another task is runnable
/// (prevents busy-wait spin loops from starving siblings while keeping short
/// tasks atomic for dispatch-order exploration).
pub const DEFAULT_YIELD_QUANTUM: u64 = 256;

pub(crate) struct PendingStart {
    pub(crate) func_id: FuncId,
    pub(crate) context: u64,
    pub(crate) on_cancel: Option<FuncId>,
    pub(crate) discard: Option<FuncId>,
}

pub(crate) struct VmTask {
    pub(crate) parent: Option<u32>,
    pub(crate) scope_id: Option<u64>,
    pub(crate) base_depth: usize,
    /// Frame depth of this task when it last parked or spawned a child
    /// (invariant ancestor depth for `admit_dynamic_child`).
    pub(crate) top_depth: usize,
    pub(crate) started: bool,
    pub(crate) terminal: bool,
    pub(crate) cancelled: bool,
    pub(crate) is_slot_priority: bool,
    pub(crate) wait_kind: ParkedWaitKind,
    pub(crate) saved_frames: Option<CompactFrameBuf>,
    pub(crate) wait: Option<Box<WaitState>>,
    pub(crate) committed: Option<Box<WaitOutcome>>,
    pub(crate) pending_start: Option<Box<PendingStart>>,
    pub(crate) lock_guards: Option<Box<[LockWithGuard]>>,
    /// Only populated when a task terminates with a trap before joining.
    pub(crate) pending_trap: Option<i32>,
    /// True if a `NetWait` / `Socket` waiter was already polled at the current
    /// `net_progress_gen`.
    pub(crate) polled_at_gen: u64,
}

impl VmTask {
    fn new_root(_id: u32, base_depth: usize) -> Self {
        Self {
            parent: None,
            scope_id: None,
            base_depth,
            top_depth: base_depth,
            started: true,
            terminal: false,
            cancelled: false,
            is_slot_priority: false,
            wait_kind: ParkedWaitKind::None,
            saved_frames: None,
            wait: None,
            committed: None,
            pending_start: None,
            lock_guards: None,
            pending_trap: None,
            polled_at_gen: u64::MAX,
        }
    }

    fn new_child(
        parent: u32,
        scope_id: u64,
        base_depth: usize,
        start: PendingStart,
    ) -> Self {
        Self {
            parent: Some(parent),
            scope_id: Some(scope_id),
            base_depth,
            top_depth: base_depth,
            started: false,
            terminal: false,
            cancelled: false,
            is_slot_priority: false,
            wait_kind: ParkedWaitKind::None,
            saved_frames: None,
            wait: None,
            committed: None,
            pending_start: Some(Box::new(start)),
            lock_guards: None,
            pending_trap: None,
            polled_at_gen: u64::MAX,
        }
    }

    fn approx_parked_bytes(&self) -> usize {
        let frames = self.saved_frames.as_ref().map_or(0, |f| f.approx_heap_bytes());
        let wait = self.wait.as_ref().map_or(0, |w| {
            std::mem::size_of::<WaitState>() + w.approx_heap_bytes()
        });
        let committed = self
            .committed
            .as_ref()
            .map_or(0, |_| std::mem::size_of::<WaitOutcome>());
        let guards = self.lock_guards.as_ref().map_or(0, |g| {
            g.len() * std::mem::size_of::<LockWithGuard>()
                + g.iter().map(LockWithGuard::approx_heap_bytes).sum::<usize>()
        });
        let pending = self
            .pending_start
            .as_ref()
            .map_or(0, |_| std::mem::size_of::<PendingStart>());
        std::mem::size_of::<CompactTaskHeader>() + frames + wait + committed + guards + pending
    }
}

pub(crate) struct VmSchedScope {
    pub(crate) owner_task: u32,
    pub(crate) limit: Option<usize>,
    pub(crate) running_limit: Option<usize>,
    pub(crate) deadline_ns: Option<u64>,
    pub(crate) timed_out: bool,
    pub(crate) live: usize,
    pub(crate) admitted: u64,
    pub(crate) completed: usize,
    pub(crate) cancelled_count: usize,
    pub(crate) cancelled: bool,
    pub(crate) traps: BTreeMap<u32, i32>,
    pub(crate) child_tasks: Vec<u32>,
    pub(crate) pending_admission: VecDeque<u32>,
    pub(crate) join_waiters: Vec<u32>,
    /// Armed `(task_id, on_cancel_fn, context)` pairs in start order.
    pub(crate) cleanups: Vec<(u32, FuncId, u64)>,
    pub(crate) cleanups_run: bool,
}

impl VmSchedScope {
    pub(crate) fn new(owner_task: u32, limit: Option<usize>) -> Self {
        Self {
            owner_task,
            limit,
            running_limit: None,
            deadline_ns: None,
            timed_out: false,
            live: 0,
            admitted: 0,
            completed: 0,
            cancelled_count: 0,
            cancelled: false,
            traps: BTreeMap::new(),
            child_tasks: Vec::new(),
            pending_admission: VecDeque::new(),
            join_waiters: Vec::new(),
            cleanups: Vec::new(),
            cleanups_run: false,
        }
    }
}

pub(crate) struct VmScheduler {
    pub(crate) root_task: u32,
    pub(crate) active_task: u32,
    pub(crate) tasks: BTreeMap<u32, VmTask>,
    pub(crate) scopes: BTreeMap<u64, VmSchedScope>,
    /// Ready task IDs in deterministic FIFO / schedule-selectable order.
    pub(crate) ready: VecDeque<u32>,
    /// Slot-woken parents admitted ahead of sibling dispatch to preserve
    /// source-order admission ("next spawn admitted before parent continues").
    pub(crate) priority_ready: VecDeque<u32>,
    /// Pending deadlines ordered by `(deadline_ns, task_id)`.
    pub(crate) timers: BTreeMap<(u64, u32), ParkedWaitKind>,
    /// Parked socket / `Net.wait` task IDs.
    pub(crate) net_waiters: Vec<u32>,
    /// Parked `Net.wait` tasks watching specific channel handles.
    pub(crate) chan_net_waiters: BTreeMap<u64, Vec<u32>>,
    pub(crate) net_progress_gen: u64,
    /// Tasks that yielded at quantum expiry in the current fairness round.
    /// When non-empty, `pick_next_ready_task` schedules across all depths so
    /// spinning nested children cannot starve shallower senders.
    pub(crate) quantum_yielded: Vec<u32>,
    pub(crate) virtual_now_ns: u64,
    pub(crate) yield_quantum: u64,
    pub(crate) parked_bytes_report: VmParkedBytesReport,
    /// Temporary `next_scope_id` for `TaskScopeRun` scopes (`u64::MAX` downwards
    /// so they never collide with `Vm::next_sync_id`).
    pub(crate) next_inline_scope: u64,
}

impl VmScheduler {
    pub(crate) fn new(root_task: u32, entry_depth: usize, initial_now_ns: u64) -> Self {
        let mut tasks = BTreeMap::new();
        tasks.insert(root_task, VmTask::new_root(root_task, entry_depth));
        Self {
            root_task,
            active_task: root_task,
            tasks,
            scopes: BTreeMap::new(),
            ready: VecDeque::new(),
            priority_ready: VecDeque::new(),
            timers: BTreeMap::new(),
            net_waiters: Vec::new(),
            chan_net_waiters: BTreeMap::new(),
            net_progress_gen: 1,
            quantum_yielded: Vec::new(),
            virtual_now_ns: initial_now_ns,
            yield_quantum: DEFAULT_YIELD_QUANTUM,
            parked_bytes_report: VmParkedBytesReport {
                header_bytes: std::mem::size_of::<CompactTaskHeader>(),
                max_bytes_by_kind: [0; ParkedWaitKind::COUNT],
            },
            next_inline_scope: u64::MAX - 1,
        }
    }

    fn alloc_inline_scope_id(&mut self) -> u64 {
        let id = self.next_inline_scope;
        self.next_inline_scope -= 1;
        id
    }

    pub(crate) fn record_parked_bytes(&mut self, tid: u32, kind: ParkedWaitKind) {
        if let Some(t) = self.tasks.get(&tid) {
            let bytes = t.approx_parked_bytes();
            let slot = &mut self.parked_bytes_report.max_bytes_by_kind[kind as usize];
            if bytes > *slot {
                *slot = bytes;
            }
        }
    }

    fn has_other_runnable(&self) -> bool {
        !self.priority_ready.is_empty() || !self.ready.is_empty()
    }

    fn remove_timer(&mut self, tid: u32, deadline_ns: u64) {
        if deadline_ns != u64::MAX {
            self.timers.remove(&(deadline_ns, tid));
        }
    }

    fn remove_net_waiter(&mut self, tid: u32, chan: Option<u64>) {
        self.net_waiters.retain(|&id| id != tid);
        if let Some(ch) = chan {
            if let Some(list) = self.chan_net_waiters.get_mut(&ch) {
                list.retain(|&id| id != tid);
                if list.is_empty() {
                    self.chan_net_waiters.remove(&ch);
                }
            }
        }
    }

    fn ancestor_chain(&self, mut tid: u32) -> Vec<u32> {
        let mut chain = Vec::new();
        loop {
            chain.push(tid);
            match self.tasks.get(&tid).and_then(|t| t.parent) {
                Some(p) => tid = p,
                None => break,
            }
        }
        chain.reverse();
        chain
    }

    pub(crate) fn commit_outcome(&mut self, tid: u32, outcome: WaitOutcome) -> bool {
        let Some(task) = self.tasks.get_mut(&tid) else {
            return false;
        };
        if task.committed.is_some() {
            return false;
        }
        let Some(wait) = task.wait.take() else {
            return false;
        };
        let dl = wait.deadline_ns;
        let kind = wait.kind;
        let chan_opt = match &wait.payload {
            WaitPayload::NetWait(nw) => Some(nw.chan),
            _ => None,
        };
        let select_chans = match &wait.payload {
            WaitPayload::Select(chans) => Some(chans.clone()),
            _ => None,
        };
        task.committed = Some(Box::new(outcome));
        task.wait = Some(wait);
        task.wait_kind = ParkedWaitKind::None;
        self.remove_timer(tid, dl);
        if matches!(kind, ParkedWaitKind::Socket | ParkedWaitKind::NetWait) {
            self.remove_net_waiter(tid, chan_opt);
        } else if let Some(chans) = select_chans {
            for ch in chans {
                if ch != 0 {
                    if let Some(list) = self.chan_net_waiters.get_mut(&ch) {
                        list.retain(|&id| id != tid);
                    }
                }
            }
        }
        if kind == ParkedWaitKind::Slot || kind == ParkedWaitKind::Join {
            if let Some(t) = self.tasks.get_mut(&tid) {
                t.is_slot_priority = true;
            }
            if !self.priority_ready.contains(&tid) {
                self.priority_ready.push_back(tid);
            }
        } else if !self.ready.contains(&tid) {
            self.ready.push_back(tid);
        }
        true
    }
}

pub(crate) enum StepOutcome {
    Continue,
    Returned(Value),
    Parked(Box<ParkRequest>),
}

impl<'m> Vm<'m> {
    /// Current monotonic timestamp in nanoseconds for cooperative wait checks.
    pub(crate) fn current_now_ns(&mut self, caps: &mut dyn CapabilityProvider) -> (u64, bool) {
        if let Some(now) = caps.clock_now_ns() {
            return (now, caps.is_virtual_clock());
        }
        let vnow = self
            .scheduler
            .as_ref()
            .map_or(self.virtual_now_ns, |s| s.virtual_now_ns);
        (vnow, true)
    }

    /// Enable an explicit virtual clock starting at `start_ns` when the
    /// capability provider does not supply its own clock.
    pub fn set_virtual_clock_ns(&mut self, start_ns: u64) {
        self.virtual_now_ns = start_ns;
        if let Some(sched) = &mut self.scheduler {
            sched.virtual_now_ns = start_ns;
        }
    }

    /// Returns peak parked-task byte measurements recorded per wait kind on
    /// this VM instance (updated whenever a task parks).
    pub fn parked_wait_bytes(&self) -> VmParkedBytesReport {
        self.last_parked_bytes.clone()
    }

    /// Notify parked `NetWait` and `Socket` waiters that channel or network
    /// state changed so they re-probe cooperatively on the next scheduler tick.
    pub(crate) fn notify_chan_activity(&mut self, chan: u64) {
        let Some(mut sched) = self.scheduler.take() else {
            return;
        };
        if let Some(waiters) = sched.chan_net_waiters.remove(&chan) {
            for tid in waiters {
                let select_idx = sched.tasks.get(&tid).and_then(|t| {
                    if t.committed.is_some() || t.wait_kind != ParkedWaitKind::Select {
                        return None;
                    }
                    let w = t.wait.as_ref()?;
                    let WaitPayload::Select(chans) = &w.payload else { return None };
                    chans.iter().position(|&c| c == chan).map(|i| i as i32)
                });
                if let Some(idx) = select_idx {
                    sched.commit_outcome(tid, WaitOutcome::ChanSelectReady(idx));
                    continue;
                }
                if let Some(t) = sched.tasks.get_mut(&tid) {
                    if t.committed.is_none() && t.wait_kind == ParkedWaitKind::NetWait {
                        t.polled_at_gen = 0;
                        if !sched.ready.contains(&tid) {
                            sched.ready.push_back(tid);
                        }
                    }
                }
            }
        }
        sched.net_progress_gen = sched.net_progress_gen.wrapping_add(1).max(1);
        self.scheduler = Some(sched);
    }

    pub(crate) fn notify_net_activity(&mut self) {
        let Some(sched) = self.scheduler.as_mut() else {
            return;
        };
        sched.net_progress_gen = sched.net_progress_gen.wrapping_add(1).max(1);
        let gen = sched.net_progress_gen;
        for &tid in &sched.net_waiters {
            if let Some(t) = sched.tasks.get_mut(&tid) {
                if t.committed.is_none() && t.polled_at_gen != gen && !sched.ready.contains(&tid) {
                    sched.ready.push_back(tid);
                }
            }
        }
    }

    /// Ensure `self.scheduler` is active and drive the cooperative event loop
    /// starting with an initial `ParkRequest` from the current active task.
    pub(crate) fn drive_park(
        &mut self,
        entry_depth: usize,
        initial: ParkRequest,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let owns_scheduler = self.scheduler.is_none();
        if owns_scheduler {
            let (now, _) = self.current_now_ns(caps);
            self.scheduler = Some(Box::new(VmScheduler::new(self.task_id, entry_depth, now)));
        }
        let result = self.run_scheduler_loop(entry_depth, initial, caps, tracer);
        if owns_scheduler {
            if let Some(sched) = self.scheduler.take() {
                self.virtual_now_ns = sched.virtual_now_ns;
                for i in 0..ParkedWaitKind::COUNT {
                    if sched.parked_bytes_report.max_bytes_by_kind[i]
                        > self.last_parked_bytes.max_bytes_by_kind[i]
                    {
                        self.last_parked_bytes.max_bytes_by_kind[i] =
                            sched.parked_bytes_report.max_bytes_by_kind[i];
                    }
                }
                self.last_parked_bytes.header_bytes = sched.parked_bytes_report.header_bytes;
            }
            self.frames.truncate(entry_depth);
        }
        result
    }

    /// Ensure a dynamic `VmSchedScope` exists for `sid`.
    pub(crate) fn ensure_sched_scope(&mut self, sid: u64) {
        let owner = self.task_id;
        let limit = self.task_scopes.get(&sid).and_then(|s| s.limit);
        let rlim = self.task_scopes.get(&sid).and_then(|s| s.running_limit);
        let dl = self.task_scopes.get(&sid).and_then(|s| s.deadline_ns);
        if let Some(sched) = self.scheduler.as_mut() {
            let entry = sched
                .scopes
                .entry(sid)
                .or_insert_with(|| VmSchedScope::new(owner, limit));
            entry.limit = limit;
            entry.running_limit = rlim;
            entry.deadline_ns = dl;
        }
    }

    /// Register a `LockWithGuard` on the active task so callbacks can park
    /// freely while releasing the lock on return, trap, or cancellation.
    pub(crate) fn push_lock_guard(&mut self, guard: LockWithGuard) {
        if let Some(sched) = self.scheduler.as_mut() {
            let tid = sched.active_task;
            if let Some(task) = sched.tasks.get_mut(&tid) {
                let mut vec = task.lock_guards.take().map(Vec::from).unwrap_or_default();
                vec.push(guard);
                task.lock_guards = Some(vec.into_boxed_slice());
            }
        }
    }

    /// True if a `LockWithGuard` sits at the given call-stack depth on the
    /// active task.
    pub(crate) fn has_lock_guard_at(&self, depth_after_pop: usize) -> bool {
        self.scheduler
            .as_ref()
            .and_then(|s| s.tasks.get(&s.active_task))
            .and_then(|t| t.lock_guards.as_ref())
            .is_some_and(|g| g.last().is_some_and(|x| x.frame_depth == depth_after_pop))
    }

    pub(crate) fn maybe_pop_lock_guard(
        &mut self,
        depth_after_pop: usize,
    ) -> Option<LockWithGuard> {
        let sched = self.scheduler.as_mut()?;
        let tid = sched.active_task;
        let task = sched.tasks.get_mut(&tid)?;
        let guards = task.lock_guards.as_ref()?;
        if guards.last().is_some_and(|g| g.frame_depth == depth_after_pop) {
            let mut vec = task.lock_guards.take().map(Vec::from).unwrap_or_default();
            let popped = vec.pop();
            if !vec.is_empty() {
                task.lock_guards = Some(vec.into_boxed_slice());
            }
            popped
        } else {
            None
        }
    }

    pub(crate) fn pop_lock_acquire_guard(&mut self, lock_id: u64) {
        let Some(sched) = self.scheduler.as_mut() else {
            return;
        };
        let tid = sched.active_task;
        let Some(task) = sched.tasks.get_mut(&tid) else {
            return;
        };
        let Some(guards) = task.lock_guards.as_ref() else {
            return;
        };
        if let Some(pos) = guards
            .iter()
            .rposition(|g| g.lock_id == lock_id && g.frame_depth == usize::MAX)
        {
            let mut vec = task.lock_guards.take().map(Vec::from).unwrap_or_default();
            let _ = vec.remove(pos);
            if !vec.is_empty() {
                task.lock_guards = Some(vec.into_boxed_slice());
            }
        }
    }

    /// Release a lock held by `guard`, restoring its heap cell back into
    /// `VmLock::value` and waking the next FIFO ticket waiter (if any).
    pub(crate) fn release_lock_guard(&mut self, guard: LockWithGuard) {
        let updated = self.heap_cells.remove(&guard.heap_id);
        if let Some(lk) = self.locks.get_mut(&guard.lock_id) {
            if let Some(val) = updated {
                lk.value = val;
            }
        }
        self.release_lock_id(guard.lock_id);
    }

    /// Release a lock by ID and grant it strictly FIFO to the oldest live
    /// waiter without allowing newcomers to barge ahead.
    pub(crate) fn release_lock_id(&mut self, lock_id: u64) {
        loop {
            let next_waiter = {
                let Some(lk) = self.locks.get_mut(&lock_id) else {
                    return;
                };
                if let Some(wt) = lk.waiters.pop_front() {
                    Some(wt)
                } else {
                    lk.locked = false;
                    lk.owner = None;
                    return;
                }
            };
            let wt = next_waiter.expect("waiter");
            let mut granted = false;
            if let Some(sched) = self.scheduler.as_mut() {
                let alive = sched
                    .tasks
                    .get(&wt)
                    .is_some_and(|t| !t.terminal && !t.cancelled);
                if alive {
                    if let Some(lk) = self.locks.get_mut(&lock_id) {
                        lk.locked = true;
                        lk.owner = Some(wt);
                    }
                    sched.commit_outcome(wt, WaitOutcome::LockGranted);
                    granted = true;
                }
            }
            if granted {
                return;
            }
        }
    }

    /// Wake a channel's parked receiver directly (if any), transferring `item`
    /// without touching the buffer. Returns `true` if handed off directly.
    pub(crate) fn try_handoff_chan_recv(&mut self, chan_id: u64, item: &Value) -> bool {
        loop {
            let waiter = self
                .chans
                .get_mut(&chan_id)
                .and_then(|ch| ch.recv_waiters.pop_front());
            let Some(rt) = waiter else {
                return false;
            };
            if let Some(sched) = self.scheduler.as_mut() {
                if sched.commit_outcome(rt, WaitOutcome::RecvItem(item.clone())) {
                    return true;
                }
            } else {
                return false;
            }
        }
    }

    /// After popping an item from a channel buffer, promote the oldest FIFO
    /// waiting sender (if any) into the freed slot.
    pub(crate) fn promote_chan_sender(&mut self, chan_id: u64) {
        let promoted = {
            let Some(ch) = self.chans.get_mut(&chan_id) else {
                return;
            };
            if ch.buf.len() < ch.cap {
                if let Some((st, sv)) = ch.send_waiters.pop_front() {
                    ch.buf.push_back(sv);
                    Some(st)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(st) = promoted {
            if let Some(sched) = self.scheduler.as_mut() {
                sched.commit_outcome(st, WaitOutcome::SendOk);
            }
            self.notify_chan_activity(chan_id);
        }
    }

    /// Pop a waiting rendezvous sender directly (for `cap == 0` channels).
    pub(crate) fn pop_rendezvous_sender(&mut self, chan_id: u64) -> Option<Value> {
        let (st, sv) = self
            .chans
            .get_mut(&chan_id)
            .and_then(|ch| ch.send_waiters.pop_front())?;
        if let Some(sched) = self.scheduler.as_mut() {
            sched.commit_outcome(st, WaitOutcome::SendOk);
        }
        Some(sv)
    }

    /// Linearize `ChanClose`: fail all parked senders with `Closed(value)` and
    /// wake parked receivers only when accepted buffered items are drained.
    pub(crate) fn wake_chan_closed(&mut self, chan_id: u64) {
        let (senders, receivers) = {
            let Some(ch) = self.chans.get_mut(&chan_id) else {
                return;
            };
            ch.closed = true;
            let senders: Vec<(u32, Value)> = ch.send_waiters.drain(..).collect();
            let receivers: Vec<u32> = if ch.buf.is_empty() {
                ch.recv_waiters.drain(..).collect()
            } else {
                Vec::new()
            };
            (senders, receivers)
        };
        if let Some(sched) = self.scheduler.as_mut() {
            for (st, sv) in senders {
                sched.commit_outcome(st, WaitOutcome::SendClosed(sv));
            }
            for rt in receivers {
                sched.commit_outcome(rt, WaitOutcome::RecvClosed);
            }
        }
        self.notify_chan_activity(chan_id);
    }

    fn save_frames_between(&mut self, old: u32, stop_len: usize) {
        let mut cur = old;
        loop {
            let (parent, base) = {
                let sched = self.scheduler.as_ref().expect("sched");
                let t = &sched.tasks[&cur];
                (t.parent, t.base_depth)
            };
            if self.frames.len() < base {
                break;
            }
            if self.frames.len() > base {
                let slice = self.frames.split_off(base);
                let local_counts: Vec<usize> = slice
                    .iter()
                    .map(|f| self.module.functions[f.func_id.index()].locals.len())
                    .collect();
                let compact = CompactFrameBuf::encode(&slice, &local_counts);
                let sched = self.scheduler.as_mut().expect("sched");
                if let Some(t) = sched.tasks.get_mut(&cur) {
                    t.top_depth = base + compact.frame_count as usize;
                    t.saved_frames = Some(compact);
                }
            }
            if base == stop_len {
                break;
            }
            match parent {
                Some(p) => cur = p,
                None => break,
            }
        }
    }

    fn switch_to_task(&mut self, target: u32) {
        let (old, old_chain, new_chain, target_unmounted) = {
            let sched = self.scheduler.as_ref().expect("sched");
            let unmounted = sched.tasks.get(&target).is_some_and(|t| t.saved_frames.is_some());
            if sched.active_task == target && !unmounted {
                return;
            }
            (
                sched.active_task,
                sched.ancestor_chain(sched.active_task),
                sched.ancestor_chain(target),
                unmounted,
            )
        };
        if old == target && target_unmounted {
            for &tid in &new_chain {
                let saved = {
                    let sched = self.scheduler.as_mut().expect("sched");
                    sched.tasks.get_mut(&tid).and_then(|t| t.saved_frames.take())
                };
                if let Some(buf) = saved {
                    self.frames.extend(buf.decode());
                }
            }
            return;
        }
        let mut common = 0usize;
        while common < old_chain.len()
            && common < new_chain.len()
            && old_chain[common] == new_chain[common]
        {
            common += 1;
        }
        let stop_len = if common < old_chain.len() {
            let sched = self.scheduler.as_ref().expect("sched");
            sched.tasks[&old_chain[common]].base_depth
        } else {
            self.frames.len()
        };
        if self.frames.len() > stop_len {
            self.save_frames_between(old, stop_len);
        }
        for &tid in &new_chain {
            let saved = {
                let sched = self.scheduler.as_mut().expect("sched");
                sched.tasks.get_mut(&tid).and_then(|t| t.saved_frames.take())
            };
            if let Some(buf) = saved {
                self.frames.extend(buf.decode());
            }
        }
        if let Some(sched) = self.scheduler.as_mut() {
            sched.active_task = target;
        }
        self.task_id = target;
    }

    pub(crate) fn cancel_scope_recursive(&mut self, scope_id: u64) {
        let mut stack = vec![scope_id];
        let mut wake_chan_recv = Vec::new();
        let mut wake_chan_send = Vec::new();
        let mut wake_locks = Vec::new();
        let mut wake_other = Vec::new();
        let mut wake_net = Vec::new();

        while let Some(sid) = stack.pop() {
            let children = {
                let sched = self.scheduler.as_mut().expect("sched");
                let Some(scope) = sched.scopes.get_mut(&sid) else {
                    continue;
                };
                scope.cancelled = true;
                scope.child_tasks.clone()
            };
            for cid in children {
                let (nested, wait_info) = {
                    let sched = self.scheduler.as_mut().expect("sched");
                    let Some(task) = sched.tasks.get_mut(&cid) else {
                        continue;
                    };
                    if task.terminal {
                        continue;
                    }
                    task.cancelled = true;
                    let nested: Vec<u64> = sched
                        .scopes
                        .iter()
                        .filter(|(_, sc)| sc.owner_task == cid)
                        .map(|(&nsid, _)| nsid)
                        .collect();
                    let winfo = if task.committed.is_none() {
                        task.wait.as_ref().map(|w| (w.kind, w.target, w.deadline_ns))
                    } else {
                        None
                    };
                    (nested, winfo)
                };
                stack.extend(nested);
                if let Some((kind, target, _dl)) = wait_info {
                    match kind {
                        ParkedWaitKind::ChanRecv => wake_chan_recv.push((cid, target)),
                        ParkedWaitKind::ChanSend => wake_chan_send.push((cid, target)),
                        ParkedWaitKind::Lock => wake_locks.push((cid, target)),
                        ParkedWaitKind::NetWait | ParkedWaitKind::Socket => {
                            wake_net.push(cid);
                        }
                        ParkedWaitKind::Timer | ParkedWaitKind::Slot | ParkedWaitKind::Join | ParkedWaitKind::Select => {
                            wake_other.push((cid, kind));
                        }
                        ParkedWaitKind::None => {}
                    }
                }
            }
        }

        for (cid, ch_id) in wake_chan_recv {
            if let Some(ch) = self.chans.get_mut(&ch_id) {
                ch.recv_waiters.retain(|&id| id != cid);
            }
            if let Some(sched) = self.scheduler.as_mut() {
                sched.commit_outcome(cid, WaitOutcome::RecvCancelled);
            }
        }
        for (cid, ch_id) in wake_chan_send {
            let val = self.chans.get_mut(&ch_id).and_then(|ch| {
                let pos = ch.send_waiters.iter().position(|(id, _)| *id == cid)?;
                ch.send_waiters.remove(pos).map(|(_, v)| v)
            });
            if let Some(v) = val {
                if let Some(sched) = self.scheduler.as_mut() {
                    sched.commit_outcome(cid, WaitOutcome::SendCancelled(v));
                }
            }
        }
        for (cid, lk_id) in wake_locks {
            if let Some(lk) = self.locks.get_mut(&lk_id) {
                lk.waiters.retain(|&id| id != cid);
            }
            if let Some(sched) = self.scheduler.as_mut() {
                if let Some(t) = sched.tasks.get_mut(&cid) {
                    if let Some(w) = &t.wait {
                        let dl = w.deadline_ns;
                        sched.remove_timer(cid, dl);
                    }
                }
                if !sched.ready.contains(&cid) {
                    sched.ready.push_back(cid);
                }
            }
        }
        for cid in wake_net {
            if let Some(sched) = self.scheduler.as_mut() {
                if let Some(t) = sched.tasks.get_mut(&cid) {
                    t.polled_at_gen = 0;
                    if !sched.ready.contains(&cid) {
                        sched.ready.push_back(cid);
                    }
                }
            }
        }
        for (cid, kind) in wake_other {
            let sched = self.scheduler.as_mut().expect("sched");
            match kind {
                ParkedWaitKind::Slot => {
                    sched.commit_outcome(cid, WaitOutcome::SlotAdmitted(0));
                }
                ParkedWaitKind::Timer => {
                    sched.commit_outcome(cid, WaitOutcome::TimerFired);
                }
                ParkedWaitKind::Select => {
                    sched.commit_outcome(cid, WaitOutcome::ChanSelectReady(-3));
                }
                ParkedWaitKind::Join => {
                    if let Some(t) = sched.tasks.get_mut(&cid) {
                        if let Some(w) = &t.wait {
                            let dl = w.deadline_ns;
                            sched.remove_timer(cid, dl);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn unwind_task_locks(&mut self, tid: u32) {
        self.unwind_task_locks_with_poison(tid, None);
    }

    pub(crate) fn unwind_task_locks_with_poison(
        &mut self,
        tid: u32,
        poison: Option<(TrapCode, Span, String)>,
    ) {
        let guards = if let Some(sched) = self.scheduler.as_mut() {
            sched
                .tasks
                .get_mut(&tid)
                .and_then(|t| t.lock_guards.take())
                .map(Vec::from)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut handled = Vec::new();
        for g in guards.into_iter().rev() {
            if let Some((code, span, ref msg)) = poison {
                let lock_id = g.lock_id;
                handled.push(lock_id);
                let updated = self.heap_cells.remove(&g.heap_id);
                let waiters = if let Some(lk) = self.locks.get_mut(&lock_id) {
                    if let Some(val) = updated {
                        lk.value = val;
                    }
                    lk.locked = false;
                    lk.owner = None;
                    lk.waiters.drain(..).collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                self.poisoned_locks.insert(
                    lock_id,
                    slime_mir::containment::LockPoisonError {
                        lock_id,
                        poisoned_by_task: u64::from(tid),
                        trap_code: code,
                        source_file: String::new(),
                        source_line: 0,
                        source_span: Some(span),
                        message: msg.clone(),
                    },
                );
                if let Some(sched) = self.scheduler.as_mut() {
                    for wt in waiters {
                        let alive = sched
                            .tasks
                            .get(&wt)
                            .is_some_and(|t| !t.terminal && !t.cancelled);
                        if alive {
                            sched.commit_outcome(wt, WaitOutcome::LockGranted);
                        }
                    }
                }
            } else {
                self.release_lock_guard(g);
            }
        }
        if let Some((code, span, ref msg)) = poison {
            self.abort_once_locks_for_task(tid);
            let extra_ids: Vec<u64> = self
                .locks
                .iter()
                .filter(|(id, lk)| lk.locked && lk.owner == Some(tid) && !handled.contains(id))
                .map(|(id, _)| *id)
                .collect();
            for lock_id in extra_ids {
                let waiters = if let Some(lk) = self.locks.get_mut(&lock_id) {
                    lk.locked = false;
                    lk.owner = None;
                    lk.waiters.drain(..).collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                self.poisoned_locks.insert(
                    lock_id,
                    slime_mir::containment::LockPoisonError {
                        lock_id,
                        poisoned_by_task: u64::from(tid),
                        trap_code: code,
                        source_file: String::new(),
                        source_line: 0,
                        source_span: Some(span),
                        message: msg.clone(),
                    },
                );
                if let Some(sched) = self.scheduler.as_mut() {
                    for wt in waiters {
                        let alive = sched
                            .tasks
                            .get(&wt)
                            .is_some_and(|t| !t.terminal && !t.cancelled);
                        if alive {
                            sched.commit_outcome(wt, WaitOutcome::LockGranted);
                        }
                    }
                }
            }
        }
    }

    fn finish_task_in_scope(
        &mut self,
        tid: u32,
        trap_rc: Option<i32>,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let poison = trap_rc.map(|rc| {
            let code = u32::try_from(rc)
                .ok()
                .and_then(TrapCode::from_u32)
                .unwrap_or(TrapCode::Panic);
            let msg = self
                .last_trap
                .as_ref()
                .map(|t| t.detail.clone())
                .unwrap_or_else(|| code.short_name().to_owned());
            let eff_span = self.last_trap.as_ref().map_or(span, |t| t.span);
            (code, eff_span, msg)
        });
        self.unwind_task_locks_with_poison(tid, poison);
        let (scope_id_opt, task_cancelled, pending_discard) = {
            let sched = self.scheduler.as_mut().expect("sched");
            let task = sched.tasks.get_mut(&tid).expect("task");
            if task.terminal {
                return Ok(());
            }
            let was_cancelled = task.cancelled;
            task.terminal = true;
            task.wait_kind = ParkedWaitKind::None;
            let wait_cleanup = task.wait.take().map(|w| {
                let chan_opt = match &w.payload {
                    WaitPayload::NetWait(nw) => Some(nw.chan),
                    _ => None,
                };
                let select_chans = match &w.payload {
                    WaitPayload::Select(chans) => Some(chans.clone()),
                    _ => None,
                };
                (w.kind, w.deadline_ns, chan_opt, select_chans)
            });
            task.saved_frames = None;
            let discard = if !task.started {
                task.pending_start.take().and_then(|p| p.discard.map(|d| (d, p.context)))
            } else {
                task.pending_start = None;
                None
            };
            if let Some(rc) = trap_rc {
                task.pending_trap = Some(rc);
            }
            let sid = task.scope_id;
            if let Some((kind, dl, chan_opt, select_chans)) = wait_cleanup {
                sched.remove_timer(tid, dl);
                if matches!(kind, ParkedWaitKind::Socket | ParkedWaitKind::NetWait) {
                    sched.remove_net_waiter(tid, chan_opt);
                } else if let Some(chans) = select_chans {
                    for ch in chans {
                        if ch != 0 {
                            if let Some(list) = sched.chan_net_waiters.get_mut(&ch) {
                                list.retain(|&id| id != tid);
                            }
                        }
                    }
                }
            }
            (sid, was_cancelled, discard)
        };

        if let Some((discard_fn, ctx)) = pending_discard {
            let prev = self.task_id;
            self.task_id = tid;
            let _ = self.run_nested_call(discard_fn, vec![Value::U64(ctx)], span, caps, tracer);
            self.task_id = prev;
        }

        let Some(sid) = scope_id_opt else {
            return Ok(());
        };
        let (should_cancel, slot_waiter, scope_done) = {
            let sched = self.scheduler.as_mut().expect("sched");
            let Some(scope) = sched.scopes.get_mut(&sid) else {
                return Ok(());
            };
            if let Some(rc) = trap_rc {
                scope.traps.entry(tid).or_insert(rc);
            }
            if task_cancelled {
                scope.cancelled_count += 1;
            } else if trap_rc.is_none() {
                scope.completed += 1;
            }
            let should_cancel = trap_rc.is_some() && !scope.cancelled;
            if should_cancel {
                scope.cancelled = true;
            }
            scope.live = scope.live.saturating_sub(1);
            let slot_waiter = if scope.limit.is_none_or(|lim| scope.live < lim) {
                scope.pending_admission.pop_front()
            } else {
                None
            };
            let done = scope.live == 0 && scope.pending_admission.is_empty();
            (should_cancel, slot_waiter, done)
        };

        if should_cancel {
            self.cancel_scope_recursive(sid);
        }

        if let Some(parent_tid) = slot_waiter {
            // Wake parent waiting on `AdmissionSlot`. If scope is already
            // cancelled/failed, return `0` so parent drops its env wrapper.
            let cancelled = self
                .scheduler
                .as_ref()
                .and_then(|s| s.scopes.get(&sid))
                .is_some_and(|sc| sc.cancelled || !sc.traps.is_empty());
            if cancelled {
                if let Some(sched) = self.scheduler.as_mut() {
                    sched.commit_outcome(parent_tid, WaitOutcome::SlotAdmitted(0));
                }
            } else {
                // Immediately admit the child in source order before parent continues.
                let pending = self
                    .scheduler
                    .as_mut()
                    .and_then(|s| s.tasks.get_mut(&parent_tid))
                    .and_then(|t| t.wait.as_ref())
                    .and_then(|w| match &w.payload {
                        WaitPayload::Slot(s) => Some((s.task_fn, s.on_cancel, s.discard, s.context, w.target)),
                        _ => None,
                    });
                if let Some((tf, oc, disc, ctx, target_sid)) = pending {
                    let local_tid = self.admit_dynamic_child(parent_tid, target_sid, tf, oc, disc, ctx)?;
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(parent_tid, WaitOutcome::SlotAdmitted(local_tid));
                    }
                }
            }
        }

        if scope_done {
            self.complete_scope_joiners(sid, span, caps, tracer)?;
        }
        Ok(())
    }

    fn complete_scope_joiners(
        &mut self,
        sid: u64,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let (joiners, trap_rc, cleanups) = {
            let sched = self.scheduler.as_mut().expect("sched");
            let Some(scope) = sched.scopes.get_mut(&sid) else {
                return Ok(());
            };
            if scope.join_waiters.is_empty() {
                return Ok(());
            }
            if scope.live > 0 || !scope.pending_admission.is_empty() {
                return Ok(());
            }
            let joiners: Vec<u32> = std::mem::take(&mut scope.join_waiters);
            let trap_rc = scope
                .traps
                .first_key_value()
                .map(|(_, &rc)| rc)
                .unwrap_or(if scope.timed_out { 3 } else { 0 });
            let cleanups = if (trap_rc != 0 || scope.cancelled) && !scope.cleanups_run {
                scope.cleanups_run = true;
                scope.cleanups.drain(..).rev().collect()
            } else {
                scope.cleanups.clear();
                Vec::new()
            };
            if let Some(sc) = self.task_scopes.get_mut(&sid) {
                sc.failed = trap_rc;
            }
            (joiners, trap_rc, cleanups)
        };

        for (cid, cf, ctx) in cleanups {
            let prev = self.task_id;
            self.task_id = cid;
            let _ = self.run_nested_call(cf, vec![Value::U64(ctx)], span, caps, tracer);
            self.task_id = prev;
        }

        if let Some(sched) = self.scheduler.as_mut() {
            for j in joiners {
                sched.commit_outcome(j, WaitOutcome::ScopeJoined(trap_rc));
            }
        }
        Ok(())
    }

    fn admit_dynamic_child(
        &mut self,
        parent_tid: u32,
        sid: u64,
        task_fn: FuncId,
        on_cancel: Option<FuncId>,
        discard: Option<FuncId>,
        context: u64,
    ) -> Result<u64, VmError> {
        let vm_tid = self
            .last_task_id
            .checked_add(1)
            .ok_or_else(|| VmError::Runtime("VM task identity exhausted".into()))?;
        self.last_task_id = vm_tid;
        let base_depth = {
            let sched = self.scheduler.as_ref().expect("sched");
            if sched.active_task == parent_tid {
                self.frames.len()
            } else {
                sched.tasks[&parent_tid].top_depth
            }
        };
        if let Some(sched) = self.scheduler.as_mut() {
            if sched.active_task == parent_tid {
                if let Some(t) = sched.tasks.get_mut(&parent_tid) {
                    t.top_depth = base_depth;
                }
            }
        }
        let sched = self.scheduler.as_mut().expect("sched");
        let scope = sched.scopes.get_mut(&sid).expect("scope");
        scope.admitted += 1;
        let local_tid = scope.admitted;
        scope.live += 1;
        scope.child_tasks.push(vm_tid);
        sched.tasks.insert(
            vm_tid,
            VmTask::new_child(
                parent_tid,
                sid,
                base_depth,
                PendingStart {
                    func_id: task_fn,
                    context,
                    on_cancel,
                    discard,
                },
            ),
        );
        sched.ready.push_back(vm_tid);
        Ok(local_tid)
    }

    fn park_active_task(&mut self, req: ParkRequest, caps: &mut dyn CapabilityProvider, tracer: &mut Option<&mut dyn WriteTraceHook>) -> Result<(), VmError> {
        let tid = self.scheduler.as_ref().expect("sched").active_task;
        let (now, is_virtual) = self.current_now_ns(caps);
        let cancelled = self
            .scheduler
            .as_ref()
            .expect("sched")
            .tasks
            .get(&tid)
            .is_some_and(|t| t.cancelled);
        let _ = is_virtual;

        match req {
            ParkRequest::ChanRecvWait { chan, deadline_ns, out_ref, dst, next, span } => {
                // Exact contract order (`docs/v0.0.10-runtime.md:239-245`):
                // 1. buffered item (promoting oldest FIFO sender),
                // 2. rendezvous waiting sender,
                // 3. closed, 4. cancelled, 5. deadline <= now, 6. park.
                let mut immediate = None;
                let popped = self.chans.get_mut(&chan).and_then(|ch| ch.buf.pop_front());
                if let Some(v) = popped {
                    self.promote_chan_sender(chan);
                    immediate = Some(WaitOutcome::RecvItem(v));
                } else if let Some(v) = self.pop_rendezvous_sender(chan) {
                    immediate = Some(WaitOutcome::RecvItem(v));
                } else if !self.chans.contains_key(&chan) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, chan, 0, "Chan dropped", span));
                } else if self.chans[&chan].closed {
                    immediate = Some(WaitOutcome::RecvClosed);
                } else if cancelled {
                    immediate = Some(WaitOutcome::RecvCancelled);
                } else if deadline_ns <= now {
                    immediate = Some(WaitOutcome::RecvTimedOut);
                }
                let out_ref = CompactRef::from_target(out_ref);
                if let Some(outcome) = immediate {
                    self.finish_wait_resume(out_ref_dst(WaitPayload::ChanRecv { out_ref }, dst, next, span), outcome, tracer)?;
                    return Ok(());
                }
                self.chans.get_mut(&chan).expect("chan").recv_waiters.push_back(tid);
                self.suspend_current(
                    WaitState::from_dst(
                        ParkedWaitKind::ChanRecv,
                        chan,
                        deadline_ns,
                        dst,
                        next,
                        span,
                        WaitPayload::ChanRecv { out_ref },
                    ),
                );
                Ok(())
            }
            ParkRequest::ChanSelectWait { chans, deadline_ns, dst, next, span } => {
                let mut open = 0usize;
                let mut immediate = None;
                let start = if chans.is_empty() { 0 } else { (tid as usize) % chans.len() };
                for off in 0..chans.len() {
                    let i = (start + off) % chans.len();
                    let ch_id = chans[i];
                    if ch_id == 0 {
                        continue;
                    }
                    let Some(ch) = self.chans.get(&ch_id) else {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, ch_id, 0, "Chan dropped", span));
                    };
                    if !ch.buf.is_empty() || !ch.send_waiters.is_empty() || ch.closed {
                        immediate = Some(i as i32);
                        break;
                    }
                    open += 1;
                }
                if immediate.is_none() {
                    if open == 0 {
                        immediate = Some(-1);
                    } else if cancelled {
                        immediate = Some(-3);
                    } else if deadline_ns <= now {
                        immediate = Some(-2);
                    }
                }
                if let Some(idx) = immediate {
                    self.finish_wait_resume(
                        out_ref_dst(WaitPayload::Select(chans), dst, next, span),
                        WaitOutcome::ChanSelectReady(idx),
                        tracer,
                    )?;
                    return Ok(());
                }
                if let Some(sched) = self.scheduler.as_mut() {
                    for &ch_id in &chans {
                        if ch_id != 0 {
                            let list = sched.chan_net_waiters.entry(ch_id).or_default();
                            if !list.contains(&tid) {
                                list.push(tid);
                            }
                        }
                    }
                }
                self.suspend_current(WaitState::from_dst(
                    ParkedWaitKind::Select,
                    0,
                    deadline_ns,
                    dst,
                    next,
                    span,
                    WaitPayload::Select(chans),
                ));
                Ok(())
            }
            ParkRequest::ChanSendWait { chan, value, deadline_ns, rej_ref, dst, next, span } => {
                // Exact contract order (`docs/v0.0.10-runtime.md:234-238`):
                // 1. cancelled, 2. closed, 3. waiting receiver or buffer space,
                // 4. deadline <= now, 5. park.
                if !self.chans.contains_key(&chan) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, chan, 0, "Chan dropped", span));
                }
                let immediate = if cancelled {
                    WaitOutcome::SendCancelled(value)
                } else if self.chans[&chan].closed {
                    WaitOutcome::SendClosed(value)
                } else if self.try_handoff_chan_recv(chan, &value) {
                    WaitOutcome::SendOk
                } else {
                    let has_space = {
                        let ch = self.chans.get_mut(&chan).expect("chan");
                        if ch.buf.len() < ch.cap {
                            ch.buf.push_back(value.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if has_space {
                        self.notify_chan_activity(chan);
                        WaitOutcome::SendOk
                    } else if deadline_ns <= now {
                        WaitOutcome::SendTimedOut(value)
                    } else {
                        self.chans.get_mut(&chan).expect("chan").send_waiters.push_back((tid, value));
                        self.notify_chan_activity(chan);
                        self.suspend_current(WaitState::from_dst(
                            ParkedWaitKind::ChanSend,
                            chan,
                            deadline_ns,
                            dst,
                            next,
                            span,
                            WaitPayload::ChanSend { rej_ref: CompactRef::from_target(rej_ref) },
                        ));
                        return Ok(());
                    }
                };
                self.finish_wait_resume(
                    out_ref_dst(WaitPayload::ChanSend { rej_ref: CompactRef::from_target(rej_ref) }, dst, next, span),
                    immediate,
                    tracer,
                )?;
                Ok(())
            }
            ParkRequest::LockAcquire { lock, dst, next, span } => {
                if cancelled {
                    self.finish_task_in_scope(tid, None, span, caps, tracer)?;
                    return Ok(());
                }
                if let Some(poison) = self.poisoned_locks.get(&lock).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, lock, 0, &poison.to_string(), span));
                }
                let can_acquire = {
                    let Some(lk) = self.locks.get_mut(&lock) else {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, lock, 0, "Lock dropped", span));
                    };
                    if lk.locked && lk.owner == Some(tid) {
                        return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, lock, 0, "re-entrant lock deadlock in VM", span));
                    }
                    if !lk.locked && lk.waiters.is_empty() {
                        lk.locked = true;
                        lk.owner = Some(tid);
                        true
                    } else {
                        lk.waiters.push_back(tid);
                        false
                    }
                };
                if can_acquire {
                    self.finish_wait_resume(out_ref_dst(WaitPayload::LockAcquire, dst, next, span), WaitOutcome::LockGranted, tracer)?;
                } else {
                    self.suspend_current(WaitState::from_dst(
                        ParkedWaitKind::Lock,
                        lock,
                        u64::MAX,
                        dst,
                        next,
                        span,
                        WaitPayload::LockAcquire,
                    ));
                }
                Ok(())
            }
            ParkRequest::LockWith { lock, callback, extra, dst, next, span } => {
                if cancelled {
                    self.finish_task_in_scope(tid, None, span, caps, tracer)?;
                    return Ok(());
                }
                if let Some(poison) = self.poisoned_locks.get(&lock).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, lock, 0, &poison.to_string(), span));
                }
                let can_acquire = {
                    let Some(lk) = self.locks.get_mut(&lock) else {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, lock, 0, "Lock dropped", span));
                    };
                    if lk.locked && lk.owner == Some(tid) {
                        return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, lock, 0, "re-entrant lock deadlock in VM", span));
                    }
                    if !lk.locked && lk.waiters.is_empty() {
                        lk.locked = true;
                        lk.owner = Some(tid);
                        true
                    } else {
                        lk.waiters.push_back(tid);
                        false
                    }
                };
                if can_acquire {
                    self.enter_lock_with_callback(lock, callback, extra, dst, next, span)?;
                } else {
                    self.suspend_current(WaitState::from_dst(
                        ParkedWaitKind::Lock,
                        lock,
                        u64::MAX,
                        dst,
                        next,
                        span,
                        WaitPayload::LockWith { callback, extra },
                    ));
                }
                Ok(())
            }
            ParkRequest::NetWait { listener, streams, chan, chan_open, deadline_ns, out_stream, out_ready, out_msg, dst, next, span } => {
                let mut w = WaitState::from_dst(
                    ParkedWaitKind::NetWait,
                    if listener != 0 { listener } else { chan },
                    deadline_ns,
                    dst,
                    next,
                    span,
                    WaitPayload::NetWait(Box::new(NetWaitArgs {
                        listener,
                        streams: streams.into_boxed_slice(),
                        chan,
                        chan_open,
                        out_stream: CompactRef::from_target(out_stream),
                        out_ready: CompactRef::from_target(out_ready),
                        out_msg: CompactRef::from_target(out_msg),
                    })),
                );
                if let Some(code) = self.poll_net_wait_once(&mut w, now, cancelled, caps)? {
                    self.finish_wait_resume(w, WaitOutcome::NetWaitDone(code), tracer)?;
                    return Ok(());
                }
                let gen = self.scheduler.as_ref().expect("sched").net_progress_gen;
                if let Some(sched) = self.scheduler.as_mut() {
                    if let Some(t) = sched.tasks.get_mut(&tid) {
                        t.polled_at_gen = gen;
                    }
                    if !sched.net_waiters.contains(&tid) {
                        sched.net_waiters.push(tid);
                    }
                    if chan != 0 {
                        let list = sched.chan_net_waiters.entry(chan).or_default();
                        if !list.contains(&tid) {
                            list.push(tid);
                        }
                    }
                }
                self.suspend_current(w);
                Ok(())
            }
            ParkRequest::Socket { cap, method, call_method, call_args, slice_target, deadline_ns, dst, span } => {
                if cancelled {
                    let res = Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(12)], // IoErrorKind::Cancelled
                    });
                    self.finish_socket_resume(slice_target, dst, span, res, tracer)?;
                    return Ok(());
                }
                if deadline_ns != u64::MAX && now >= deadline_ns {
                    let res = Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(11)], // IoErrorKind::TimedOut
                    });
                    self.finish_socket_resume(slice_target, dst, span, res, tracer)?;
                    return Ok(());
                }
                let target = call_args.first().and_then(|v| match v { Value::U64(h) => Some(*h), _ => None }).unwrap_or(0);
                let gen = self.scheduler.as_ref().expect("sched").net_progress_gen;
                if let Some(sched) = self.scheduler.as_mut() {
                    if let Some(t) = sched.tasks.get_mut(&tid) {
                        t.polled_at_gen = gen;
                    }
                    if !sched.net_waiters.contains(&tid) {
                        sched.net_waiters.push(tid);
                    }
                }
                let cur_block = self.frames.last().map(|f| f.block).unwrap_or(BlockId(0));
                self.suspend_current(WaitState::from_dst(
                    ParkedWaitKind::Socket,
                    target,
                    deadline_ns,
                    dst,
                    cur_block,
                    span,
                    WaitPayload::Socket(Box::new(SocketArgs {
                        cap: cap.into_boxed_str(),
                        method: method.into_boxed_str(),
                        call_method: call_method.into_boxed_str(),
                        call_args: call_args.into_boxed_slice(),
                        slice_target: slice_target.map(|(r, s, l)| (CompactRef::from_target(r), s, l)),
                    })),
                ));
                Ok(())
            }
            ParkRequest::TaskScopeRun { tasks, on_cancel, context, dst, next, span } => {
                if tasks.is_empty() {
                    let fr = self.frames.len() - 1;
                    if let Some(d) = dst {
                        self.write_place(fr, &d, Value::I32(0), span, tracer)?;
                    }
                    self.frames[fr].block = next;
                    self.frames[fr].stmt_idx = 0;
                    return Ok(());
                }
                let base_id = self.last_task_id;
                self.last_task_id = u32::try_from(tasks.len())
                    .ok()
                    .and_then(|c| base_id.checked_add(c))
                    .ok_or_else(|| VmError::Runtime("VM task identity exhausted".into()))?;
                let base_depth = self.frames.len();
                if let Some(t) = self.scheduler.as_mut().expect("sched").tasks.get_mut(&tid) {
                    t.top_depth = base_depth;
                }
                let sid = self.scheduler.as_mut().expect("sched").alloc_inline_scope_id();
                let mut scope = VmSchedScope::new(tid, None);
                scope.live = tasks.len();
                scope.admitted = tasks.len() as u64;
                scope.join_waiters.push(tid);
                {
                    let sched = self.scheduler.as_mut().expect("sched");
                    for (i, tf) in tasks.into_iter().enumerate() {
                        let cid = base_id + i as u32 + 1;
                        let oc = on_cancel.get(i).copied();
                        scope.child_tasks.push(cid);
                        sched.tasks.insert(
                            cid,
                            VmTask::new_child(
                                tid,
                                sid,
                                base_depth,
                                PendingStart {
                                    func_id: tf,
                                    context,
                                    on_cancel: oc,
                                    discard: None,
                                },
                            ),
                        );
                        sched.ready.push_back(cid);
                    }
                    sched.scopes.insert(sid, scope);
                }
                self.suspend_current(WaitState::from_dst(
                    ParkedWaitKind::Join,
                    sid,
                    u64::MAX,
                    dst,
                    next,
                    span,
                    WaitPayload::Join,
                ));
                Ok(())
            }
            ParkRequest::TaskSpawnSlot { scope: sid, task_fn, on_cancel, discard, context, dst, next, span } => {
                self.ensure_sched_scope(sid);
                let should_park = {
                    let sched = self.scheduler.as_mut().expect("sched");
                    let sc = sched.scopes.get_mut(&sid).expect("scope");
                    if sc.cancelled || !sc.traps.is_empty() {
                        false
                    } else if sc.limit.is_some_and(|lim| sc.live >= lim) {
                        sc.pending_admission.push_back(tid);
                        true
                    } else {
                        false
                    }
                };
                if should_park {
                    self.suspend_current(WaitState::from_dst(
                        ParkedWaitKind::Slot,
                        sid,
                        u64::MAX,
                        dst,
                        next,
                        span,
                        WaitPayload::Slot(Box::new(SlotArgs { task_fn, on_cancel, discard, context })),
                    ));
                    return Ok(());
                }
                let cancelled = self
                    .scheduler
                    .as_ref()
                    .and_then(|s| s.scopes.get(&sid))
                    .is_some_and(|sc| sc.cancelled || !sc.traps.is_empty());
                let local_tid = if cancelled {
                    0
                } else {
                    self.admit_dynamic_child(tid, sid, task_fn, on_cancel, discard, context)?
                };
                let fr = self.frames.len() - 1;
                if let Some(d) = dst {
                    self.write_place(fr, &d, Value::U64(local_tid), span, tracer)?;
                }
                self.frames[fr].block = next;
                self.frames[fr].stmt_idx = 0;
                Ok(())
            }
            ParkRequest::TaskScopeJoin { scope: sid, dst, next, span } => {
                self.ensure_sched_scope(sid);
                let (now, _) = self.current_now_ns(caps);
                let (expired_now, dl_ns, immediate) = {
                    let sched = self.scheduler.as_mut().expect("sched");
                    let sc = sched.scopes.get_mut(&sid).expect("scope");
                    let dl = sc.deadline_ns;
                    let expired = dl.is_some_and(|d| now >= d);
                    if expired {
                        sc.timed_out = true;
                    }
                    let imm = if sc.live == 0 && sc.pending_admission.is_empty() {
                        Some(sc.traps.first_key_value().map(|(_, &rc)| rc).unwrap_or(if sc.timed_out { 3 } else { 0 }))
                    } else {
                        sc.join_waiters.push(tid);
                        None
                    };
                    (expired, dl.unwrap_or(u64::MAX), imm)
                };
                if expired_now && immediate.is_none() {
                    self.cancel_scope_recursive(sid);
                }
                if let Some(rc) = immediate {
                    self.free_count += 1;
                    self.task_scopes.remove(&sid);
                    let fr = self.frames.len() - 1;
                    if let Some(d) = dst {
                        self.write_place(fr, &d, Value::I32(rc), span, tracer)?;
                    }
                    self.frames[fr].block = next;
                    self.frames[fr].stmt_idx = 0;
                } else {
                    self.suspend_current(WaitState::from_dst(
                        ParkedWaitKind::Join,
                        sid,
                        if expired_now { u64::MAX } else { dl_ns },
                        dst,
                        next,
                        span,
                        WaitPayload::Join,
                    ));
                }
                Ok(())
            }
        }
    }

    fn suspend_current(&mut self, wait: WaitState) {
        let tid = self.scheduler.as_ref().expect("sched").active_task;
        let kind = wait.kind;
        let dl = wait.deadline_ns;
        let base = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
        if self.frames.len() > base {
            self.save_frames_between(tid, base);
        }
        let sched = self.scheduler.as_mut().expect("sched");
        if dl != u64::MAX {
            sched.timers.insert((dl, tid), kind);
        }
        if let Some(t) = sched.tasks.get_mut(&tid) {
            t.wait_kind = kind;
            t.wait = Some(Box::new(wait));
        }
        sched.record_parked_bytes(tid, kind);
    }

    fn enter_lock_with_callback(
        &mut self,
        lock: u64,
        callback: FuncId,
        extra: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    ) -> Result<(), VmError> {
        let Some(val) = self.locks.get(&lock).map(|lk| lk.value.clone()) else {
            return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, lock, 0, "Lock dropped", span));
        };
        let hid = self.next_heap_id;
        self.next_heap_id += 1;
        self.heap_cells.insert(hid, val);
        let depth = self.frames.len();
        self.push_lock_guard(LockWithGuard::new(
            lock,
            hid,
            depth,
            dst,
            next,
            span,
        ));
        self.push_frame(
            callback,
            vec![
                Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }),
                Value::U64(extra),
            ],
            None,
            next,
            true,
            span,
        )
    }

    fn poll_net_wait_once(
        &mut self,
        w: &mut WaitState,
        now: u64,
        cancelled: bool,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Option<u32>, VmError> {
        let span = w.span;
        let deadline_ns = w.deadline_ns;
        let WaitPayload::NetWait(nw) = &mut w.payload else {
            return Ok(None);
        };
        let NetWaitArgs {
            listener,
            streams,
            chan,
            chan_open,
            out_stream,
            out_ready,
            out_msg,
        } = nw.as_mut();
        if *chan_open && *chan != 0 {
            let popped = match self.chans.get_mut(chan) {
                Some(ch) => ch.buf.pop_front(),
                None => return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, *chan, 0, "Chan dropped", span)),
            };
            if let Some(val) = popped {
                self.promote_chan_sender(*chan);
                let out_msg_rt = out_msg.clone().into_target();
                self.write_ref_simple(&out_msg_rt, val, span)?;
                return Ok(Some(2));
            }
            if let Some(val) = self.pop_rendezvous_sender(*chan) {
                let out_msg_rt = out_msg.clone().into_target();
                self.write_ref_simple(&out_msg_rt, val, span)?;
                return Ok(Some(2));
            }
            if self.chans[chan].closed {
                *chan_open = false;
            }
        }
        if cancelled {
            return Ok(Some(4));
        }
        if *listener != 0 {
            let res = match caps.try_call_net_in_task(
                self.task_id,
                "tcplistener_accept",
                &[Value::U64(*listener), Value::U64(0)],
            ) {
                Some(Ok(Some(v))) => Ok(v),
                Some(Ok(None)) => Ok(Value::Enum {
                    variant: 1,
                    id: slime_mir::EnumId(0),
                    payload: vec![Value::U32(4)],
                }),
                Some(Err(code)) => Err(code),
                None => caps.call_in_task(
                    self.task_id,
                    "Net",
                    "tcplistener_accept",
                    &[Value::U64(*listener), Value::U64(0)],
                ),
            };
            match res {
                Ok(Value::Enum { variant: 0, payload, .. }) => {
                    if let Some(Value::Tuple(items)) = payload.first() {
                        if let Some(Value::U64(sh)) = items.first() {
                            let out_stream_rt = out_stream.clone().into_target();
                            self.write_ref_simple(&out_stream_rt, Value::U64(*sh), span)?;
                            return Ok(Some(0));
                        }
                    }
                }
                Ok(Value::Enum { variant: 1, payload, .. }) => {
                    if let Some(Value::U32(code)) = payload.first() {
                        if *code == 3 {
                            return Err(self.record_trap(TrapCode::MissingCapability, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                        }
                        if *code == 16 {
                            return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, *listener, 0, "listener closed", span));
                        }
                    }
                }
                Err(code) => {
                    return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                }
                _ => {}
            }
        }
        let mut ready = Vec::new();
        for (i, &sh) in streams.iter().enumerate() {
            let res = match caps.try_call_net_in_task(
                self.task_id,
                "tcpstream_poll_ready",
                &[Value::U64(sh), Value::U32(1 | 8), Value::U64(0)],
            ) {
                Some(Ok(Some(v))) => Ok(v),
                Some(Ok(None)) => continue,
                Some(Err(code)) => Err(code),
                None => caps.call_in_task(
                    self.task_id,
                    "Net",
                    "tcpstream_poll_ready",
                    &[Value::U64(sh), Value::U32(1 | 8), Value::U64(0)],
                ),
            };
            match res {
                Ok(Value::Enum { variant: 0, payload, .. }) => {
                    if let Some(Value::U32(ev)) = payload.first() {
                        if *ev != 0 {
                            ready.push(i as u64);
                        }
                    }
                }
                Err(code) => {
                    return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                }
                _ => {}
            }
        }
        if !ready.is_empty() {
            let out_ready_rt = out_ready.clone().into_target();
            self.mutate_target(&out_ready_rt, span, |slot, steps| {
                if steps.is_empty() {
                    if let Value::Table(ref mut tbl) = slot {
                        for idx in ready {
                            let _ = tbl.insert(Value::U64(idx));
                        }
                    }
                    Ok(())
                } else {
                    Err(VmError::Runtime("nested projection ref write unsupported in NetWait".into()))
                }
            })?;
            return Ok(Some(1));
        }
        if deadline_ns == 0 || (deadline_ns != u64::MAX && now >= deadline_ns) {
            return Ok(Some(3));
        }
        Ok(None)
    }

    fn finish_wait_resume(
        &mut self,
        mut w: WaitState,
        outcome: WaitOutcome,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let fr = self.frames.len() - 1;
        let span = w.span;
        let dst = w.take_dst();
        let ret_val = match (w.payload, outcome) {
            (WaitPayload::ChanRecv { out_ref }, WaitOutcome::RecvItem(v)) => {
                self.write_ref_simple(&out_ref.into_target(), v, span)?;
                Value::I32(1)
            }
            (WaitPayload::ChanRecv { .. }, WaitOutcome::RecvClosed) => Value::I32(-1),
            (WaitPayload::ChanRecv { .. }, WaitOutcome::RecvTimedOut) => Value::I32(-2),
            (WaitPayload::ChanRecv { .. }, WaitOutcome::RecvCancelled) => Value::I32(-3),
            (WaitPayload::ChanSend { .. }, WaitOutcome::SendOk) => Value::I32(1),
            (WaitPayload::ChanSend { rej_ref }, WaitOutcome::SendClosed(v)) => {
                self.write_ref_simple(&rej_ref.into_target(), v, span)?;
                Value::I32(-1)
            }
            (WaitPayload::ChanSend { rej_ref }, WaitOutcome::SendTimedOut(v)) => {
                self.write_ref_simple(&rej_ref.into_target(), v, span)?;
                Value::I32(-2)
            }
            (WaitPayload::ChanSend { rej_ref }, WaitOutcome::SendCancelled(v)) => {
                self.write_ref_simple(&rej_ref.into_target(), v, span)?;
                Value::I32(-3)
            }
            (WaitPayload::LockAcquire, WaitOutcome::LockGranted) => {
                if let Some(poison) = self.poisoned_locks.get(&w.target).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, w.target, 0, &poison.to_string(), span));
                }
                self.push_lock_guard(LockWithGuard::new(
                    w.target,
                    u64::MAX,
                    usize::MAX,
                    None,
                    BlockId(0),
                    span,
                ));
                Value::Unit
            }
            (WaitPayload::LockWith { callback, extra }, WaitOutcome::LockGranted) => {
                if let Some(poison) = self.poisoned_locks.get(&w.target).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, w.target, 0, &poison.to_string(), span));
                }
                self.enter_lock_with_callback(w.target, callback, extra, dst, w.next, span)?;
                return Ok(());
            }
            (WaitPayload::Join, WaitOutcome::ScopeJoined(rc)) => {
                if self.task_scopes.remove(&w.target).is_some() {
                    self.free_count += 1;
                }
                Value::I32(rc)
            }
            (WaitPayload::Slot(_), WaitOutcome::SlotAdmitted(tid)) => Value::U64(tid),
            (WaitPayload::Select(_), WaitOutcome::ChanSelectReady(idx)) => Value::I32(idx),
            (WaitPayload::Socket(args), WaitOutcome::SocketDone(res)) => {
                let slice_target = args.slice_target.map(|(r, s, l)| (r.into_target(), s, l));
                self.finish_socket_resume(slice_target, dst, span, res, tracer)?;
                return Ok(());
            }
            (WaitPayload::NetWait(_), WaitOutcome::NetWaitDone(code)) => Value::U32(code),
            _ => return Err(VmError::Runtime("mismatched VM wait outcome".into())),
        };
        if let Some(d) = dst {
            self.write_place(fr, &d, ret_val, span, tracer)?;
        }
        self.frames[fr].block = w.next;
        self.frames[fr].stmt_idx = 0;
        Ok(())
    }

    fn finish_socket_resume(
        &mut self,
        slice_target: Option<(RefTarget, usize, usize)>,
        dst: Option<Place>,
        span: Span,
        res: Result<Value, TrapCode>,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let mut val = res.map_err(|code| {
            self.record_trap(code, TrapOperandKind::None, 0, 0, "socket capability failed", span)
        })?;
        if let Some((target, start, cap_len)) = slice_target {
            if let Value::Enum { id, variant: 0, ref payload } = val {
                let bytes: Vec<u8> = match payload.first() {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|v| match v {
                            Value::U32(b) => Some(*b as u8),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                let n = bytes.len().min(cap_len);
                self.mutate_target(&target, span, |root, steps| {
                    let base = crate::patterns::step_mut(root, steps, span)?;
                    match base {
                        Value::Table(tbl) => {
                            for (i, &b) in bytes[..n].iter().enumerate() {
                                if let Err(code) = tbl.write_row(start + i, Value::U32(u32::from(b))) {
                                    return Err(VmError::Trap {
                                        code,
                                        message: "read buffer write failed".into(),
                                        span,
                                    });
                                }
                            }
                            Ok(())
                        }
                        Value::Array(items) => {
                            for (i, &b) in bytes[..n].iter().enumerate() {
                                if let Some(slot) = items.get_mut(start + i) {
                                    *slot = Value::U32(u32::from(b));
                                }
                            }
                            Ok(())
                        }
                        _ => Err(VmError::Runtime("read buffer must be byte array/table".into())),
                    }
                })?;
                val = Value::Enum { id, variant: 0, payload: vec![Value::U64(n as u64)] };
            }
        }
        let fr = self.frames.len() - 1;
        if let Some(d) = dst {
            let func = &self.module.functions[self.frames[fr].func_id.index()];
            if let Ok((dst_ty, _)) = slime_mir::place_type(self.module, func, &d) {
                crate::caps::normalize_cap_value(self.module, &dst_ty, &mut val);
            }
            self.write_place(fr, &d, val, span, tracer)?;
        }
        Ok(())
    }

}

pub(crate) enum TaskStepOut {
    ReturnedRoot(Value),
    Paused,
    Done,
}

pub(crate) enum SchedStepResult {
    Returned(Value),
    Paused {
        resume_active: bool,
        quantum_end: u64,
    },
}

impl<'m> Vm<'m> {
    fn run_scheduler_loop(
        &mut self,
        entry_depth: usize,
        initial: ParkRequest,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let mut qend = 0u64;
        match self.drive_scheduler_body(entry_depth, Some(initial), u64::MAX, false, &mut qend, caps, tracer)? {
            SchedStepResult::Returned(v) => Ok(v),
            SchedStepResult::Paused { .. } => unreachable!("unbounded scheduler loop never pauses"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn drive_scheduler_body(
        &mut self,
        entry_depth: usize,
        initial: Option<ParkRequest>,
        pause_at: u64,
        resume_active: bool,
        quantum_end: &mut u64,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<SchedStepResult, VmError> {
        let root_tid = self.scheduler.as_ref().expect("sched").root_task;
        if let Some(req) = initial {
            self.park_active_task(req, caps, tracer)?;
            if self.scheduler.as_ref().expect("sched").tasks[&root_tid].wait.is_none() {
                match self.step_task_until_event_bounded(root_tid, entry_depth, pause_at, quantum_end, caps, tracer)? {
                    TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                    TaskStepOut::Paused => {
                        return Ok(SchedStepResult::Paused {
                            resume_active: true,
                            quantum_end: *quantum_end,
                        });
                    }
                    TaskStepOut::Done => {}
                }
            }
        } else if resume_active {
            let tid = self.scheduler.as_ref().expect("sched").active_task;
            let base_depth = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
            match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                TaskStepOut::Paused => {
                    return Ok(SchedStepResult::Paused {
                        resume_active: true,
                        quantum_end: *quantum_end,
                    });
                }
                TaskStepOut::Done => {}
            }
        }

        loop {
            if self.steps >= pause_at {
                return Ok(SchedStepResult::Paused {
                    resume_active: false,
                    quantum_end: 0,
                });
            }
            let next_tid = self.pick_next_ready_task()?;
            let Some(tid) = next_tid else {
                // Nothing runnable: expire timers, advance virtual clock, wait
                // briefly for OS sockets, or report dependency deadlock.
                if self.handle_idle_scheduler(caps)? {
                    continue;
                }
                let report = self.format_deadlock_report();
                let all_tasks: Vec<u32> = self
                    .scheduler
                    .as_ref()
                    .expect("sched")
                    .tasks
                    .keys()
                    .copied()
                    .collect();
                for t in all_tasks {
                    self.unwind_task_locks(t);
                }
                return Err(self.record_trap(
                    TrapCode::Panic,
                    TrapOperandKind::None,
                    0,
                    0,
                    &report,
                    Span::synthetic(),
                ));
            };

            self.switch_to_task(tid);

            // Handle cancelled/unstarted child, pending start, or wait resume.
            let (started, cancelled, pending, wait_opt, committed_opt) = {
                let sched = self.scheduler.as_mut().expect("sched");
                let task = sched.tasks.get_mut(&tid).expect("task");
                (
                    task.started,
                    task.cancelled,
                    task.pending_start.take(),
                    task.wait.take(),
                    task.committed.take(),
                )
            };

            if !started {
                let p = pending.expect("pending start");
                if cancelled {
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.tasks.get_mut(&tid).expect("task").pending_start = Some(p);
                    }
                    self.finish_task_in_scope(tid, None, Span::synthetic(), caps, tracer)?;
                    continue;
                }
                if let Some(sched) = self.scheduler.as_mut() {
                    let task = sched.tasks.get_mut(&tid).expect("task");
                    task.started = true;
                    if let (Some(sid), Some(oc)) = (task.scope_id, p.on_cancel) {
                        if let Some(sc) = sched.scopes.get_mut(&sid) {
                            sc.cleanups.push((tid, oc, p.context));
                        }
                    }
                }
                let base_depth = self.frames.len();
                self.push_frame(p.func_id, vec![Value::U64(p.context)], None, BlockId(0), true, Span::synthetic())?;
                match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                    TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                    TaskStepOut::Paused => {
                        return Ok(SchedStepResult::Paused {
                            resume_active: true,
                            quantum_end: *quantum_end,
                        });
                    }
                    TaskStepOut::Done => {}
                }
                continue;
            }

            if let Some(w) = wait_opt {
                if let Some(outcome) = committed_opt {
                    let span = w.span;
                    let is_socket = matches!(w.kind, ParkedWaitKind::Socket);
                    if let Err(err) = self.finish_wait_resume(*w, *outcome, tracer) {
                        match err {
                            VmError::Trap { code, .. } if tid != root_tid => {
                                self.finish_task_in_scope(tid, Some(code as i32), span, caps, tracer)?;
                                continue;
                            }
                            other => return Err(other),
                        }
                    }
                    if is_socket {
                        self.notify_net_activity();
                    }
                    let base_depth = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
                    match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                        TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                        TaskStepOut::Paused => {
                            return Ok(SchedStepResult::Paused {
                                resume_active: true,
                                quantum_end: *quantum_end,
                            });
                        }
                        TaskStepOut::Done => {}
                    }
                    continue;
                }

                // Re-poll `Socket`, `NetWait`, or cancelled `Lock`.
                let (now, _) = self.current_now_ns(caps);
                match w.kind {
                    ParkedWaitKind::Lock if cancelled => {
                        let span = w.span;
                        self.finish_task_in_scope(tid, None, span, caps, tracer)?;
                        continue;
                    }
                    ParkedWaitKind::NetWait => {
                        let mut w = *w;
                        let span = w.span;
                        match self.poll_net_wait_once(&mut w, now, cancelled, caps) {
                            Ok(Some(code)) => {
                                self.finish_wait_resume(w, WaitOutcome::NetWaitDone(code), tracer)?;
                                let base_depth = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
                                match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                                    TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                                    TaskStepOut::Paused => {
                                        return Ok(SchedStepResult::Paused {
                                            resume_active: true,
                                            quantum_end: *quantum_end,
                                        });
                                    }
                                    TaskStepOut::Done => {}
                                }
                            }
                            Ok(None) => {
                                let gen = self.scheduler.as_ref().expect("sched").net_progress_gen;
                                if let Some(sched) = self.scheduler.as_mut() {
                                    if let Some(t) = sched.tasks.get_mut(&tid) {
                                        t.polled_at_gen = gen;
                                    }
                                    if let WaitPayload::NetWait(ref nw) = w.payload {
                                        if nw.chan_open && nw.chan != 0 {
                                            let list = sched.chan_net_waiters.entry(nw.chan).or_default();
                                            if !list.contains(&tid) {
                                                list.push(tid);
                                            }
                                        }
                                    }
                                }
                                self.suspend_current(w);
                            }
                            Err(VmError::Trap { code, .. }) if tid != root_tid => {
                                self.finish_task_in_scope(tid, Some(code as i32), span, caps, tracer)?;
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    ParkedWaitKind::Socket => {
                        let mut w = *w;
                        let span = w.span;
                        let dl = w.deadline_ns;
                        let outcome = if cancelled {
                            Some(Ok(Value::Enum { id: slime_mir::EnumId(0), variant: 1, payload: vec![Value::U32(12)] }))
                        } else if dl != u64::MAX && now >= dl {
                            Some(Ok(Value::Enum { id: slime_mir::EnumId(0), variant: 1, payload: vec![Value::U32(11)] }))
                        } else {
                            let WaitPayload::Socket(ref args) = w.payload else { unreachable!() };
                            match caps.try_call_net_in_task(self.task_id, &args.call_method, &args.call_args) {
                                Some(Ok(Some(v))) => Some(Ok(v)),
                                Some(Ok(None)) => None,
                                Some(Err(code)) => Some(Err(code)),
                                None => Some(caps.call_in_task(self.task_id, "Net", &args.call_method, &args.call_args)),
                            }
                        };
                        if let Some(res) = outcome {
                            let dst = w.take_dst();
                            let WaitPayload::Socket(args) = w.payload else { unreachable!() };
                            let slice_target = args.slice_target.map(|(r, s, l)| (r.into_target(), s, l));
                            if let Some(sched) = self.scheduler.as_mut() {
                                sched.remove_timer(tid, dl);
                                sched.remove_net_waiter(tid, None);
                            }
                            match self.finish_socket_resume(slice_target, dst, span, res, tracer) {
                                Ok(()) => {
                                    self.notify_net_activity();
                                    let base_depth = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
                                    match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                                        TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                                        TaskStepOut::Paused => {
                                            return Ok(SchedStepResult::Paused {
                                                resume_active: true,
                                                quantum_end: *quantum_end,
                                            });
                                        }
                                        TaskStepOut::Done => {}
                                    }
                                }
                                Err(VmError::Trap { code, .. }) if tid != root_tid => {
                                    self.finish_task_in_scope(tid, Some(code as i32), span, caps, tracer)?;
                                }
                                Err(e) => return Err(e),
                            }
                        } else {
                            let gen = self.scheduler.as_ref().expect("sched").net_progress_gen;
                            if let Some(sched) = self.scheduler.as_mut() {
                                if let Some(t) = sched.tasks.get_mut(&tid) {
                                    t.polled_at_gen = gen;
                                }
                            }
                            self.suspend_current(w);
                        }
                        continue;
                    }
                    other => {
                        return Err(VmError::Runtime(format!("unexpected uncommitted wait {other:?}")));
                    }
                }
            }

            // Resuming a task that yielded on quantum expiry.
            let base_depth = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
            match self.step_task_until_event_bounded(tid, base_depth, pause_at, quantum_end, caps, tracer)? {
                TaskStepOut::ReturnedRoot(ret) => return Ok(SchedStepResult::Returned(ret)),
                TaskStepOut::Paused => {
                    return Ok(SchedStepResult::Paused {
                        resume_active: true,
                        quantum_end: *quantum_end,
                    });
                }
                TaskStepOut::Done => {}
            }
        }
    }

    fn pick_next_ready_task(&mut self) -> Result<Option<u32>, VmError> {
        let sched = self.scheduler.as_mut().expect("sched");
        if let Some(tid) = sched.priority_ready.pop_front() {
            return Ok(Some(tid));
        }
        if sched.ready.is_empty() {
            return Ok(None);
        }
        // When no task recently hit a quantum yield, prefer the deepest active
        // scope's ready tasks so nested `tasks { ... }` scopes execute their
        // own runnable children before outer siblings. After a quantum yield,
        // rotate fairly across all depths so spinning nested tasks cannot
        // starve shallower senders.
        let eligible: Vec<usize> = if !sched.quantum_yielded.is_empty() {
            let unyielded: Vec<usize> = sched
                .ready
                .iter()
                .enumerate()
                .filter(|(_, tid)| !sched.quantum_yielded.contains(tid))
                .map(|(i, _)| i)
                .collect();
            if unyielded.is_empty() {
                sched.quantum_yielded.clear();
                (0..sched.ready.len()).collect()
            } else {
                unyielded
            }
        } else {
            let max_depth = sched
                .ready
                .iter()
                .map(|tid| sched.tasks[tid].base_depth)
                .max()
                .unwrap_or(0);
            sched
                .ready
                .iter()
                .enumerate()
                .filter(|(_, tid)| sched.tasks[tid].base_depth == max_depth)
                .map(|(i, _)| i)
                .collect()
        };
        let pick_in_eligible = if eligible.len() > 1 {
            match &mut self.task_schedule {
                Some(schedule) => schedule.select(eligible.len())?,
                None => 0,
            }
        } else {
            0
        };
        let idx = eligible[pick_in_eligible];
        Ok(sched.ready.remove(idx))
    }

    fn step_task_until_event_bounded(
        &mut self,
        tid: u32,
        base_depth: usize,
        pause_at: u64,
        quantum_end: &mut u64,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<TaskStepOut, VmError> {
        let root_tid = self.scheduler.as_ref().expect("sched").root_task;
        let quantum = self.scheduler.as_ref().expect("sched").yield_quantum;
        let mut qend = if *quantum_end > self.steps {
            *quantum_end
        } else {
            self.steps.saturating_add(quantum)
        };
        *quantum_end = 0;

        loop {
            let yield_at = qend.min(pause_at);
            match self.run_until_depth_step(base_depth, yield_at, caps, tracer) {
                Ok(StepOutcome::Returned(val)) => {
                    if tid == root_tid {
                        return Ok(TaskStepOut::ReturnedRoot(val));
                    }
                    let trap_rc = match val {
                        Value::I32(0) | Value::Unit => None,
                        Value::I32(rc) => Some(rc),
                        _ => Some(TrapCode::Panic as i32),
                    };
                    self.finish_task_in_scope(tid, trap_rc, Span::synthetic(), caps, tracer)?;
                    return Ok(TaskStepOut::Done);
                }
                Ok(StepOutcome::Parked(req)) => {
                    match self.park_active_task(*req, caps, tracer) {
                        Ok(()) => {
                            let parked = self
                                .scheduler
                                .as_ref()
                                .expect("sched")
                                .tasks
                                .get(&tid)
                                .is_some_and(|t| t.wait.is_some());
                            if parked {
                                return Ok(TaskStepOut::Done);
                            }
                            let terminal = self
                                .scheduler
                                .as_ref()
                                .expect("sched")
                                .tasks
                                .get(&tid)
                                .is_some_and(|t| t.terminal);
                            if terminal {
                                return Ok(TaskStepOut::Done);
                            }
                            // Synchronous completion without parking; keep executing this task.
                            continue;
                        }
                        Err(VmError::Trap { code, .. }) if tid != root_tid => {
                            self.run_call_cleanups_down_to(base_depth, caps, tracer);
                            self.frames.truncate(base_depth);
                            self.finish_task_in_scope(tid, Some(code as i32), Span::synthetic(), caps, tracer)?;
                            return Ok(TaskStepOut::Done);
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(StepOutcome::Continue) => {
                    if self.steps >= pause_at && self.steps < qend {
                        *quantum_end = qend;
                        return Ok(TaskStepOut::Paused);
                    }
                    // Cooperative quantum expired while other tasks are ready.
                    let should_yield = self
                        .scheduler
                        .as_deref()
                        .is_some_and(VmScheduler::has_other_runnable);
                    if should_yield {
                        let base = self.scheduler.as_ref().expect("sched").tasks[&tid].base_depth;
                        if self.frames.len() > base {
                            self.save_frames_between(tid, base);
                        }
                        if let Some(sched) = self.scheduler.as_mut() {
                            if !sched.quantum_yielded.contains(&tid) {
                                sched.quantum_yielded.push(tid);
                            }
                            if !sched.ready.contains(&tid) {
                                sched.ready.push_back(tid);
                            }
                        }
                        return Ok(TaskStepOut::Done);
                    }
                    // No other ready task; keep running for another quantum.
                    qend = self.steps.saturating_add(quantum);
                    if self.steps >= pause_at {
                        *quantum_end = qend;
                        return Ok(TaskStepOut::Paused);
                    }
                    continue;
                }
                Err(VmError::Trap { code, span, message }) => {
                    if tid != root_tid {
                        self.run_call_cleanups_down_to(base_depth, caps, tracer);
                        self.frames.truncate(base_depth);
                        self.finish_task_in_scope(tid, Some(code as i32), span, caps, tracer)?;
                        return Ok(TaskStepOut::Done);
                    }
                    self.unwind_task_locks_with_poison(tid, Some((code, span, message.clone())));
                    return Err(VmError::Trap { code, span, message });
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn handle_idle_scheduler(&mut self, caps: &mut dyn CapabilityProvider) -> Result<bool, VmError> {
        let (now, is_virtual) = self.current_now_ns(caps);
        let earliest_dl = self
            .scheduler
            .as_ref()
            .expect("sched")
            .timers
            .first_key_value()
            .map(|(&(dl, _), _)| dl);
        let has_net = !self.scheduler.as_ref().expect("sched").net_waiters.is_empty();

        // 1. Fire any timers already due at `now`.
        if let Some(dl) = earliest_dl {
            if dl <= now {
                self.expire_timers_at(now);
                return Ok(true);
            }
        }

        // 2. Under a virtual clock, jump directly to the earliest pending
        //    deadline with ZERO host sleeps.
        if is_virtual {
            if let Some(dl) = earliest_dl {
                if caps.clock_now_ns().is_some() {
                    let _ = caps.advance_virtual_clock_to(dl);
                } else if let Some(sched) = self.scheduler.as_mut() {
                    if dl > sched.virtual_now_ns {
                        sched.virtual_now_ns = dl;
                    }
                }
                self.expire_timers_at(dl);
                return Ok(true);
            }
            // No pending virtual timer and no runnable task -> real deadlock!
            return Ok(false);
        }

        // 3. Under a real OS clock (`RealOs`), wait for either external socket
        //    readiness or the earliest real deadline.
        if let Some(dl) = earliest_dl {
            let rem = dl.saturating_sub(now);
            let _ = caps.wait_external_event(Some(rem));
            let (after, _) = self.current_now_ns(caps);
            if after >= dl {
                self.expire_timers_at(after);
            }
            if has_net {
                self.notify_net_activity();
            }
            return Ok(true);
        }

        if has_net && caps.wait_external_event(None) {
            self.notify_net_activity();
            return Ok(true);
        }

        Ok(false)
    }

    fn expire_timers_at(&mut self, now: u64) {
        let mut due = Vec::new();
        if let Some(sched) = self.scheduler.as_mut() {
            while let Some((&(dl, tid), &kind)) = sched.timers.first_key_value() {
                if dl > now {
                    break;
                }
                sched.timers.remove(&(dl, tid));
                due.push((tid, kind));
            }
        }
        for (tid, kind) in due {
        let target = {
            let sched = self.scheduler.as_ref().expect("sched");
            sched
                .tasks
                .get(&tid)
                .filter(|_| t_uncommitted(sched, tid))
                .and_then(|t| t.wait.as_ref())
                .map(|w| w.target)
        };
            let Some(target) = target else { continue };
            match kind {
                ParkedWaitKind::ChanRecv => {
                    if let Some(ch) = self.chans.get_mut(&target) {
                        ch.recv_waiters.retain(|&id| id != tid);
                    }
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(tid, WaitOutcome::RecvTimedOut);
                    }
                }
                ParkedWaitKind::ChanSend => {
                    let val = self.chans.get_mut(&target).and_then(|ch| {
                        let pos = ch.send_waiters.iter().position(|(id, _)| *id == tid)?;
                        ch.send_waiters.remove(pos).map(|(_, v)| v)
                    });
                    if let Some(v) = val {
                        if let Some(sched) = self.scheduler.as_mut() {
                            sched.commit_outcome(tid, WaitOutcome::SendTimedOut(v));
                        }
                    }
                }
                ParkedWaitKind::NetWait => {
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(tid, WaitOutcome::NetWaitDone(3));
                    }
                }
                ParkedWaitKind::Socket => {
                    let err_val = Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(11)], // IoErrorKind::TimedOut
                    };
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(tid, WaitOutcome::SocketDone(Ok(err_val)));
                    }
                }
                ParkedWaitKind::Timer => {
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(tid, WaitOutcome::TimerFired);
                    }
                }
                ParkedWaitKind::Select => {
                    if let Some(sched) = self.scheduler.as_mut() {
                        sched.commit_outcome(tid, WaitOutcome::ChanSelectReady(-2));
                    }
                }
                ParkedWaitKind::Join => {
                    let (should_cancel, ready_rc) = if let Some(sc) =
                        self.scheduler.as_mut().and_then(|s| s.scopes.get_mut(&target))
                    {
                        sc.timed_out = true;
                        let rc = (sc.live == 0 && sc.pending_admission.is_empty()).then(|| {
                            sc.traps.first_key_value().map(|(_, &rc)| rc).unwrap_or(3)
                        });
                        (rc.is_none(), rc)
                    } else {
                        (false, Some(0))
                    };
                    if let Some(rc) = ready_rc {
                        if let Some(sched) = self.scheduler.as_mut() {
                            sched.commit_outcome(tid, WaitOutcome::ScopeJoined(rc));
                        }
                    } else if should_cancel {
                        self.cancel_scope_recursive(target);
                    }
                }
                _ => {}
            }
        }
    }

    fn format_deadlock_report(&self) -> String {
        let Some(sched) = self.scheduler.as_ref() else {
            return "task deadlock".into();
        };
        let mut parts = Vec::new();
        for (&tid, task) in &sched.tasks {
            if task.terminal {
                continue;
            }
            if let Some(w) = &task.wait {
                parts.push(format!("task {tid} waiting on {}", w.describe()));
            }
        }
        format!("task deadlock: {}", parts.join(", "))
    }
}

fn t_uncommitted(sched: &VmScheduler, tid: u32) -> bool {
    sched.tasks.get(&tid).is_some_and(|t| t.committed.is_none())
}

fn out_ref_dst(payload: WaitPayload, dst: Option<Place>, next: BlockId, span: Span) -> WaitState {
    WaitState::from_dst(ParkedWaitKind::None, 0, u64::MAX, dst, next, span, payload)
}
