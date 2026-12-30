//! Bounded reference state machine for Slime task semantics.
//!
//! This model is an executable, deliberately small specification of the task
//! contract in `docs/v0.0.10-runtime.md`: structured scope admission, channel
//! and lock linearization points, deadlines, cancellation, deterministic child
//! failure selection, and deadlock versus scheduler-starvation classification.
//! All state is bounded and every transition is total over the bounded domain;
//! [`explore`] exhausts small interleavings with explicit state and step caps.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fmt;

/// Maximum number of tasks in one reference state.
pub const MAX_TASKS: usize = 8;
/// Maximum number of scopes in one reference state.
pub const MAX_SCOPES: usize = 4;
/// Maximum number of channels in one reference state.
pub const MAX_CHANNELS: usize = 4;
/// Maximum number of locks in one reference state.
pub const MAX_LOCKS: usize = 2;
/// Maximum channel capacity represented by the reference machine.
pub const MAX_CHANNEL_CAPACITY: usize = 3;
/// Maximum recorded trace entries in one reference state.
pub const MAX_TRACE: usize = 24;
/// Default maximum number of transitions on one exploration path.
pub const DEFAULT_MAX_STEPS: usize = 48;
/// Default maximum number of distinct states visited by one exploration.
pub const DEFAULT_MAX_STATES: usize = 8192;

/// Reference task identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefTaskId(pub u8);

/// Reference scope identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefScopeId(pub u8);

/// Reference channel identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefChanId(pub u8);

/// Reference lock identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefLockId(pub u8);

/// A bounded task script operation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefOp {
    /// Perform one unit of synchronous work.
    Work(u32),
    /// Voluntarily yield and continue at the next operation.
    Yield,
    /// Blocking send with an optional absolute monotonic deadline.
    Send {
        /// Target channel.
        chan: RefChanId,
        /// Payload token.
        value: u32,
        /// Absolute monotonic deadline in nanoseconds.
        deadline: Option<u64>,
    },
    /// Blocking receive with an optional absolute monotonic deadline.
    Recv {
        /// Source channel.
        chan: RefChanId,
        /// Absolute monotonic deadline in nanoseconds.
        deadline: Option<u64>,
    },
    /// Acquire a ticket lock, parking until it is granted.
    Lock(RefLockId),
    /// Release a lock held by this task.
    Unlock(RefLockId),
    /// Park until the monotonic clock reaches `deadline`.
    SleepUntil(u64),
    /// Park until external input wakes this task (no timer).
    ExternalWait,
    /// Occupy a worker in a blocking foreign call until external wake-up.
    BlockingHold,
    /// Trap immediately with a status code.
    Trap(i32),
    /// Return a status: `0` succeeds, nonzero fails the task/scope.
    Return(i32),
    /// Close a channel, waking every parked peer.
    CloseChan(RefChanId),
    /// Cancel every task in `scope`.
    CancelScope(RefScopeId),
    /// Admit the next pending child of `scope`, parking while the live limit is full.
    Admit(RefScopeId),
    /// Join `scope`, parking until all children finish.
    JoinScope(RefScopeId),
}

/// A linearized task wake-up outcome.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefOutcome {
    /// Send accepted.
    SendOk(u32),
    /// Send rejected because the channel closed.
    SendClosed(u32),
    /// Send deadline expired before acceptance.
    SendTimedOut(u32),
    /// Send cancelled before acceptance.
    SendCancelled(u32),
    /// Receive delivered a value.
    RecvItem(u32),
    /// Receive observed a closed and drained channel.
    RecvClosed,
    /// Receive deadline expired before an item arrived.
    RecvTimedOut,
    /// Receive observed cancellation before readiness.
    RecvCancelled,
    /// A joined child scope failed with the selected trap.
    JoinFailed(i32),
}

/// Why a task is not runnable.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Wait {
    Send {
        chan: RefChanId,
        value: u32,
        deadline: Option<u64>,
    },
    Recv {
        chan: RefChanId,
        deadline: Option<u64>,
    },
    Lock(RefLockId),
    Slot(RefScopeId),
    Join(RefScopeId),
    Timer(u64),
    External,
}

/// Task lifecycle status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefTaskStatus {
    /// Spawned but not admitted to a bounded scope yet.
    PendingAdmission,
    /// Ready to take a step.
    Runnable,
    /// Parked on an internal or external wait.
    Parked,
    /// Occupying a worker in a blocking foreign call.
    BlockingForeign,
    /// Finished successfully.
    Done,
    /// Finished with a trap.
    Trapped,
    /// Finished through cancellation.
    Cancelled,
}

impl RefTaskStatus {
    /// True when the task has reached a terminal status.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Trapped | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RefTask {
    scope: RefScopeId,
    program: Vec<RefOp>,
    pc: usize,
    started: bool,
    status: RefTaskStatus,
    wait: Option<Wait>,
    outcome: Option<RefOutcome>,
    cancel_requested: bool,
    cleanups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RefScope {
    limit: Option<usize>,
    running_limit: Option<usize>,
    live: usize,
    pending: VecDeque<RefTaskId>,
    cancelled: bool,
    failures: BTreeMap<RefTaskId, i32>,
    owner: Option<RefTaskId>,
    external_cancel: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RefChan {
    cap: usize,
    buf: VecDeque<u32>,
    closed: bool,
    send_waiters: VecDeque<RefTaskId>,
    recv_waiters: VecDeque<RefTaskId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RefLock {
    owner: Option<(RefTaskId, u64)>,
    next_ticket: u64,
    serving_ticket: u64,
    waiters: VecDeque<(RefTaskId, u64)>,
}

/// Observable transition record. Traces are bounded by [`MAX_TRACE`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefEvent {
    /// A task performed synchronous work.
    Work {
        /// Task.
        task: RefTaskId,
        /// Work token.
        value: u32,
    },
    /// A send was accepted exactly once.
    SendAccepted {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
        /// Value.
        value: u32,
    },
    /// A send was rejected by a closed peer and returned its value.
    SendClosed {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
        /// Returned value.
        value: u32,
    },
    /// A send deadline expired and returned its value.
    SendTimedOut {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
        /// Returned value.
        value: u32,
    },
    /// A send was cancelled and returned its value.
    SendCancelled {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
        /// Returned value.
        value: u32,
    },
    /// A receive delivered a value.
    RecvItem {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
        /// Delivered value.
        value: u32,
    },
    /// A receive observed a closed channel.
    RecvClosed {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
    },
    /// A receive deadline expired.
    RecvTimedOut {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
    },
    /// A receive was cancelled before readiness.
    RecvCancelled {
        /// Task.
        task: RefTaskId,
        /// Channel.
        chan: RefChanId,
    },
    /// A channel closed.
    Closed {
        /// Channel.
        chan: RefChanId,
    },
    /// A lock was granted.
    LockAcquire {
        /// Task.
        task: RefTaskId,
        /// Lock.
        lock: RefLockId,
    },
    /// A lock was released.
    LockRelease {
        /// Task.
        task: RefTaskId,
        /// Lock.
        lock: RefLockId,
    },
    /// A task trapped or returned a nonzero status.
    Trap {
        /// Task.
        task: RefTaskId,
        /// Status code.
        code: i32,
    },
    /// A task finished successfully.
    Done {
        /// Task.
        task: RefTaskId,
    },
    /// An `@on_cancel` cleanup handler ran in reverse acquisition order.
    CancelCleanup {
        /// Task.
        task: RefTaskId,
        /// Resource label.
        resource: String,
    },
    /// A scope was cancelled.
    ScopeCancelled {
        /// Scope.
        scope: RefScopeId,
    },
}

/// An action enabled in one reference state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefAction {
    /// Step one runnable task.
    Step(RefTaskId),
    /// Advance the clock to a pending timer deadline and expire due waiters.
    FireTimer(u64),
    /// Deliver external input to a task parked on a foreign call or socket.
    WakeExternal(RefTaskId),
    /// Cancel a scope marked externally cancellable.
    CancelScope(RefScopeId),
}

/// Bounded exploration error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefError {
    /// The transition was not enabled in the current state.
    Disabled(RefAction),
    /// A bound from this module was exceeded.
    Bound(&'static str),
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled(action) => write!(f, "action {action:?} is not enabled"),
            Self::Bound(bound) => write!(f, "reference machine bound exceeded: {bound}"),
        }
    }
}

