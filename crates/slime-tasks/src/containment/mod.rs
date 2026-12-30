//! Task-level trap containment, LIFO cleanup with double-trap capture, and
//! poisoned-lock unwinding built on [`crate::TaskPool`] and [`crate::Lock`].
//!
//! Unlike structured [`crate::TaskScope`] (which cancels sibling tasks on a
//! trap), [`IsolatedScope`] contains each failure strictly to the task that
//! faulted so healthy siblings run to completion and owners receive a typed
//! [`TaskFailureError`] with exact source location metadata.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use crate::frame::{EventHook, RuntimeEvent, TaskError, TaskId};
use crate::sync::Lock;

/// Trap operation category stored on [`TaskFailureError`] and [`CleanupTrapInfo`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrapKind {
    /// Checked integer overflow (`+`, `-`, `*`, shift, neg, cast).
    IntegerOverflow,
    /// Division or remainder by zero.
    DivideByZero,
    /// Array, slice, or buffer index out of bounds.
    OutOfBounds,
    /// Use of a stale or dropped generational handle.
    StaleHandle,
    /// Explicit panic or caught unwind payload.
    Panic,
    /// Failed assertion or invariant check.
    AssertFailed,
    /// Memory allocation limit exceeded.
    OutOfMemory,
    /// Reached an unreachable control-flow point.
    Unreachable,
    /// Unaligned memory access.
    Alignment,
    /// Handle belongs to a different table.
    WrongTable,
    /// Invalid enum discriminant.
    InvalidEnumTag,
    /// Refinement predicate failed.
    InvalidRefinement,
    /// Call-depth or stack-byte limit exceeded.
    StackLimit,
    /// Null or invalid dereference.
    NullOrBadDeref,
    /// Secondary trap raised during cleanup.
    CleanupTrap,
    /// Attempted to acquire a lock poisoned by a faulting task.
    PoisonedLock,
    /// Cooperative cancellation.
    Cancelled,
}

impl TrapKind {
    /// Canonical short label for diagnostics and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IntegerOverflow => "integer_overflow",
            Self::DivideByZero => "divide_by_zero",
            Self::OutOfBounds => "out_of_bounds",
            Self::StaleHandle => "stale_handle",
            Self::Panic => "panic",
            Self::AssertFailed => "assert_failed",
            Self::OutOfMemory => "out_of_memory",
            Self::Unreachable => "unreachable",
            Self::Alignment => "alignment",
            Self::WrongTable => "wrong_table",
            Self::InvalidEnumTag => "invalid_enum_tag",
            Self::InvalidRefinement => "invalid_refinement",
            Self::StackLimit => "stack_limit",
            Self::NullOrBadDeref => "null_or_bad_deref",
            Self::CleanupTrap => "cleanup_trap",
            Self::PoisonedLock => "poisoned_lock",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Metadata attached to a [`Lock`] released by a faulting task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockPoisonInfo {
    /// Lock resource identifier.
    pub lock_id: u64,
    /// Task that held the lock when it faulted.
    pub poisoned_by_task: TaskId,
    /// Wire trap code from the faulting task.
    pub trap_code: u32,
    /// Source file of the faulting operation.
    pub source_file: String,
    /// Source line of the faulting operation (1-indexed, `0` if unknown).
    pub source_line: u32,
    /// Human-readable fault reason.
    pub message: String,
}

impl fmt::Display for LockPoisonInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lock {} poisoned by task {} (code {}",
            self.lock_id, self.poisoned_by_task.0, self.trap_code
        )?;
        if !self.source_file.is_empty() && self.source_line > 0 {
            write!(f, " at {}:{}", self.source_file, self.source_line)?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for LockPoisonInfo {}

/// Secondary trap raised while unwinding a faulting task's LIFO cleanup stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupTrapInfo {
    /// Wire trap code of the cleanup fault.
    pub trap_code: u32,
    /// Semantic kind of the cleanup fault.
    pub kind: TrapKind,
    /// Source file where the cleanup fault occurred.
    pub source_file: String,
    /// Source line where the cleanup fault occurred.
    pub source_line: u32,
    /// Source column where the cleanup fault occurred.
    pub source_col: u32,
    /// Human-readable reason for the cleanup fault.
    pub message: String,
    /// Number of remaining cleanups that still ran after this secondary trap.
    pub remaining_cleanups_ran: usize,
}

/// Typed failure delivered to the owner of an isolated faulting task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskFailureError {
    /// Identifier of the task that faulted.
    pub task_id: TaskId,
    /// Numeric trap code (`slime_mir::TrapCode as u32`).
    pub trap_code: u32,
    /// Semantic trap category.
    pub kind: TrapKind,
    /// Source file of the primary fault.
    pub source_file: String,
    /// Source line of the primary fault (1-indexed, `0` if unknown).
    pub source_line: u32,
    /// Source column of the primary fault (1-indexed, `0` if unknown).
    pub source_col: u32,
    /// Function name where the primary fault occurred.
    pub function: String,
    /// Human-readable primary fault detail.
    pub message: String,
    /// Count of cleanup handlers executed (including any that trapped).
    pub cleanup_ran: usize,
    /// First secondary trap raised during cleanup, if any.
    pub cleanup_trap: Option<Box<CleanupTrapInfo>>,
    /// Lock IDs released in a poisoned state during task unwind.
    pub poisoned_locks: Vec<u64>,
}

