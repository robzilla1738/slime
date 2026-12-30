//! VM call-depth and nested scope memory-budget controls (`C03`).

pub use slime_mir::limits::{
    checked_alloc_bytes, AllocError, AllocErrorKind, MemoryBudget, MemoryBudgetStats,
    MemoryScopeToken, DEFAULT_MAX_CALL_DEPTH, UNLIMITED_MEMORY_BYTES,
};

use slime_mir::{Span, TrapCode, TrapOperandKind};

use crate::vm::{Vm, VmError};

impl<'m> Vm<'m> {
    /// Enter a scoped memory budget relative to currently reserved bytes.
    /// Nested scopes may tighten but never loosen an enclosing limit.
    pub fn enter_memory_scope(&mut self, budget_bytes: u64) -> MemoryScopeToken {
        let token = self.memory_budget.enter_scope(budget_bytes);
        self.max_memory_bytes = self.memory_budget.limit_bytes();
        token
    }

    /// Leave a memory scope, restoring the enclosing limit while preserving live bytes.
    pub fn leave_memory_scope(&mut self, token: MemoryScopeToken) {
        self.memory_budget.leave_scope(token);
        self.max_memory_bytes = self.memory_budget.limit_bytes();
    }

    /// Fail the `nth` (`>= 1`) allocation charge deterministically (`0` disables).
    pub fn set_alloc_fail_on(&mut self, nth: u64) {
        self.memory_budget.set_fail_on_alloc(nth);
    }

    /// Inspect current memory budget usage, peak, failure count, and scope depth.
    pub fn memory_budget_stats(&self) -> MemoryBudgetStats {
        self.memory_budget.stats()
    }

    /// Fallible non-trapping allocation reservation check against the active scope budget.
    pub fn try_alloc_bytes(&mut self, bytes: u64, _span: Span) -> Result<(), AllocError> {
        let res = self.memory_budget.try_charge(bytes);
        self.reserved_bytes = self.memory_budget.used_bytes();
        res
    }

    /// Map an [`AllocError`] to the canonical VM `OutOfMemory` trap.
    pub(crate) fn alloc_error_to_trap(&mut self, err: AllocError, span: Span) -> VmError {
        let detail = match err.kind {
            AllocErrorKind::BudgetExceeded => "VM memory budget exceeded",
            AllocErrorKind::FaultInjected => "injected allocation failure",
            AllocErrorKind::Overflow => "allocation size overflow",
            AllocErrorKind::InvalidAlignment => "invalid allocation alignment",
            AllocErrorKind::OutOfMemory => "out of memory",
        };
        self.record_trap(
            TrapCode::OutOfMemory,
            TrapOperandKind::Oom,
            err.requested,
            err.limit,
            detail,
            span,
        )
    }
}