impl std::error::Error for RefError {}

/// One wait description in a dependency-deadlock report.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WaitDescription {
    /// Task that is waiting.
    pub task: RefTaskId,
    /// Human-readable wait resource.
    pub wait: String,
}

/// Result of classifying a reference state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Classification {
    /// Every task reached a terminal status.
    Terminal,
    /// At least one task can make progress now.
    Runnable {
        /// Tasks whose step is enabled.
        tasks: Vec<RefTaskId>,
    },
    /// Only timers can make progress.
    ExternallyBlockedTimer {
        /// Next timer deadline.
        deadline: u64,
    },
    /// Only external input can make progress.
    ExternallyBlockedExternal {
        /// Tasks waiting for external input.
        tasks: Vec<RefTaskId>,
    },
    /// Ready work exists but every worker or running permit is held by blocked work.
    SchedulerStarvation {
        /// Ready tasks that cannot run.
        ready: Vec<RefTaskId>,
        /// Tasks holding workers or permits.
        blockers: Vec<RefTaskId>,
    },
    /// Every unfinished task is parked on internal work with no timer or external input.
    DependencyDeadlock {
        /// Waits of every unfinished task, sorted by task id.
        waits: Vec<WaitDescription>,
    },
}

/// A terminal or bounded exploration leaf.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RefTerminal {
    /// Final state.
    pub state: RefState,
    /// Classification of the final state.
    pub classification: Classification,
    /// Steps taken from the initial state.
    pub steps: usize,
    /// True when the exploration stopped at the step limit with work remaining.
    pub truncated: bool,
}

/// Result of bounded exhaustive exploration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExploreReport {
    /// Number of distinct states visited.
    pub states: usize,
    /// Total transitions taken.
    pub transitions: usize,
    /// Leaves of the explored graph.
    pub terminals: Vec<RefTerminal>,
    /// True when a step or state bound truncated the search.
    pub truncated: bool,
}

/// Complete bounded state of the reference machine.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RefState {
    /// Monotonic clock.
    pub now: u64,
    /// Number of worker lanes.
    pub workers: usize,
    tasks: BTreeMap<RefTaskId, RefTask>,
    scopes: BTreeMap<RefScopeId, RefScope>,
    chans: BTreeMap<RefChanId, RefChan>,
    locks: BTreeMap<RefLockId, RefLock>,
    /// Bounded event trace.
    pub trace: Vec<RefEvent>,
}

impl RefState {
    /// Create an empty state with `workers` worker lanes (clamped to 1..=MAX_TASKS).
    pub fn new(workers: usize) -> Self {
        Self {
            now: 0,
            workers: workers.clamp(1, MAX_TASKS),
            tasks: BTreeMap::new(),
            scopes: BTreeMap::new(),
            chans: BTreeMap::new(),
            locks: BTreeMap::new(),
            trace: Vec::new(),
        }
    }

    /// Add a structured scope with optional live and running limits.
    pub fn add_scope(
        &mut self,
        id: RefScopeId,
        limit: Option<usize>,
        running_limit: Option<usize>,
        owner: Option<RefTaskId>,
    ) -> Result<(), RefError> {
        if self.scopes.len() >= MAX_SCOPES {
            return Err(RefError::Bound("MAX_SCOPES"));
        }
        if limit == Some(0) || running_limit == Some(0) {
            return Err(RefError::Bound("scope limits must be positive"));
        }
        self.scopes.insert(
            id,
            RefScope {
                limit,
                running_limit,
                live: 0,
                pending: VecDeque::new(),
                cancelled: false,
                failures: BTreeMap::new(),
                owner,
                external_cancel: false,
            },
        );
        Ok(())
    }

    /// Mark a scope as externally cancellable so `CancelScope` is enabled.
    pub fn enable_external_cancel(&mut self, scope: RefScopeId) -> Result<(), RefError> {
        let Some(s) = self.scopes.get_mut(&scope) else {
            return Err(RefError::Bound("unknown scope"));
        };
        s.external_cancel = true;
        Ok(())
    }

