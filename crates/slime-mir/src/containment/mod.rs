//! Task-level trap containment model, policies, typed error payloads, and
//! source-location resolution shared across `slime-vm`, `slime-cranelift`,
//! and `slime-llvm` (native and WebAssembly).

use std::fmt;

use crate::trap::{TrapFrame, TrapTable, TRAP_SITE_NONE};
use crate::types::TrapCode;

/// Policy governing how a runtime trap is contained at an execution boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainmentPolicy {
    /// End only the faulting task: run its LIFO cleanup, release held locks
    /// in a poisoned state, and deliver a typed error to its owner.
    IsolateTask,
    /// Structured `tasks { ... }` scope behavior: cancel sibling tasks in the
    /// same scope, run LIFO `@on_cancel` handlers, and report the trap on join.
    CancelSiblings,
    /// Entry-point `main` behavior: emit the trap diagnostic and exit the
    /// process (`100 + trap_code` in `TrapCode` mode, `trap_code` in `TrapSite`).
    ProcessExit,
    /// Freestanding / bare-metal target behavior: preserve the target's chosen
    /// abort, trap instruction, or registered handler without hosted unwinding.
    BareMetalAbort(BareMetalTrapPolicy),
}

/// Configured trap response for freestanding / bare-metal targets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BareMetalTrapPolicy {
    /// Execute target hardware trap (`__builtin_trap` / `unreachable`).
    #[default]
    HardwareTrap,
    /// Enter a non-returning halt loop (`for (;;) {}`).
    HaltLoop,
    /// Invoke the registered freestanding `SlimeTrapFn` before halting.
    CustomHandler,
}

/// Semantic trap operation category for containment reporting and proofs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrapKind {
    IntegerOverflow,
    DivideByZero,
    OutOfBounds,
    StaleHandle,
    Panic,
    AssertFailed,
    OutOfMemory,
    Unreachable,
    AliasedPairMut,
    Alignment,
    WrongTable,
    GenerationExhausted,
    InvalidEnumTag,
    MissingCapability,
    InvalidRefinement,
    AllocationInNoAlloc,
    WorldConstraint,
    StackLimit,
    MemoryLimit,
    NullOrBadDeref,
    CleanupTrap,
    PoisonedLock,
    Cancelled,
}

impl TrapKind {
    /// Map a wire [`TrapCode`] to its default [`TrapKind`].
    pub const fn from_trap_code(code: TrapCode) -> Self {
        match code {
            TrapCode::IntegerOverflow => Self::IntegerOverflow,
            TrapCode::DivideByZero => Self::DivideByZero,
            TrapCode::OutOfBounds => Self::OutOfBounds,
            TrapCode::StaleHandle => Self::StaleHandle,
            TrapCode::Panic => Self::Panic,
            TrapCode::AssertFailed => Self::AssertFailed,
            TrapCode::OutOfMemory => Self::OutOfMemory,
            TrapCode::Unreachable => Self::Unreachable,
            TrapCode::AliasedPairMut => Self::AliasedPairMut,
            TrapCode::Alignment => Self::Alignment,
            TrapCode::WrongTable => Self::WrongTable,
            TrapCode::GenerationExhausted => Self::GenerationExhausted,
            TrapCode::InvalidEnumTag => Self::InvalidEnumTag,
            TrapCode::MissingCapability => Self::MissingCapability,
            TrapCode::InvalidRefinement => Self::InvalidRefinement,
            TrapCode::AllocationInNoAlloc => Self::AllocationInNoAlloc,
            TrapCode::WorldConstraint => Self::WorldConstraint,
        }
    }

    /// Canonical short name used in structured reports and logs.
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
            Self::AliasedPairMut => "aliased_pair_mut",
            Self::Alignment => "alignment",
            Self::WrongTable => "wrong_table",
            Self::GenerationExhausted => "generation_exhausted",
            Self::InvalidEnumTag => "invalid_enum_tag",
            Self::MissingCapability => "missing_capability",
            Self::InvalidRefinement => "invalid_refinement",
            Self::AllocationInNoAlloc => "allocation_in_no_alloc",
            Self::WorldConstraint => "world_constraint",
            Self::StackLimit => "stack_limit",
            Self::MemoryLimit => "memory_limit",
            Self::NullOrBadDeref => "null_or_bad_deref",
            Self::CleanupTrap => "cleanup_trap",
            Self::PoisonedLock => "poisoned_lock",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Secondary trap raised while executing a faulting task's LIFO cleanup.
/// Recorded without discarding the primary fault or skipping remaining drops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupTrapInfo {
    pub code: TrapCode,
    pub kind: TrapKind,
    pub source_file: String,
    pub source_line: u32,
    pub source_col: u32,
    pub message: String,
    /// Number of cleanup entries still executed after this secondary trap.
    pub remaining_cleanups_ran: usize,
}

/// Typed error observed when acquiring a lock released by a faulting task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockPoisonError {
    pub lock_id: u64,
    pub poisoned_by_task: u64,
    pub trap_code: TrapCode,
    pub source_file: String,
    pub source_line: u32,
    pub source_span: Option<crate::span::Span>,
    pub message: String,
}

impl fmt::Display for LockPoisonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lock {} poisoned by task {} ({:?}",
            self.lock_id, self.poisoned_by_task, self.trap_code
        )?;
        if !self.source_file.is_empty() && self.source_line > 0 {
            write!(f, " at {}:{}", self.source_file, self.source_line)?;
        } else if let Some(sp) = self.source_span {
            write!(f, " at file#{}@{}", sp.file, sp.start)?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for LockPoisonError {}

/// Typed failure payload delivered to the owner of a contained faulting task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskFailureError {
    pub task_id: u64,
    pub trap_code: TrapCode,
    pub kind: TrapKind,
    pub source_file: String,
    pub source_line: u32,
    pub source_col: u32,
    pub function: String,
    pub message: String,
    pub cleanup_ran: usize,
    pub cleanup_trap: Option<CleanupTrapInfo>,
    pub poisoned_locks: Vec<u64>,
    pub stack: Vec<TrapFrame>,
}