impl TaskFailureError {
    /// Construct a new task failure with source coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        task_id: TaskId,
        trap_code: u32,
        kind: TrapKind,
        source_file: impl Into<String>,
        source_line: u32,
        source_col: u32,
        function: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            task_id,
            trap_code,
            kind,
            source_file: source_file.into(),
            source_line,
            source_col,
            function: function.into(),
            message: message.into(),
            cleanup_ran: 0,
            cleanup_trap: None,
            poisoned_locks: Vec::new(),
        }
    }

    /// Build a [`LockPoisonInfo`] tied to this task failure.
    pub fn poison_info(&self, lock_id: u64) -> LockPoisonInfo {
        LockPoisonInfo {
            lock_id,
            poisoned_by_task: self.task_id,
            trap_code: self.trap_code,
            source_file: self.source_file.clone(),
            source_line: self.source_line,
            message: self.message.clone(),
        }
    }
}

impl fmt::Display for TaskFailureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "task {} trapped [{}] {}: {}",
            self.task_id.0,
            self.trap_code,
            self.kind.as_str(),
            self.message
        )?;
        if !self.source_file.is_empty() {
            if self.source_line > 0 {
                write!(
                    f,
                    " at {}:{}:{}",
                    self.source_file, self.source_line, self.source_col
                )?;
            } else {
                write!(f, " at {}", self.source_file)?;
            }
        }
        if !self.function.is_empty() {
            write!(f, " in {}", self.function)?;
        }
        if let Some(ct) = &self.cleanup_trap {
            write!(
                f,
                " (cleanup trap [{}] {} at {}:{})",
                ct.trap_code, ct.kind.as_str(), ct.source_file, ct.source_line
            )?;
        }
        if !self.poisoned_locks.is_empty() {
            write!(f, " (poisoned locks: {:?})", self.poisoned_locks)?;
        }
        Ok(())
    }
}

impl std::error::Error for TaskFailureError {}

/// Result of an isolated task delivered to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOutcome<T> {
    /// Task returned normally with value `T`.
    Ok(T),
    /// Task faulted; siblings were not cancelled.
    Failed(Box<TaskFailureError>),
}

impl<T> TaskOutcome<T> {
    /// Convert into a standard [`Result`].
    pub fn into_result(self) -> Result<T, Box<TaskFailureError>> {
        match self {
            Self::Ok(v) => Ok(v),
            Self::Failed(err) => Err(err),
        }
    }