    /// Add a task script. A bounded scope queues the task for admission;
    /// an unbounded scope admits it immediately.
    pub fn add_task(
        &mut self,
        id: RefTaskId,
        scope: RefScopeId,
        program: Vec<RefOp>,
    ) -> Result<(), RefError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(RefError::Bound("MAX_TASKS"));
        }
        let Some(scope_state) = self.scopes.get_mut(&scope) else {
            return Err(RefError::Bound("unknown scope"));
        };
        let pending = scope_state.limit.is_some();
        if pending {
            scope_state.pending.push_back(id);
        } else {
            scope_state.live += 1;
        }
        self.tasks.insert(
            id,
            RefTask {
                scope,
                program,
                pc: 0,
                started: false,
                status: if pending {
                    RefTaskStatus::PendingAdmission
                } else {
                    RefTaskStatus::Runnable
                },
                wait: None,
                outcome: None,
                cancel_requested: false,
                cleanups: Vec::new(),
            },
        );
        Ok(())
    }

    /// Attach `@on_cancel` cleanup labels to a task; they run in reverse order.
    pub fn set_cleanups(
        &mut self,
        task: RefTaskId,
        resources: Vec<String>,
    ) -> Result<(), RefError> {
        let Some(t) = self.tasks.get_mut(&task) else {
            return Err(RefError::Bound("unknown task"));
        };
        if t.cleanups.len() + resources.len() > MAX_TASKS {
            return Err(RefError::Bound("cleanup list"));
        }
        t.cleanups = resources;
        Ok(())
    }

    /// Add a bounded or rendezvous channel (`capacity == 0`).
    pub fn add_chan(&mut self, id: RefChanId, capacity: usize) -> Result<(), RefError> {
        if self.chans.len() >= MAX_CHANNELS {
            return Err(RefError::Bound("MAX_CHANNELS"));
        }
        if capacity > MAX_CHANNEL_CAPACITY {
            return Err(RefError::Bound("MAX_CHANNEL_CAPACITY"));
        }
        self.chans.insert(
            id,
            RefChan {
                cap: capacity,
                buf: VecDeque::new(),
                closed: false,
                send_waiters: VecDeque::new(),
                recv_waiters: VecDeque::new(),
            },
        );
        Ok(())
    }

    /// Add a fair ticket lock.
    pub fn add_lock(&mut self, id: RefLockId) -> Result<(), RefError> {
        if self.locks.len() >= MAX_LOCKS {
            return Err(RefError::Bound("MAX_LOCKS"));
        }
        self.locks.insert(
            id,
            RefLock {
                owner: None,
                next_ticket: 0,
                serving_ticket: 0,
                waiters: VecDeque::new(),
            },
        );
        Ok(())
    }

    /// Current buffered item count of a channel.
    pub fn chan_len(&self, id: RefChanId) -> usize {
        self.chans.get(&id).map_or(0, |c| c.buf.len())
    }

    /// Current status of a task.
    pub fn task_status(&self, id: RefTaskId) -> Option<RefTaskStatus> {
        self.tasks.get(&id).map(|t| t.status)
    }

    /// All task identifiers in deterministic order.
    pub fn task_ids(&self) -> Vec<RefTaskId> {
        self.tasks.keys().copied().collect()
    }

    /// Live admitted child count of a scope.
    pub fn scope_live(&self, scope: RefScopeId) -> Option<usize> {
        self.scopes.get(&scope).map(|s| s.live)
    }

    /// Current lock owner, if any.
    pub fn lock_owner(&self, lock: RefLockId) -> Option<RefTaskId> {
        self.locks
            .get(&lock)
            .and_then(|l| l.owner.map(|(id, _)| id))
    }

    /// Buffered channel values in FIFO order.
    pub fn chan_buf(&self, chan: RefChanId) -> Vec<u32> {
        self.chans
            .get(&chan)
            .map(|c| c.buf.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Tasks belonging to a scope.
    pub fn tasks_in_scope(&self, scope: RefScopeId) -> Vec<RefTaskId> {
        self.tasks
            .iter()
            .filter_map(|(&id, task)| (task.scope == scope).then_some(id))
            .collect()
    }

    fn push_trace(&mut self, event: RefEvent) {
        if self.trace.len() >= MAX_TRACE {
            self.trace.remove(0);
        }
        self.trace.push(event);
    }

    fn workers_available(&self) -> usize {
        let blocked = self
            .tasks
            .values()
            .filter(|t| t.status == RefTaskStatus::BlockingForeign)
            .count();
        self.workers.saturating_sub(blocked)
    }

    fn running_blocked(&self, scope: RefScopeId) -> bool {
        let Some(s) = self.scopes.get(&scope) else {
            return false;
        };
        let Some(limit) = s.running_limit else {
            return false;
        };
        let held = self
            .tasks
            .values()
            .filter(|t| t.scope == scope && t.status == RefTaskStatus::BlockingForeign)
            .count();
        held >= limit
    }

    /// Actions enabled in this state.
    pub fn enabled_actions(&self) -> Vec<RefAction> {
        let mut actions = Vec::new();
        let workers_free = self.workers_available() > 0;
        if workers_free {
            for (&id, task) in &self.tasks {
                if task.status == RefTaskStatus::Runnable && !self.running_blocked(task.scope) {
                    actions.push(RefAction::Step(id));
                }
            }
        }
        let mut deadlines = BTreeSet::new();
        for task in self.tasks.values() {
            match &task.wait {
                Some(Wait::Timer(deadline)) => {
                    if *deadline > self.now {
                        deadlines.insert(*deadline);
                    }
                }
                Some(Wait::Recv {
                    deadline: Some(deadline),
                    ..
                })
                | Some(Wait::Send {
                    deadline: Some(deadline),
                    ..
                }) if *deadline > self.now => {
                    deadlines.insert(*deadline);
                }
                _ => {}
            }
        }
        for deadline in deadlines {
            actions.push(RefAction::FireTimer(deadline));
        }
        for (&id, task) in &self.tasks {
            if matches!(task.wait, Some(Wait::External))
                || task.status == RefTaskStatus::BlockingForeign
            {
                actions.push(RefAction::WakeExternal(id));
            }
        }
        for (&scope_id, scope) in &self.scopes {
            if scope.external_cancel && !scope.cancelled && scope.live > 0 {
                actions.push(RefAction::CancelScope(scope_id));
            }
        }
        actions.sort();
        actions.dedup();
        actions
    }

    /// Classify progress, external blocking, scheduler starvation, or deadlock.
    pub fn classify(&self) -> Classification {
        let unfinished: Vec<RefTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| (!task.status.is_terminal()).then_some(id))
            .collect();
        if unfinished.is_empty() {
            return Classification::Terminal;
        }
        let workers_free = self.workers_available() > 0;
        let ready: Vec<RefTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| {
                (task.status == RefTaskStatus::Runnable
                    && workers_free
                    && !self.running_blocked(task.scope))
                .then_some(id)
            })
            .collect();
        if !ready.is_empty() {
            return Classification::Runnable { tasks: ready };
        }
        let all_ready: Vec<RefTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| (task.status == RefTaskStatus::Runnable).then_some(id))
            .collect();
        if !all_ready.is_empty() {
            let blockers: Vec<RefTaskId> = self
                .tasks
                .iter()
                .filter_map(|(&id, task)| {
                    (task.status == RefTaskStatus::BlockingForeign).then_some(id)
                })
                .collect();
            return Classification::SchedulerStarvation {
                ready: all_ready,
                blockers,
            };
        }
        let mut next_timer: Option<u64> = None;
        for task in self.tasks.values() {
            let deadline = match &task.wait {
                Some(Wait::Timer(deadline)) => Some(*deadline),
                Some(Wait::Recv {
                    deadline: Some(deadline),
                    ..
                })
                | Some(Wait::Send {
                    deadline: Some(deadline),
                    ..
                }) => Some(*deadline),
                _ => None,
            };
            if let Some(d) = deadline {
                next_timer = Some(next_timer.map_or(d, |cur| cur.min(d)));
            }
        }
        if let Some(deadline) = next_timer {
            return Classification::ExternallyBlockedTimer { deadline };
        }
        let external: Vec<RefTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| {
                (matches!(task.wait, Some(Wait::External))
                    || task.status == RefTaskStatus::BlockingForeign)
                    .then_some(id)
            })
            .collect();
        if !external.is_empty() {
            return Classification::ExternallyBlockedExternal { tasks: external };
        }
        let waits = unfinished
            .iter()
            .filter_map(|id| {
                let task = &self.tasks[id];
                let wait = match task.status {
                    RefTaskStatus::PendingAdmission => return None,
                    RefTaskStatus::BlockingForeign => "blocking foreign call".to_owned(),
                    RefTaskStatus::Runnable => "runnable".to_owned(),
                    RefTaskStatus::Parked => match &task.wait {
                        Some(Wait::Send { chan, .. }) => {
                            format!("send on channel {}", chan.0)
                        }
                        Some(Wait::Recv { chan, .. }) => {
                            format!("recv on channel {}", chan.0)
                        }
                        Some(Wait::Lock(lock)) => format!("lock {}", lock.0),
                        Some(Wait::Slot(scope)) => {
                            format!("task slot in scope {}", scope.0)
                        }
                        Some(Wait::Join(scope)) => format!("join of scope {}", scope.0),
                        Some(Wait::Timer(_)) => "timer".to_owned(),
                        Some(Wait::External) => "external input".to_owned(),
                        None => "parked".to_owned(),
                    },
                    RefTaskStatus::Done | RefTaskStatus::Trapped | RefTaskStatus::Cancelled => {
                        return None
                    }
                };
                Some(WaitDescription { task: *id, wait })
            })
            .collect();
        Classification::DependencyDeadlock { waits }
    }

    /// Apply one enabled action, returning the successor state.
    pub fn transition(&self, action: RefAction) -> Result<RefState, RefError> {
        if !self.enabled_actions().contains(&action) {
            return Err(RefError::Disabled(action));
        }
        let mut next = self.clone();
        match action {
            RefAction::Step(id) => next.step_task(id)?,
            RefAction::FireTimer(deadline) => next.fire_timer(deadline)?,
            RefAction::WakeExternal(id) => next.wake_external(id)?,
            RefAction::CancelScope(scope) => next.cancel_scope(scope),
        }
        if next.tasks.len() > MAX_TASKS || next.trace.len() > MAX_TRACE {
            return Err(RefError::Bound("state growth"));
        }
        Ok(next)
    }

    fn step_task(&mut self, id: RefTaskId) -> Result<(), RefError> {
        let task = self
            .tasks
            .get(&id)
            .cloned()
            .ok_or(RefError::Bound("task"))?;
        if task.status != RefTaskStatus::Runnable {
            return Err(RefError::Bound("task not runnable"));
        }
        self.tasks.get_mut(&id).expect("task").started = true;
        if let Some(outcome) = task.outcome.clone() {
            self.apply_outcome(id, outcome);
            return Ok(());
        }
        if let Some(wait) = task.wait.clone() {
            self.resume_wait(id, wait, task.cancel_requested)?;
            return Ok(());
        }
        let immediate_trap = match task.program.get(task.pc) {
            Some(RefOp::Trap(_)) => true,
            Some(RefOp::Return(status)) => *status != 0,
            _ => false,
        };
        if task.cancel_requested && !immediate_trap {
            self.cancel_task_now(id);
            return Ok(());
        }
        let Some(op) = task.program.get(task.pc).cloned() else {
            self.finish_done(id);
            return Ok(());
        };
        match op {
            RefOp::Work(value) => {
                self.push_trace(RefEvent::Work { task: id, value });
                self.advance_pc(id);
            }
            RefOp::Yield => {
                self.advance_pc(id);
            }
            RefOp::Send {
                chan,
                value,
                deadline,
            } => {
                self.start_send(id, chan, value, deadline)?;
            }
            RefOp::Recv { chan, deadline } => {
                self.start_recv(id, chan, deadline)?;
            }
            RefOp::Lock(lock) => {
                self.start_lock(id, lock)?;
            }
            RefOp::Unlock(lock) => {
                self.do_unlock(id, lock)?;
            }
            RefOp::SleepUntil(deadline) => {
                if deadline <= self.now {
                    self.advance_pc(id);
                } else {
                    self.park(id, Wait::Timer(deadline));
                }
            }
            RefOp::ExternalWait => {
                self.park(id, Wait::External);
            }
            RefOp::BlockingHold => {
                let t = self.tasks.get_mut(&id).expect("task");
                t.status = RefTaskStatus::BlockingForeign;
                t.wait = Some(Wait::External);
            }
            RefOp::Trap(code) => {
                self.trap_task(id, code);
            }
            RefOp::Return(status) => {
                if status == 0 {
                    self.finish_done(id);
                } else {
                    self.trap_task(id, status);
                }
            }
            RefOp::CloseChan(chan) => {
                self.close_chan(chan);
                self.advance_pc(id);
            }
            RefOp::CancelScope(scope) => {
                self.cancel_scope(scope);
                self.advance_pc(id);
            }
            RefOp::Admit(scope) => {
                self.try_admit(id, scope)?;
            }
            RefOp::JoinScope(scope) => {
                self.try_join(id, scope)?;
            }
        }
        Ok(())
    }

    fn resume_wait(
        &mut self,
        id: RefTaskId,
        wait: Wait,
        cancel_requested: bool,
    ) -> Result<(), RefError> {
        match wait {
            Wait::Send {
                chan,
                value,
                deadline,
            } => {
                if cancel_requested {
                    self.remove_send_waiter(chan, id);
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.push_trace(RefEvent::SendCancelled {
                        task: id,
                        chan,
                        value,
                    });
                    self.cancel_task_now(id);
                } else if let Some(outcome) = self.poll_send_axis(id, chan, value, deadline, false)
                {
                    self.finish_poll_outcome(id, outcome);
                } else {
                    self.park(
                        id,
                        Wait::Send {
                            chan,
                            value,
                            deadline,
                        },
                    );
                }
            }
            Wait::Recv { chan, deadline } => {
                let outcome = self.poll_recv_axis(id, chan, deadline, cancel_requested);
                if let Some(outcome) = outcome {
                    self.finish_poll_outcome(id, outcome);
                } else if cancel_requested {
                    self.remove_recv_waiter(chan, id);
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.push_trace(RefEvent::RecvCancelled { task: id, chan });
                    self.cancel_task_now(id);
                } else {
                    self.park(id, Wait::Recv { chan, deadline });
                }
            }
            Wait::Lock(lock) => {
                if cancel_requested {
                    self.remove_lock_waiter(lock, id);
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.cancel_task_now(id);
                } else if self.try_acquire_lock(id, lock) {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.push_trace(RefEvent::LockAcquire { task: id, lock });
                    self.advance_pc(id);
                } else {
                    self.park(id, Wait::Lock(lock));
                }
            }
            Wait::Slot(scope) => {
                if cancel_requested {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.cancel_task_now(id);
                } else {
                    self.try_admit(id, scope)?;
                }
            }
            Wait::Join(scope) => {
                if !self.scope_complete(scope) {
                    if cancel_requested {
                        self.cancel_scope(scope);
                    }
                    self.park(id, Wait::Join(scope));
                } else if cancel_requested {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    let failure = self
                        .scopes
                        .get(&scope)
                        .and_then(|s| s.failures.iter().next().map(|(_, &code)| code));
                    match failure {
                        Some(code) => {
                            self.trap_task(id, code);
                        }
                        None => self.cancel_task_now(id),
                    }
                } else {
                    self.try_join(id, scope)?;
                }
            }
            Wait::Timer(deadline) => {
                if cancel_requested {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.cancel_task_now(id);
                } else if self.now >= deadline {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.advance_pc(id);
                } else {
                    self.park(id, Wait::Timer(deadline));
                }
            }
            Wait::External => {
                if cancel_requested {
                    self.tasks.get_mut(&id).expect("task").wait = None;
                    self.cancel_task_now(id);
                } else {
                    self.park(id, Wait::External);
                }
            }
        }
        Ok(())
    }

    fn finish_poll_outcome(&mut self, id: RefTaskId, outcome: RefOutcome) {
        let task = self.tasks.get_mut(&id).expect("task");
        task.wait = None;
        task.outcome = None;
        self.apply_outcome(id, outcome);
    }

    fn chan_of_send_op(&self, id: RefTaskId) -> RefChanId {
        if let Some(t) = self.tasks.get(&id) {
            if let Some(RefOp::Send { chan, .. }) = t.program.get(t.pc) {
                return *chan;
            }
            if let Some(t) = self.tasks.get(&id) {
                if t.pc > 0 {
                    if let Some(RefOp::Send { chan, .. }) = t.program.get(t.pc - 1) {
                        return *chan;
                    }
                }
            }
        }
        RefChanId(0)
    }

    fn chan_of_recv_op(&self, id: RefTaskId) -> RefChanId {
        if let Some(t) = self.tasks.get(&id) {
            if let Some(RefOp::Recv { chan, .. }) = t.program.get(t.pc) {
                return *chan;
            }
            if t.pc > 0 {
                if let Some(RefOp::Recv { chan, .. }) = t.program.get(t.pc - 1) {
                    return *chan;
                }
            }
        }
        RefChanId(0)
    }

    fn advance_pc(&mut self, id: RefTaskId) {
        let done = {
            let task = self.tasks.get_mut(&id).expect("task");
            task.pc += 1;
            task.pc >= task.program.len()
        };
        if done {
            self.finish_done(id);
        }
    }

    fn apply_outcome(&mut self, id: RefTaskId, outcome: RefOutcome) {
        let task = self.tasks.get_mut(&id).expect("task");
        task.outcome = None;
        task.wait = None;
        match outcome {
            RefOutcome::SendOk(value) => {
                self.push_trace(RefEvent::SendAccepted {
                    task: id,
                    chan: self.chan_of_send_op(id),
                    value,
                });
                self.advance_pc(id);
            }
            RefOutcome::SendClosed(value) => {
                self.push_trace(RefEvent::SendClosed {
                    task: id,
                    chan: self.chan_of_send_op(id),
                    value,
                });
                self.advance_pc(id);
            }
            RefOutcome::SendTimedOut(value) => {
                self.push_trace(RefEvent::SendTimedOut {
                    task: id,
                    chan: self.chan_of_send_op(id),
                    value,
                });
                self.advance_pc(id);
            }
            RefOutcome::SendCancelled(value) => {
                self.push_trace(RefEvent::SendCancelled {
                    task: id,
                    chan: self.chan_of_send_op(id),
                    value,
                });
                self.cancel_task_now(id);
            }
            RefOutcome::RecvItem(value) => {
                self.push_trace(RefEvent::RecvItem {
                    task: id,
                    chan: self.chan_of_recv_op(id),
                    value,
                });
                self.advance_pc(id);
            }
            RefOutcome::RecvClosed => {
                self.push_trace(RefEvent::RecvClosed {
                    task: id,
                    chan: self.chan_of_recv_op(id),
                });
                self.advance_pc(id);
            }
            RefOutcome::RecvTimedOut => {
                self.push_trace(RefEvent::RecvTimedOut {
                    task: id,
                    chan: self.chan_of_recv_op(id),
                });
                self.advance_pc(id);
            }
            RefOutcome::RecvCancelled => {
                self.push_trace(RefEvent::RecvCancelled {
                    task: id,
                    chan: self.chan_of_recv_op(id),
                });
                self.cancel_task_now(id);
            }
            RefOutcome::JoinFailed(_) => {
                self.trap_task(id, 1);
            }
        }
    }

    fn park(&mut self, id: RefTaskId, wait: Wait) {
        let task = self.tasks.get_mut(&id).expect("task");
        task.status = RefTaskStatus::Parked;
        task.wait = Some(wait);
    }

    fn start_send(
        &mut self,
        id: RefTaskId,
        chan: RefChanId,
        value: u32,
        deadline: Option<u64>,
    ) -> Result<(), RefError> {
        let Some(ch) = self.chans.get(&chan).cloned() else {
            return Err(RefError::Bound("unknown channel"));
        };
        if ch.closed {
            self.push_trace(RefEvent::SendClosed {
                task: id,
                chan,
                value,
            });
            self.advance_pc(id);
            return Ok(());
        }
        if ch.cap == 0 {
            if let Some(receiver) = self.pop_recv_waiter(chan) {
                self.deliver_recv(receiver, RefOutcome::RecvItem(value));
                self.push_trace(RefEvent::SendAccepted {
                    task: id,
                    chan,
                    value,
                });
                self.advance_pc(id);
                return Ok(());
            }
            if deadline.is_some_and(|dl| self.now >= dl) {
                self.push_trace(RefEvent::SendTimedOut {
                    task: id,
                    chan,
                    value,
                });
                self.advance_pc(id);
                return Ok(());
            }
        } else if ch.buf.len() < ch.cap {
            self.chans
                .get_mut(&chan)
                .expect("chan")
                .buf
                .push_back(value);
            if let Some(receiver) = self.pop_recv_waiter(chan) {
                self.wake_recv_retry(receiver);
            }
            self.push_trace(RefEvent::SendAccepted {
                task: id,
                chan,
                value,
            });
            self.advance_pc(id);
            return Ok(());
        } else if deadline.is_some_and(|dl| self.now >= dl) {
            self.push_trace(RefEvent::SendTimedOut {
                task: id,
                chan,
                value,
            });
            self.advance_pc(id);
            return Ok(());
        }
        self.chans
            .get_mut(&chan)
            .expect("chan")
            .send_waiters
            .push_back(id);
        self.park(
            id,
            Wait::Send {
                chan,
                value,
                deadline,
            },
        );
        Ok(())
    }

    fn start_recv(
        &mut self,
        id: RefTaskId,
        chan: RefChanId,
        deadline: Option<u64>,
    ) -> Result<(), RefError> {
        let Some(ch) = self.chans.get(&chan).cloned() else {
            return Err(RefError::Bound("unknown channel"));
        };
        if let Some(value) = ch.buf.front().copied() {
            self.chans.get_mut(&chan).expect("chan").buf.pop_front();
            self.after_recv_take(chan, id);
            self.push_trace(RefEvent::RecvItem {
                task: id,
                chan,
                value,
            });
            self.advance_pc(id);
            return Ok(());
        }
        if ch.cap == 0 {
            if let Some(sender) = self.pop_send_waiter(chan) {
                let sender_wait = self.tasks.get(&sender).and_then(|t| t.wait.clone());
                if let Some(Wait::Send { value, .. }) = sender_wait {
                    let sender_task = self.tasks.get_mut(&sender).expect("sender");
                    sender_task.wait = None;
                    sender_task.outcome = Some(RefOutcome::SendOk(value));
                    sender_task.status = RefTaskStatus::Runnable;
                    self.push_trace(RefEvent::RecvItem {
                        task: id,
                        chan,
                        value,
                    });
                    self.advance_pc(id);
                    return Ok(());
                }
            }
        }
        if ch.closed {
            self.push_trace(RefEvent::RecvClosed { task: id, chan });
            self.advance_pc(id);
            return Ok(());
        }
        if deadline.is_some_and(|dl| self.now >= dl) {
            self.push_trace(RefEvent::RecvTimedOut { task: id, chan });
            self.advance_pc(id);
            return Ok(());
        }
        if !self
            .chans
            .get(&chan)
            .expect("chan")
            .recv_waiters
            .contains(&id)
        {
            self.chans
                .get_mut(&chan)
                .expect("chan")
                .recv_waiters
                .push_back(id);
        }
        self.park(id, Wait::Recv { chan, deadline });
        Ok(())
    }

    fn after_recv_take(&mut self, chan: RefChanId, _receiver: RefTaskId) {
        if let Some(sender) = self.pop_send_waiter(chan) {
            if let Some(Wait::Send { value, .. }) =
                self.tasks.get(&sender).and_then(|t| t.wait.clone())
            {
                let ch = self.chans.get_mut(&chan).expect("chan");
                if ch.cap > 0 && ch.buf.len() < ch.cap {
                    ch.buf.push_back(value);
                    let sender_task = self.tasks.get_mut(&sender).expect("sender");
                    sender_task.wait = None;
                    sender_task.outcome = Some(RefOutcome::SendOk(value));
                    sender_task.status = RefTaskStatus::Runnable;
                } else {
                    ch.send_waiters.push_front(sender);
                }
            }
        }
        let receiver_waiting = !self.chans.get(&chan).expect("chan").buf.is_empty();
        if receiver_waiting {
            if let Some(waiter) = self.pop_recv_waiter(chan) {
                self.wake_recv_retry(waiter);
            }
        }
    }

    fn poll_send_axis(
        &mut self,
        _id: RefTaskId,
        chan: RefChanId,
        value: u32,
        deadline: Option<u64>,
        cancelled: bool,
    ) -> Option<RefOutcome> {
        if cancelled {
            return Some(RefOutcome::SendCancelled(value));
        }
        let Some(ch) = self.chans.get(&chan).cloned() else {
            return Some(RefOutcome::SendClosed(value));
        };
        if ch.closed {
            return Some(RefOutcome::SendClosed(value));
        }
        if ch.cap == 0 {
            if let Some(receiver) = self.pop_recv_waiter(chan) {
                self.deliver_recv(receiver, RefOutcome::RecvItem(value));
                return Some(RefOutcome::SendOk(value));
            }
            if deadline.is_some_and(|dl| self.now >= dl) {
                return Some(RefOutcome::SendTimedOut(value));
            }
            return None;
        }
        if ch.buf.len() < ch.cap {
            self.chans
                .get_mut(&chan)
                .expect("chan")
                .buf
                .push_back(value);
            if let Some(receiver) = self.pop_recv_waiter(chan) {
                self.wake_recv_retry(receiver);
            }
            return Some(RefOutcome::SendOk(value));
        }
        if deadline.is_some_and(|dl| self.now >= dl) {
            return Some(RefOutcome::SendTimedOut(value));
        }
        None
    }

    fn poll_recv_axis(
        &mut self,
        id: RefTaskId,
        chan: RefChanId,
        deadline: Option<u64>,
        cancelled: bool,
    ) -> Option<RefOutcome> {
        let Some(ch) = self.chans.get(&chan).cloned() else {
            return Some(RefOutcome::RecvClosed);
        };
        if let Some(value) = ch.buf.front().copied() {
            self.chans.get_mut(&chan).expect("chan").buf.pop_front();
            self.after_recv_take(chan, id);
            return Some(RefOutcome::RecvItem(value));
        }
        if ch.cap == 0 {
            if let Some(sender) = self.pop_send_waiter(chan) {
                if let Some(Wait::Send { value, .. }) =
                    self.tasks.get(&sender).and_then(|t| t.wait.clone())
                {
                    let sender_task = self.tasks.get_mut(&sender).expect("sender");
                    sender_task.wait = None;
                    sender_task.outcome = Some(RefOutcome::SendOk(value));
                    sender_task.status = RefTaskStatus::Runnable;
                    return Some(RefOutcome::RecvItem(value));
                }
            }
        }
        if ch.closed {
            self.remove_recv_waiter(chan, id);
            return Some(RefOutcome::RecvClosed);
        }
        if cancelled {
            self.remove_recv_waiter(chan, id);
            return Some(RefOutcome::RecvCancelled);
        }
        if deadline.is_some_and(|dl| self.now >= dl) {
            self.remove_recv_waiter(chan, id);
            return Some(RefOutcome::RecvTimedOut);
        }
        if !self
            .chans
            .get(&chan)
            .expect("chan")
            .recv_waiters
            .contains(&id)
        {
            self.chans
                .get_mut(&chan)
                .expect("chan")
                .recv_waiters
                .push_back(id);
        }
        None
    }

    fn deliver_recv(&mut self, receiver: RefTaskId, outcome: RefOutcome) {
        let task = self.tasks.get_mut(&receiver).expect("receiver");
        task.wait = None;
        task.outcome = Some(outcome);
        task.status = RefTaskStatus::Runnable;
    }

    fn wake_recv_retry(&mut self, receiver: RefTaskId) {
        if let Some(task) = self.tasks.get_mut(&receiver) {
            if task.status == RefTaskStatus::Parked {
                task.status = RefTaskStatus::Runnable;
            }
        }
    }

    fn pop_recv_waiter(&mut self, chan: RefChanId) -> Option<RefTaskId> {
        self.chans
            .get_mut(&chan)
            .and_then(|c| c.recv_waiters.pop_front())
    }

    fn pop_send_waiter(&mut self, chan: RefChanId) -> Option<RefTaskId> {
        self.chans
            .get_mut(&chan)
            .and_then(|c| c.send_waiters.pop_front())
    }

    fn remove_recv_waiter(&mut self, chan: RefChanId, id: RefTaskId) {
        if let Some(ch) = self.chans.get_mut(&chan) {
            ch.recv_waiters.retain(|&t| t != id);
        }
    }

    fn remove_send_waiter(&mut self, chan: RefChanId, id: RefTaskId) {
        if let Some(ch) = self.chans.get_mut(&chan) {
            ch.send_waiters.retain(|&t| t != id);
        }
    }

    fn start_lock(&mut self, id: RefTaskId, lock: RefLockId) -> Result<(), RefError> {
        let Some(lk) = self.locks.get(&lock).cloned() else {
            return Err(RefError::Bound("unknown lock"));
        };
        if lk.owner.is_some_and(|(owner, _)| owner == id) {
            self.trap_task(id, 5);
            return Ok(());
        }
        if lk.owner.is_none() && lk.waiters.is_empty() {
            let t = self.locks.get_mut(&lock).expect("lock");
            let ticket = t.next_ticket;
            t.next_ticket = t.next_ticket.saturating_add(1);
            t.serving_ticket = ticket;
            t.owner = Some((id, ticket));
            self.push_trace(RefEvent::LockAcquire { task: id, lock });
            self.advance_pc(id);
            return Ok(());
        }
        if lk.owner.is_none() && lk.waiters.front().is_some_and(|&(t, _)| t == id) {
            let t = self.locks.get_mut(&lock).expect("lock");
            let (_, ticket) = t.waiters.pop_front().unwrap_or((id, t.serving_ticket));
            t.serving_ticket = ticket;
            t.owner = Some((id, ticket));
            self.push_trace(RefEvent::LockAcquire { task: id, lock });
            self.advance_pc(id);
            return Ok(());
        }
        let t = self.locks.get_mut(&lock).expect("lock");
        if !t.waiters.iter().any(|&(tid, _)| tid == id) {
            let ticket = t.next_ticket;
            t.next_ticket = t.next_ticket.saturating_add(1);
            t.waiters.push_back((id, ticket));
        }
        self.park(id, Wait::Lock(lock));
        Ok(())
    }

    fn try_acquire_lock(&mut self, id: RefTaskId, lock: RefLockId) -> bool {
        let Some(lk) = self.locks.get(&lock) else {
            return false;
        };
        if lk.owner.is_none() && lk.waiters.front().is_some_and(|&(t, _)| t == id) {
            let t = self.locks.get_mut(&lock).expect("lock");
            let (_, ticket) = t.waiters.pop_front().unwrap_or((id, t.serving_ticket));
            t.serving_ticket = ticket;
            t.owner = Some((id, ticket));
            true
        } else if lk.owner.is_none() && lk.waiters.is_empty() {
            let t = self.locks.get_mut(&lock).expect("lock");
            let ticket = t.next_ticket;
            t.next_ticket = t.next_ticket.saturating_add(1);
            t.serving_ticket = ticket;
            t.owner = Some((id, ticket));
            true
        } else {
            false
        }
    }

    fn do_unlock(&mut self, id: RefTaskId, lock: RefLockId) -> Result<(), RefError> {
        let Some(lk) = self.locks.get_mut(&lock) else {
            return Err(RefError::Bound("unknown lock"));
        };
        let released = matches!(lk.owner, Some((owner, _)) if owner == id);
        if !released {
            self.trap_task(id, 1);
            return Ok(());
        }
        lk.owner = None;
        let next = lk.waiters.front().map(|&(t, _)| t);
        self.push_trace(RefEvent::LockRelease { task: id, lock });
        if let Some(next) = next {
            if let Some(task) = self.tasks.get_mut(&next) {
                if task.status == RefTaskStatus::Parked {
                    task.status = RefTaskStatus::Runnable;
                }
            }
        }
        self.advance_pc(id);
        Ok(())
    }

    fn remove_lock_waiter(&mut self, lock: RefLockId, id: RefTaskId) {
        let mut wake = None;
        if let Some(lk) = self.locks.get_mut(&lock) {
            let was_front = lk.waiters.front().is_some_and(|&(t, _)| t == id);
            lk.waiters.retain(|&(t, _)| t != id);
            if was_front && lk.owner.is_none() {
                wake = lk.waiters.front().map(|&(t, _)| t);
            }
        }
        if let Some(next) = wake {
            if let Some(task) = self.tasks.get_mut(&next) {
                if task.status == RefTaskStatus::Parked {
                    task.status = RefTaskStatus::Runnable;
                }
            }
        }
    }

    fn close_chan(&mut self, chan: RefChanId) {
        let (senders, receivers) = {
            let Some(ch) = self.chans.get_mut(&chan) else {
                return;
            };
            if ch.closed {
                return;
            }
            ch.closed = true;
            let senders: Vec<RefTaskId> = ch.send_waiters.drain(..).collect();
            let receivers: Vec<RefTaskId> = ch.recv_waiters.drain(..).collect();
            (senders, receivers)
        };
        self.push_trace(RefEvent::Closed { chan });
        for sender in senders {
            let wait = self.tasks.get(&sender).and_then(|t| t.wait.clone());
            if let Some(Wait::Send { value, .. }) = wait {
                let task = self.tasks.get_mut(&sender).expect("sender");
                task.wait = None;
                task.outcome = Some(RefOutcome::SendClosed(value));
                task.status = RefTaskStatus::Runnable;
            }
        }
        for receiver in receivers {
            self.wake_recv_retry(receiver);
        }
    }

    fn try_admit(&mut self, id: RefTaskId, scope: RefScopeId) -> Result<(), RefError> {
        let Some(scope_state) = self.scopes.get(&scope).cloned() else {
            return Err(RefError::Bound("unknown scope"));
        };
        if scope_state.pending.is_empty() {
            self.tasks.get_mut(&id).expect("task").wait = None;
            self.advance_pc(id);
            return Ok(());
        }
        let can_admit = scope_state
            .limit
            .map_or(true, |limit| scope_state.live < limit);
        if !can_admit {
            self.park(id, Wait::Slot(scope));
            return Ok(());
        }
        let child = self
            .scopes
            .get_mut(&scope)
            .expect("scope")
            .pending
            .pop_front()
            .expect("pending");
        {
            let s = self.scopes.get_mut(&scope).expect("scope");
            s.live += 1;
        }
        {
            let task = self.tasks.get_mut(&child).expect("child");
            task.status = RefTaskStatus::Runnable;
        }
        self.tasks.get_mut(&id).expect("task").wait = None;
        self.advance_pc(id);
        Ok(())
    }

    fn try_join(&mut self, id: RefTaskId, scope: RefScopeId) -> Result<(), RefError> {
        let complete = self.scope_complete(scope);
        if !complete {
            self.park(id, Wait::Join(scope));
            return Ok(());
        }
        let failure = self
            .scopes
            .get(&scope)
            .and_then(|s| s.failures.iter().next().map(|(_, &code)| code));
        self.tasks.get_mut(&id).expect("task").wait = None;
        match failure {
            Some(code) => {
                self.trap_task(id, code);
            }
            None => self.advance_pc(id),
        }
        Ok(())
    }

    fn scope_complete(&self, scope: RefScopeId) -> bool {
        self.scopes
            .get(&scope)
            .is_some_and(|s| s.live == 0 && s.pending.is_empty())
    }

    fn fire_timer(&mut self, deadline: u64) -> Result<(), RefError> {
        if deadline <= self.now {
            return Err(RefError::Bound("non-future timer"));
        }
        self.now = deadline;
        let ids: Vec<RefTaskId> = self.tasks.keys().copied().collect();
        for id in ids {
            let Some(task) = self.tasks.get(&id).cloned() else {
                continue;
            };
            if task.status.is_terminal() {
                continue;
            }
            match task.wait.clone() {
                Some(Wait::Recv {
                    chan,
                    deadline: Some(dl),
                }) if dl <= self.now => {
                    let parked_here = self
                        .chans
                        .get(&chan)
                        .is_some_and(|c| c.recv_waiters.contains(&id));
                    if parked_here {
                        self.remove_recv_waiter(chan, id);
                        let t = self.tasks.get_mut(&id).expect("task");
                        t.wait = None;
                        t.outcome = Some(RefOutcome::RecvTimedOut);
                        t.status = RefTaskStatus::Runnable;
                    }
                }
                Some(Wait::Send {
                    chan,
                    value,
                    deadline: Some(dl),
                }) if dl <= self.now => {
                    let parked_here = self
                        .chans
                        .get(&chan)
                        .is_some_and(|c| c.send_waiters.contains(&id));
                    if parked_here {
                        self.remove_send_waiter(chan, id);
                        let t = self.tasks.get_mut(&id).expect("task");
                        t.wait = None;
                        t.outcome = Some(RefOutcome::SendTimedOut(value));
                        t.status = RefTaskStatus::Runnable;
                    }
                }
                Some(Wait::Timer(dl)) if dl <= self.now && task.status == RefTaskStatus::Parked => {
                    let t = self.tasks.get_mut(&id).expect("task");
                    t.status = RefTaskStatus::Runnable;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn wake_external(&mut self, id: RefTaskId) -> Result<(), RefError> {
        let Some(task) = self.tasks.get_mut(&id) else {
            return Err(RefError::Bound("unknown task"));
        };
        let wake = task.status == RefTaskStatus::BlockingForeign
            || (matches!(task.wait, Some(Wait::External)) && task.status == RefTaskStatus::Parked);
        if !wake {
            return Err(RefError::Bound("task is not externally parked"));
        }
        let cancelled = task.cancel_requested;
        task.status = RefTaskStatus::Runnable;
        task.wait = None;
        let done = {
            if !cancelled {
                task.pc += 1;
            }
            task.pc >= task.program.len()
        };
        if cancelled {
            self.cancel_task_now(id);
        } else if done {
            self.finish_done(id);
        }
        Ok(())
    }

    fn cancel_scope(&mut self, scope: RefScopeId) {
        let nested: Vec<RefScopeId> = self
            .scopes
            .iter()
            .filter_map(|(&sid, s)| {
                s.owner
                    .filter(|&owner| self.tasks.get(&owner).is_some_and(|t| t.scope == scope))
                    .map(|_| sid)
            })
            .collect();
        for inner in nested {
            self.cancel_scope(inner);
        }
        let Some(s) = self.scopes.get_mut(&scope) else {
            return;
        };
        if s.cancelled {
            return;
        }
        s.cancelled = true;
        let pending: Vec<RefTaskId> = s.pending.drain(..).collect();
        for id in pending {
            let is_pending = self
                .tasks
                .get(&id)
                .is_some_and(|t| t.status == RefTaskStatus::PendingAdmission);
            if is_pending {
                self.run_cleanups(id);
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.status = RefTaskStatus::Cancelled;
                }
            }
        }
        self.wake_scope_waiters(scope);
        let members: Vec<RefTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, t)| (t.scope == scope && !t.status.is_terminal()).then_some(id))
            .collect();
        self.push_trace(RefEvent::ScopeCancelled { scope });
        for id in members {
            self.request_cancel(id);
        }
    }

    fn request_cancel(&mut self, id: RefTaskId) {
        let waiting_incomplete_join = self.tasks.get(&id).and_then(|task| match task.wait {
            Some(Wait::Join(scope)) if !self.scope_complete(scope) => Some(scope),
            _ => None,
        });
        let Some(task) = self.tasks.get_mut(&id) else {
            return;
        };
        if task.status.is_terminal() {
            return;
        }
        task.cancel_requested = true;
        if waiting_incomplete_join.is_some() {
            return;
        }
        match task.status {
            RefTaskStatus::Parked => {
                task.status = RefTaskStatus::Runnable;
            }
            RefTaskStatus::PendingAdmission => {
                task.status = RefTaskStatus::Cancelled;
            }
            _ => {}
        }
    }

    fn release_owned_locks(&mut self, id: RefTaskId) {
        let locks: Vec<RefLockId> = self.locks.keys().copied().collect();
        for lock in locks {
            let owned = self
                .locks
                .get(&lock)
                .is_some_and(|l| l.owner.is_some_and(|(owner, _)| owner == id));
            if !owned {
                continue;
            }
            let next = {
                let lk = self.locks.get_mut(&lock).expect("lock");
                lk.owner = None;
                lk.waiters.front().map(|&(t, _)| t)
            };
            self.push_trace(RefEvent::LockRelease { task: id, lock });
            if let Some(next) = next {
                if let Some(task) = self.tasks.get_mut(&next) {
                    if task.status == RefTaskStatus::Parked {
                        task.status = RefTaskStatus::Runnable;
                    }
                }
            }
        }
    }

    fn cancel_task_now(&mut self, id: RefTaskId) {
        if self.tasks.get(&id).map_or(true, |t| t.status.is_terminal()) {
            return;
        }
        let task = self.tasks.get(&id).cloned().expect("task");
        if let Some(Wait::Send { chan, value, .. }) = task.wait.clone() {
            self.remove_send_waiter(chan, id);
            self.push_trace(RefEvent::SendCancelled {
                task: id,
                chan,
                value,
            });
        }
        if let Some(Wait::Recv { chan, .. }) = task.wait.clone() {
            self.remove_recv_waiter(chan, id);
            self.push_trace(RefEvent::RecvCancelled { task: id, chan });
        }
        if let Some(Wait::Lock(lock)) = task.wait.clone() {
            self.remove_lock_waiter(lock, id);
        }
        if let Some(task) = self.tasks.get_mut(&id) {
            task.wait = None;
            task.outcome = None;
        }
        self.release_owned_locks(id);
        self.run_cleanups(id);
        if let Some(task) = self.tasks.get_mut(&id) {
            task.status = RefTaskStatus::Cancelled;
        }
        self.finish_terminal(id);
    }

    fn trap_task(&mut self, id: RefTaskId, code: i32) {
        if self.tasks.get(&id).map_or(true, |t| t.status.is_terminal()) {
            return;
        }
        let task = self.tasks.get(&id).cloned().expect("task");
        if let Some(Wait::Send { chan, .. }) | Some(Wait::Recv { chan, .. }) = task.wait {
            if matches!(task.wait, Some(Wait::Send { .. })) {
                self.remove_send_waiter(chan, id);
            } else {
                self.remove_recv_waiter(chan, id);
            }
        }
        if let Some(Wait::Lock(lock)) = task.wait.clone() {
            self.remove_lock_waiter(lock, id);
        }
        self.release_owned_locks(id);
        self.run_cleanups(id);
        self.push_trace(RefEvent::Trap { task: id, code });
        let scope = task.scope;
        if let Some(s) = self.scopes.get_mut(&scope) {
            s.failures.insert(id, code);
        }
        if let Some(t) = self.tasks.get_mut(&id) {
            t.status = RefTaskStatus::Trapped;
            t.wait = None;
            t.outcome = None;
        }
        self.finish_terminal(id);
        self.cancel_scope(scope);
    }

    fn run_cleanups(&mut self, id: RefTaskId) {
        let cleanups = {
            let Some(task) = self.tasks.get_mut(&id) else {
                return;
            };
            std::mem::take(&mut task.cleanups)
        };
        for resource in cleanups.into_iter().rev() {
            self.push_trace(RefEvent::CancelCleanup { task: id, resource });
        }
    }

    fn finish_done(&mut self, id: RefTaskId) {
        if self.tasks.get(&id).map_or(true, |t| t.status.is_terminal()) {
            return;
        }
        let task = self.tasks.get(&id).cloned().expect("task");
        self.push_trace(RefEvent::Done { task: id });
        if let Some(t) = self.tasks.get_mut(&id) {
            t.status = RefTaskStatus::Done;
            t.wait = None;
            t.outcome = None;
        }
        let _ = task;
        self.finish_terminal(id);
    }

    fn finish_terminal(&mut self, id: RefTaskId) {
        let Some(scope) = self.tasks.get(&id).map(|t| t.scope) else {
            return;
        };
        if let Some(s) = self.scopes.get_mut(&scope) {
            s.live = s.live.saturating_sub(1);
        }
        self.wake_scope_waiters(scope);
    }

    fn wake_scope_waiters(&mut self, scope: RefScopeId) {
        let complete = self.scope_complete(scope);
        let ids: Vec<RefTaskId> = self.tasks.keys().copied().collect();
        for id in ids {
            let Some(task) = self.tasks.get(&id) else {
                continue;
            };
            if task.status != RefTaskStatus::Parked {
                continue;
            }
            match task.wait {
                Some(Wait::Slot(s)) if s == scope => {
                    self.tasks.get_mut(&id).expect("task").status = RefTaskStatus::Runnable;
                }
                Some(Wait::Join(s)) if s == scope && complete => {
                    self.tasks.get_mut(&id).expect("task").status = RefTaskStatus::Runnable;
                }
                _ => {}
            }
        }
    }
}

