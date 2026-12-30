//! Time-travel CoW checkpointing, backward write-barrier provenance, structured timeline
//! queries, Content-Length DAP adapter, differential edit-replay prover (`slime prove`),
//! and `ddmin` trace minimization with secret scrubbing.

#![forbid(unsafe_code)]

pub mod checkpoint;
pub mod dap;
pub mod hot_swap;
pub mod json;
pub mod keep;
pub mod live_dap;
pub mod opt_visibility;
pub mod prove;
pub mod provenance;
pub mod query;
pub mod timeline;
pub mod values;

pub use checkpoint::{
    CapEvent, Checkpoint, PagedMemory, ReplayCursor, SessionMeta, SessionTrace, SourceLoc,
    TaskFrameSnap, TraceOp, TrapInfo, TrapKind, WriteOp, PAGE_SIZE,
};
pub use dap::{serve_stdio as serve_dap_stdio, DapSession};
pub use hot_swap::{
    compare_migration_with_restart_replay, diff_changed_functions, prepare_hot_swap,
    HotSwapOutcome, ReplayParityReport, StateMigrator,
};
#[allow(deprecated)]
pub use keep::{
    emit_scalar_test, emit_slime_test, minimize_trace, render_trace_notes, scrub_secrets,
    verify_no_secret_leaks,
};
pub use live_dap::{
    serve_live_stdio, LiveDapConfig, LiveDapSession, PendingHotSwapFn,
};
pub use opt_visibility::{
    analyze_mir_frame_visibility, audit_module_visibility, report_from_dwarf,
    report_from_llvm_ir, DwarfLocationKind, DwarfVarRecord, VarVisibility, VarVisibilityEntry,
    VisibilityReport,
};
pub use prove::{
    migrate_state, prove_edit, CandidateOutcome, CapCallKey, FieldSpec, ProveDivergence,
    ProveEnv, ProveReport, ProveVerdict, SimContinuationSummary, StructSchema,
};
pub use slime_replay::PropValue;
pub use provenance::{find_last_write, WatchRange, WriteProvenance};
pub use query::{execute_query, QueryKind, QueryOutput};
pub use values::{format_oracle_value, format_value, DapVar, VarArena};