    /// True if the task completed without faulting.
    pub const fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

/// Cleanup callback executed in LIFO order when a task finishes or faults.
pub type CleanupCallback = Box<dyn FnOnce() -> Result<(), Box<TaskFailureError>> + Send>;

type LockReleaseCallback = Box<dyn FnOnce(Option<LockPoisonInfo>) + Send>;

struct HeldLockEntry {
    lock_id: u64,
    release: LockReleaseCallback,
}

/// Per-task cleanup and held-lock stack unwound strictly in LIFO order.
#[derive(Default)]
pub struct TaskGuardState {
    cleanups: Vec<CleanupCallback>,
    held_locks: Vec<HeldLockEntry>,
}

impl TaskGuardState {
    /// Create an empty guard stack.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a destructor / cleanup callback to run on task exit or trap.
    pub fn push_cleanup(&mut self, callback: CleanupCallback) {
        self.cleanups.push(callback);
    }

    /// Register a held [`Lock`] so task unwind releases it poisoned on fault.
    pub fn push_lock<T: Send + 'static>(&mut self, lock: Arc<Lock<T>>, holder: TaskId) {
        let lock_id = lock.id().0;
        self.held_locks.push(HeldLockEntry {
            lock_id,
            release: Box::new(move |poison| match poison {
                Some(info) => {
                    let _ = lock.release_poisoned(holder, info);
                }
                None => {
                    let _ = lock.release(holder);
                }
            }),
        });
    }

    /// Remove a lock entry after normal explicit release.
    pub fn pop_lock(&mut self, lock_id: u64) -> bool {
        if let Some(pos) = self.held_locks.iter().rposition(|e| e.lock_id == lock_id) {
            let _ = self.held_locks.remove(pos);
            return true;
        }
        false
    }

    /// Unwind all registered cleanups and held locks in LIFO order.
    ///
    /// Every cleanup runs even if an earlier cleanup traps (double-trap!).
    /// Locks are released after cleanups, poisoned with `primary` when faulting
    /// (or with the cleanup trap if normal exit hit a cleanup trap).
    pub fn unwind(
        &mut self,
        task_id: TaskId,
        mut primary: Option<TaskFailureError>,
    ) -> Option<TaskFailureError> {
        let cleanups: Vec<_> = self.cleanups.drain(..).rev().collect();
        let total = cleanups.len();
        let mut ran = 0usize;
        let mut first_cleanup_trap: Option<CleanupTrapInfo> = None;

        for (idx, cb) in cleanups.into_iter().enumerate() {
            ran += 1;
            let res = catch_unwind(AssertUnwindSafe(cb));
            let trap_opt = match res {
                Ok(Ok(())) => None,
                Ok(Err(err)) => Some(*err),
                Err(payload) => Some(panic_payload_to_error(task_id, payload)),
            };
            if let Some(ct_err) = trap_opt {
                if first_cleanup_trap.is_none() {
                    first_cleanup_trap = Some(CleanupTrapInfo {
                        trap_code: ct_err.trap_code,
                        kind: ct_err.kind,
                        source_file: ct_err.source_file,
                        source_line: ct_err.source_line,
                        source_col: ct_err.source_col,
                        message: ct_err.message,
                        remaining_cleanups_ran: total.saturating_sub(idx + 1),
                    });
                }
            }
        }

        if primary.is_none() {
            if let Some(ref ct) = first_cleanup_trap {
                primary = Some(TaskFailureError::new(
                    task_id,
                    ct.trap_code,
                    TrapKind::CleanupTrap,
                    ct.source_file.clone(),
                    ct.source_line,
                    ct.source_col,
                    "",
                    ct.message.clone(),
                ));
            }
        }

        let locks: Vec<_> = self.held_locks.drain(..).rev().collect();
        let mut poisoned_ids = Vec::new();
        for entry in locks {
            let poison = primary.as_ref().map(|err| {
                poisoned_ids.push(entry.lock_id);
                err.poison_info(entry.lock_id)
            });
            (entry.release)(poison);
        }

        if let Some(ref mut err) = primary {
            err.cleanup_ran = ran;
            err.cleanup_trap = first_cleanup_trap.map(Box::new);
            err.poisoned_locks = poisoned_ids;
        }
        primary
    }
}

