//! Axiomatic weak-memory model checker and replayable counterexample traces.
//!
//! Models five memory consistency semantics over bounded concurrent programs:
//! - [`MemoryModel::Sc`] — sequential consistency (`po ∪ rf ∪ co ∪ fr` acyclic)
//! - [`MemoryModel::Tso`] — x86-64 total store order (relaxes `W -> R` across distinct locations)
//! - [`MemoryModel::Pso`] — partial store order (also relaxes `W -> W` across distinct locations)
//! - [`MemoryModel::Rc11`] — repaired C11 (`no-OOTA` via `po ∪ rf` acyclicity, release sequences,
//!   fences, `hb; eco` coherence, Lahav et al. PLDI 2017 `psc` acyclicity, and C11 DRF)
//! - [`MemoryModel::ArmV8`] — ARMv8-like weak model permitting independent load buffering
//!   (`ppo ∪ rf` acyclic instead of `po ∪ rf`, while forbidding data/ctrl-dependent thin-air)

mod axioms;
mod checker;
mod model;

pub use checker::{
    check_program, replay_trace, CheckLimits, CheckReport, SearchOutcome,
};
pub use model::{
    Binding, Event, EventKind, Expr, Invariant, LocId, MemoryModel, MemoryOrder, Op,
    OrderingError, Program, RegId, ReplayTrace, RmwKind, ThreadId, ThreadProgram, TraceEvent,
    ViolationKind, WeakMemError, INIT_TID, MAX_REGS,
};
