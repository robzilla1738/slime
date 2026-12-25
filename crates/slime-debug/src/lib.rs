//! Time-travel CoW checkpointing, backward write-barrier provenance, structured timeline
//! queries, Content-Length DAP adapter, differential edit-replay prover (`slime prove`),
//! and `ddmin` delta-minimizing test exporter (`slime keep`).

#![forbid(unsafe_code)]

pub mod checkpoint;
pub mod dap;
pub mod json;
pub mod keep;
pub mod prove;
pub mod provenance;
pub mod query;

pub use checkpoint::{
    CapEvent, Checkpoint, PagedMemory, ReplayCursor, SessionMeta, SessionTrace, SourceLoc,
    TaskFrameSnap, TraceOp, TrapInfo, TrapKind, WriteOp, PAGE_SIZE,
};
pub use dap::{serve_stdio as serve_dap_stdio, DapSession};
pub use keep::{emit_slime_test, minimize_trace, scrub_secrets, verify_no_secret_leaks};
pub use prove::{
    migrate_state, prove_edit, CandidateOutcome, CapCallKey, FieldSpec, ProveDivergence,
    ProveEnv, ProveReport, ProveVerdict, SimContinuationSummary, StructSchema,
};
pub use provenance::{find_last_write, WatchRange, WriteProvenance};
pub use query::{execute_query, QueryKind, QueryOutput};
