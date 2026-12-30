//! Cranelift JIT call-depth, stack-byte, and nested scope memory-budget helpers (`C03`).

pub use slime_mir::limits::{
    checked_alloc_bytes, AllocError, AllocErrorKind, MemoryBudget, MemoryBudgetStats,
    MemoryScopeToken, DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_STACK_BYTES,
    STACK_FRAME_TRACK_THRESHOLD_BYTES, UNLIMITED_MEMORY_BYTES,
};

use slime_mir::TrapCode;

/// Compute the conservative stack-frame byte footprint of a compiled function's local slots.
pub(crate) fn frame_stack_bytes(slot_sizes: &[u32]) -> u64 {
    slot_sizes
        .iter()
        .fold(0u64, |acc, &sz| acc.saturating_add(u64::from(sz).next_multiple_of(8)))
}

/// Charge `bytes` against a JIT host memory budget, returning `TrapCode::OutOfMemory` on failure.
#[inline]
pub(crate) fn charge_host_memory(budget: &mut MemoryBudget, bytes: u64) -> Result<(), TrapCode> {
    budget.try_charge(bytes).map_err(|_| TrapCode::OutOfMemory)
}