/// Exhaustively explore all enabled interleavings from `initial` up to the
/// given step and state bounds.
pub fn explore(initial: &RefState, max_steps: usize, max_states: usize) -> ExploreReport {
    let mut queue = VecDeque::from([(initial.clone(), 0usize)]);
    let mut seen = HashSet::from([initial.clone()]);
    let mut terminals = Vec::new();
    let mut transitions = 0usize;
    let mut truncated = false;
    while let Some((state, steps)) = queue.pop_front() {
        let actions = state.enabled_actions();
        if actions.is_empty() {
            terminals.push(RefTerminal {
                classification: state.classify(),
                state,
                steps,
                truncated: false,
            });
            continue;
        }
        if steps >= max_steps {
            truncated = true;
            terminals.push(RefTerminal {
                classification: state.classify(),
                state,
                steps,
                truncated: true,
            });
            continue;
        }
        for action in actions {
            let Ok(next) = state.transition(action) else {
                continue;
            };
            transitions += 1;
            if !seen.contains(&next) {
                if seen.len() >= max_states {
                    truncated = true;
                    continue;
                }
                seen.insert(next.clone());
                queue.push_back((next, steps + 1));
            }
        }
    }
    ExploreReport {
        states: seen.len(),
        transitions,
        terminals,
        truncated,
    }
}
