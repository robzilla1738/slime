//! `slime-verify`: Proof-ladder verification engine for Slime contracts (C05).
//!
//! Runs one ladder across the exact same `requires` / `ensures` / `invariant` / `decreases`
//! specification:
//! 1. `Example` — explicit and canonical boundary inputs
//! 2. `Random` — deterministic seeded property testing
//! 3. `BoundedExhaustive` — all small cases up to a finite bound
//! 4. `Solver` — unbounded SMT proof via Z3 over exact bit-vectors and arrays

pub mod eval;
pub mod ir;
pub mod ladder;
pub mod smt;
mod smt_int;
pub mod targets;
pub mod types;

pub use ir::{
    list_functions, lower_source, ContractOverride, LoopSpec, VFunction, VProgram,
};
pub use ladder::{run_ladder, verify_function_source, LadderConfig};
pub use smt::{verify_with_smt, SmtConfig, SmtOutcome};
pub use targets::{run_all_targets, TargetSpec};
pub use types::{
    FailureKind, LadderStep, PointerBits, StepRecord, StepStatus, Ty, Value, Verdict,
    VerificationReport,
};