/// Execution context passed into each task spawned in an [`IsolatedScope`].
pub struct IsolatedTaskCtx {
    task_id: TaskId,
    guards: TaskGuardState,
}

impl IsolatedTaskCtx {
    /// Identifier assigned to this task.
    pub const fn task_id(&self) -> TaskId {
        self.task_id
    }

    /// Push a LIFO cleanup callback for this task.
    pub fn on_cleanup(
        &mut self,
        callback: impl FnOnce() -> Result<(), Box<TaskFailureError>> + Send + 'static,
    ) {
        self.guards.push_cleanup(Box::new(callback));
    }

    /// Acquire a fair ticket [`Lock`] without poisoning and register it for
    /// automatic poisoned release if this task later traps.
    pub fn acquire_lock<T: Send + 'static>(&mut self, lock: &Arc<Lock<T>>) -> Result<(), TaskError> {
        loop {
            match lock.poll_acquire_checked(self.task_id)? {
                true => {
                    self.guards.push_lock(Arc::clone(lock), self.task_id);
                    return Ok(());
                }
                false => std::thread::yield_now(),
            }
        }
    }

    /// Release a previously acquired [`Lock`] cleanly and disarm its unwind guard.
    pub fn release_lock<T: Send + 'static>(&mut self, lock: &Arc<Lock<T>>) -> Result<(), TaskError> {
        let _ = self.guards.pop_lock(lock.id().0);
        lock.release(self.task_id)
    }

    /// Convenience helper matching `Lock.with`: runs `f` under `lock` and
    /// releases it cleanly on success or poisoned on error/panic.
    pub fn with_lock<T: Send + 'static, R>(
        &mut self,
        lock: &Arc<Lock<T>>,
        f: impl FnOnce(&mut T) -> Result<R, Box<TaskFailureError>>,
    ) -> Result<R, Box<TaskFailureError>> {
        if let Err(err) = self.acquire_lock(lock) {
            return Err(Box::new(match err {
                TaskError::LockPoisoned(info) => {
                    let msg = info.to_string();
                    TaskFailureError::new(
                        self.task_id,
                        info.trap_code,
                        TrapKind::PoisonedLock,
                        info.source_file,
                        info.source_line,
                        0,
                        "",
                        msg,
                    )
                }
                other => TaskFailureError::new(
                    self.task_id,
                    5,
                    TrapKind::Panic,
                    "",
                    0,
                    0,
                    "",
                    other.to_string(),
                ),
            }));
        }
        let res = catch_unwind(AssertUnwindSafe(|| lock.with_owner(self.task_id, f)));
        match res {
            Ok(Ok(Ok(val))) => {
                let _ = self.release_lock(lock);
                Ok(val)
            }
            Ok(Ok(Err(err))) => {
                let _ = self.guards.pop_lock(lock.id().0);
                let _ = lock.release_poisoned(self.task_id, err.poison_info(lock.id().0));
                Err(err)
            }
            Ok(Err(lock_err)) => {
                let err = TaskFailureError::new(
                    self.task_id,
                    5,
                    TrapKind::Panic,
                    "",
                    0,
                    0,
                    "",
                    lock_err.to_string(),
                );
                let _ = self.guards.pop_lock(lock.id().0);
                let _ = lock.release_poisoned(self.task_id, err.poison_info(lock.id().0));
                Err(Box::new(err))
            }
            Err(payload) => {
                let err = panic_payload_to_error(self.task_id, payload);
                let _ = self.guards.pop_lock(lock.id().0);
                let _ = lock.release_poisoned(self.task_id, err.poison_info(lock.id().0));
                Err(Box::new(err))
            }
        }
    }
}

/// Owner handle for an isolated task spawned in [`IsolatedScope`].
pub struct IsolatedHandle<T> {
    task_id: TaskId,
    slot: Arc<Mutex<Option<TaskOutcome<T>>>>,
}

