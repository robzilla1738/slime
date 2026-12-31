//! Cranelift JIT call-depth, stack-byte, and nested scope memory-budget helpers (`C03`).

pub use slime_mir::limits::{
    checked_alloc_bytes, AllocError, AllocErrorKind, MemoryBudget, MemoryBudgetStats,
    MemoryScopeToken, DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_STACK_BYTES,
    STACK_FRAME_TRACK_THRESHOLD_BYTES, UNLIMITED_MEMORY_BYTES,
};

use slime_mir::TrapCode;

/// Charge `bytes` against a JIT host memory budget, returning `TrapCode::OutOfMemory` on failure.
#[inline]
pub(crate) fn charge_host_memory(budget: &mut MemoryBudget, bytes: u64) -> Result<(), TrapCode> {
    budget.try_charge(bytes).map_err(|_| TrapCode::OutOfMemory)
}