impl TaskFailureError {
    /// Build a [`TaskFailureError`] from a trap-table entry when available.
    pub fn from_trap_table(
        task_id: u64,
        code: TrapCode,
        kind: TrapKind,
        table: &TrapTable,
        site_id: u32,
        message: impl Into<String>,
    ) -> Self {
        let (source_file, source_line, source_col, function) =
            resolve_trap_location(table, site_id);
        Self {
            task_id,
            trap_code: code,
            kind,
            source_file,
            source_line,
            source_col,
            function,
            message: message.into(),
            cleanup_ran: 0,
            cleanup_trap: None,
            poisoned_locks: Vec::new(),
            stack: Vec::new(),
        }
    }

    /// Construct a [`LockPoisonError`] attributed to this task failure.
    pub fn poison_error(&self, lock_id: u64) -> LockPoisonError {
        LockPoisonError {
            lock_id,
            poisoned_by_task: self.task_id,
            trap_code: self.trap_code,
            source_file: self.source_file.clone(),
            source_line: self.source_line,
            source_span: None,
            message: self.message.clone(),
        }
    }
}

impl fmt::Display for TaskFailureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "task {} trapped [{}] {}: {}",
            self.task_id, self.trap_code as u32, self.kind.as_str(), self.message
        )?;
        if !self.source_file.is_empty() {
            if self.source_line > 0 {
                write!(f, " at {}:{}:{}", self.source_file, self.source_line, self.source_col)?;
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
                ct.code as u32, ct.kind.as_str(), ct.source_file, ct.source_line
            )?;
        }
        if !self.poisoned_locks.is_empty() {
            write!(f, " (poisoned locks: {:?})", self.poisoned_locks)?;
        }
        Ok(())
    }
}

impl std::error::Error for TaskFailureError {}

/// Summary of a batch of tasks executed under [`ContainmentPolicy::IsolateTask`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainmentReport {
    pub total_tasks: usize,
    pub completed_tasks: usize,
    pub faulted_tasks: usize,
    pub cleanups_ran: usize,
    pub cleanup_traps: usize,
    pub poisoned_locks: usize,
}

/// Resolve `(file, line, col, function)` from a [`TrapTable`] site ID.
pub fn resolve_trap_location(table: &TrapTable, site_id: u32) -> (String, u32, u32, String) {
    if site_id == TRAP_SITE_NONE {
        return (String::new(), 0, 0, String::new());
    }
    match table.sites.get(site_id as usize) {
        Some(site) => (
            site.file.clone(),
            site.line,
            site.col,
            site.function.clone(),
        ),
        None => (String::new(), 0, 0, String::new()),
    }
}

/// Expected process exit code when `main` traps directly.
/// Preserves `100 + code` in `TrapCode` mode and raw `code` in `TrapSite` mode.
pub const fn main_exit_code(code: TrapCode, trap_site_mode: bool) -> i32 {
    if trap_site_mode {
        code as i32
    } else {
        100 + code as i32
    }
}

/// Canonical diagnostic message emitted when `main` traps.
pub fn format_main_trap_message(
    code: TrapCode,
    file: &str,
    line: u32,
    col: u32,
    detail: &str,
) -> String {
    let mut out = if line > 0 {
        format!("trap {code:?} ({}): {file}:{line}:{col}", code as u32)
    } else if !file.is_empty() {
        format!("trap {code:?} ({}): {file}", code as u32)
    } else {
        format!("trap {code:?} ({})", code as u32)
    };
    if !detail.is_empty() {
        out.push_str(": ");
        out.push_str(detail);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_site_and_formats_failure_and_main_exit() {
        let mut table = TrapTable::new();
        let site = table.add_site(
            "app/worker.slime",
            1,
            42,
            7,
            "handle_req",
            TrapCode::OutOfBounds,
            "xs[i]",
            crate::trap::TrapOperandKind::Bounds,
            "index 9 >= len 3",
        );
        let err = TaskFailureError::from_trap_table(
            17,
            TrapCode::OutOfBounds,
            TrapKind::from_trap_code(TrapCode::OutOfBounds),
            &table,
            site.0,
            "index 9 >= len 3",
        );
        assert_eq!(err.source_file, "app/worker.slime");
        assert_eq!(err.source_line, 42);
        assert_eq!(err.source_col, 7);
        assert_eq!(err.function, "handle_req");
        assert!(err.to_string().contains("app/worker.slime:42:7"));
        let poison = err.poison_error(5);
        assert_eq!(poison.lock_id, 5);
        assert_eq!(poison.poisoned_by_task, 17);
        assert!(poison.to_string().contains("lock 5 poisoned by task 17"));
        assert_eq!(main_exit_code(TrapCode::OutOfBounds, false), 103);
        assert_eq!(main_exit_code(TrapCode::OutOfBounds, true), 3);
        assert_eq!(
            format_main_trap_message(TrapCode::DivideByZero, "main.slime", 12, 4, "1 / 0"),
            "trap DivideByZero (2): main.slime:12:4: 1 / 0"
        );
    }

    #[test]
    fn bare_metal_policy_defaults_to_hardware_trap() {
        assert_eq!(
            ContainmentPolicy::BareMetalAbort(BareMetalTrapPolicy::default()),
            ContainmentPolicy::BareMetalAbort(BareMetalTrapPolicy::HardwareTrap)
        );
    }
}