impl<T> IsolatedHandle<T> {
    /// Identifier of the spawned task.
    pub const fn task_id(&self) -> TaskId {
        self.task_id
    }

    /// Take the outcome once the owning [`IsolatedScope`] has joined.
    pub fn take_outcome(&self) -> Option<TaskOutcome<T>> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Run a single task body under full fault containment (LIFO cleanup,
/// double-trap capture, poisoned lock release, zero panic propagation).
pub fn run_isolated_task<T>(
    task_id: TaskId,
    hook: Option<&EventHook>,
    f: impl FnOnce(&mut IsolatedTaskCtx) -> Result<T, Box<TaskFailureError>> + Send,
) -> TaskOutcome<T> {
    let mut ctx = IsolatedTaskCtx {
        task_id,
        guards: TaskGuardState::new(),
    };
    let body_res = catch_unwind(AssertUnwindSafe(|| f(&mut ctx)));
    let (ok_val, primary_err) = match body_res {
        Ok(Ok(val)) => (Some(val), None),
        Ok(Err(mut err)) => {
            err.task_id = task_id;
            (None, Some(*err))
        }
        Err(payload) => (None, Some(panic_payload_to_error(task_id, payload))),
    };
    let final_err = ctx.guards.unwind(task_id, primary_err);
    if let Some(err) = final_err {
        if let Some(h) = hook {
            h(RuntimeEvent::TaskTrap {
                task_id,
                message: err.to_string(),
            });
        }
        return TaskOutcome::Failed(Box::new(err));
    }
    match ok_val {
        Some(v) => TaskOutcome::Ok(v),
        None => TaskOutcome::Failed(Box::new(TaskFailureError::new(
            task_id,
            5,
            TrapKind::Panic,
            "",
            0,
            0,
            "",
            "isolated task produced no value",
        ))),
    }
}

/// Structured supervisor that isolates every child task's faults so sibling
/// tasks always finish normally while owners receive typed [`TaskFailureError`]s.
pub struct IsolatedScope {
    next_id: u64,
    hook: Option<EventHook>,
    pending: Vec<Box<dyn FnOnce() + Send>>,
}

impl IsolatedScope {
    /// Create a new isolated task scope with an optional event hook.
    pub fn new(hook: Option<EventHook>) -> Self {
        Self {
            next_id: 1,
            hook,
            pending: Vec::new(),
        }
    }

    /// Schedule one isolated task and return its owner handle.
    pub fn spawn<T, F>(&mut self, f: F) -> IsolatedHandle<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut IsolatedTaskCtx) -> Result<T, Box<TaskFailureError>> + Send + 'static,
    {
        let task_id = TaskId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let slot = Arc::new(Mutex::new(None));
        let slot_w = Arc::clone(&slot);
        let hook = self.hook.clone();
        self.pending.push(Box::new(move || {
            let outcome = run_isolated_task(task_id, hook.as_ref(), f);
            *slot_w.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        }));
        IsolatedHandle { task_id, slot }
    }

    /// Execute all spawned tasks across `workers` OS threads (or inline when
    /// `workers <= 1`), waiting until every task has unwound and published its
    /// [`TaskOutcome`] to its owner handle.
    pub fn join_all(&mut self, workers: usize) {
        let jobs = std::mem::take(&mut self.pending);
        let n = workers.max(1).min(jobs.len().max(1));
        if n <= 1 || jobs.len() <= 1 {
            for job in jobs {
                job();
            }
            return;
        }
        let queue = Mutex::new(jobs);
        std::thread::scope(|s| {
            for _ in 0..n {
                s.spawn(|| loop {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let Some(job) = next else {
                        break;
                    };
                    job();
                });
            }
        });
    }
}

fn panic_payload_to_error(
    task_id: TaskId,
    payload: Box<dyn std::any::Any + Send>,
) -> TaskFailureError {
    let msg = if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic payload".to_owned()
    };
    TaskFailureError::new(task_id, 5, TrapKind::Panic, "", 0, 0, "", msg)
}
