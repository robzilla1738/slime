//! Pin-free resumable task scheduler, structured concurrency scopes, bounded MPMC
//! channels, fair ticket locks, wait-for-graph deadlock detection, and deterministic
//! binary-tree `par_for` / `par_for_reduce`.
//!
//! All task frames are plain movable byte buffers addressed via explicit `(slot, offset)`
//! [`FrameRef`] projections — zero interior pointers, zero `Pin`, zero `unsafe`.

#![forbid(unsafe_code)]

pub mod compose;
pub mod containment;
pub mod foreign_wake;
pub mod frame;
pub mod par_for;
pub mod reference;
pub mod scheduler;
pub mod sync;
pub mod transfer;

pub use compose::{
    join_results, par_map_scoped, pipe_stage, race_in_scope, race_tasks, run_with_deadline,
    select_recv, select_recv_cancellable, spawn_actor, spawn_producer, spawn_result,
    spawn_result_with_priority, ActorHandle, RaceBranch, RacePoll, RaceStep, ScopedHandle,
    SelectCancelToken, SelectOutcome, SelectResult, SelectSet,
};
pub use containment::{
    run_isolated_task, CleanupCallback, CleanupTrapInfo, IsolatedHandle, IsolatedScope,
    IsolatedTaskCtx, LockPoisonInfo, TaskFailureError, TaskGuardState, TaskOutcome, TrapKind,
};
pub use foreign_wake::{foreign_wake_trampoline, ForeignWakeFn, ForeignWakeHook};
pub use frame::{
    CancelEntry, CancelEvent, CancelFn, EventHook, FrameRef, ParkedWaitKind, RuntimeEvent,
    TaskError, TaskFrame, TaskId, TaskPoll, TaskPriority, TaskTrap, PARKED_FRAME_BUDGET_BYTES,
    PARKED_FRAME_HEADER_BYTES,
};
pub use par_for::{par_for, par_for_disjoint, par_for_reduce, par_map};
pub use scheduler::{
    PoolStats, ScheduleMode, ScopeSnapshot, TaskCtx, TaskPool, TaskScope, TaskSnapshot,
    TaskStatusSnapshot,
};
pub use transfer::{ClosureKind, ForeignHandle, RefTy, Refusal, Requirement};
pub use sync::{
    monotonic_now_ns, Chan, ChanStats, DeadlockEdge, DeadlockReport, Lock, RecvState,
    RecvWaitState, SelectNotify, SendOwnedResult, SendWaitOutcome, SendWaitState, SyncId,
    TimerHooks, WaitGraph,
};
