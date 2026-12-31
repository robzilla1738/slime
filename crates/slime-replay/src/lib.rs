//! Programmable history, deterministic `.tape` replay, divergence tracing,
//! and zero-heuristic schema validation for Slime.
#![forbid(unsafe_code)]
#![allow(missing_docs)]

pub mod clock;
pub mod codec;
pub mod compact_ring;
pub mod error;
pub mod identity;
pub mod lang_gen;
pub mod mini_json;
pub mod multicore;
pub mod native_lifecycle;
pub mod observability;
pub mod policy;
pub mod privacy;
pub mod profiler;
pub mod prop;
pub mod provider;
pub mod releases;
pub mod request_proof;
pub mod request_run;
pub mod run;
pub mod schema;
pub mod secret;
pub mod sim;
pub mod slimerun;
pub mod smt;
pub mod snapshot;
pub mod tape;
mod table_history;
pub mod task_orders;
pub mod vm_trace;
pub mod weakmem;

pub use codec::{decode_tape_bin, decode_tape_json, encode_tape_bin, encode_tape_json};
pub use error::ReplayError;
pub use identity::{
    decode_identity_trace_bin, decode_identity_trace_json, encode_identity_trace_bin,
    encode_identity_trace_json, link_execution_traces, resolve_blame, BlameAttribution,
    CausalEdge, CausalEdgeKind, CoverageManifest, DataClass, EventIdentity, ExecutionEngine,
    IdentityError, IdentityEvent, IdentityTrace, InconclusiveReason, LinkedEventPair,
    ObservationVerdict, OmissionReason, OperationIdentity, OperationKind, Precision, ResourceFamily,
    ResourceIdentity, SpanIdentity, TaskIdentity, EXEC_IDENTITY_MAGIC, EXEC_IDENTITY_VERSION,
    MAX_IDENTITY_BYTES, MAX_IDENTITY_EVENTS,
};
pub use prop::{
    decode_replay_token, encode_replay_token, generate_args, generate_value, mutate_value,
    render_regression_test, render_regression_test_typed, shrink_args, shrink_value, BranchEdge, CorpusEntry,
    CoverageScheduler, EdgeCoverage, PropType, PropValue, PropVariantDef, ReplayToken, SeededRng,
    ShrinkArgsResult, ShrinkConfig, ShrinkResult, MAX_PROP_DEPTH, MAX_PROP_SEQ_LEN,
    MAX_REPLAY_TOKEN_BYTES, REPLAY_TOKEN_PREFIX, REPLAY_TOKEN_VERSION,
};
pub use provider::ReplayCapabilityProvider;
pub use run::{
    Branch, CheckpointStore, DiffResult, DivergenceWitness, FailureReason, MinimizeResult, Run,
    RunConfig, TickDiff,
};
pub use secret::{redacted_bytes, scrub_secret_spans, verify_no_secret_leak, Secret};
pub use sim::{
    decode_sim_schedule_from_slimerun, generate_sim_schedule, run_sim_schedule,
    shrink_sim_to_slimerun, PlantedBug, SimEvent, SimViolation,
};
pub use compact_ring::{
    recover_ring, CompactRingWriter, RecoveredRing, RingHeader, RING_DATA_OFFSET,
    RING_FLAG_COMPLETE, RING_FLAG_CRASH_DUMP, RING_FLAG_WRAPPED, RING_HEADER_SLOT_BYTES,
    RING_RECORD_HEADER_BYTES, SLMRNG01_MAGIC, SLMRNG01_VERSION,
};
pub use observability::{
    derive_telemetry, load_recording_archive, scan_raw_telemetry_bytes, verify_telemetry_isolation,
    CrossTenantLeak, DerivedLog, DerivedMetrics, DerivedSpan, DerivedTelemetry, IsolationReport,
    ObservabilityConfig, RecordingRef, SpanStatus, DEFAULT_MAX_TENANT_CARDINALITY,
    DEFAULT_SLOW_REQUEST_MS,
};
pub use profiler::{
    profile_report, suggest_causes, verify_change, AllocEntry, CacheEntry, CauseKind,
    CauseSuggestion, ChangeVerification, GpuEntry, LockEntry, ProfileReport, ProfileTrace,
    ProfileView, TimeEntry,
};
pub use policy::{
    BackpressurePolicy, CaptureTier, RecordMode, RecordPolicy, RetentionPolicy, REDACTED_MARKER,
    TRUNCATED_SUFFIX,
};
pub use request_proof::{
    emit_offline_regression_test, judge_request_proof, minimize_request_archive,
    preserve_contract_causal_requests, rewind_archive, CandidateRun, DiagnosisReport, MemDb,
    OfflineReplayCaps, ProofContract, RecordedRead, RequestExecution, EXIT_DIFF_FOR_REVIEW,
    EXIT_FAIL, EXIT_INCONCLUSIVE, EXIT_PASS,
};
pub use request_run::{
    compress_bytes, decompress_bytes, handoff_workers_ordered, CompactIdTable, DbCell,
    PrestateRow, ReconcileReport, RecordingCounters, RequestArchive, RequestEvent, RequestHeader,
    RequestRecorder, SpanRef, StagedWrite, TablePrestate, UncoveredRange, WorkerEventBuffer,
    SLMCMP01_MAGIC, SLMRUN02_MAGIC, SLMRUN02_VERSION,
};
pub use slimerun::{
    check_gpu_math_mode_replay, decode_slimerun_bin, encode_slimerun_bin, encode_slimerun_json,
    slimerun_from_tape, tape_from_slimerun, FsReadRef, GpuMathModeRecord, LogicalHandle,
    ReplayFidelity, RunEvent, RunEventKind, SlimerunArchive, SlimerunHeader, SnapshotChunk,
    TaskRing, SLMRUN_GPU_MODE_TAG, SLMRUN_MAGIC, SLMRUN_VERSION, SYNC_BATCH_EVENTS, SYNC_WORD_TAG,
};
pub use smt::{export_quorum_intersection_bmc, SmtExpr, SmtProblem, SmtSort};
pub use schema::{
    apply_schema_plan, struct_schema_hash, struct_schema_hash_in_module,
    validate_schema_transition, FieldAction, SchemaPlan,
};
pub use tape::{
    AssertOp, DeterminismProfile, Tape, TapeAssertion, TapeHeader, MAX_STRING_LEN, MAX_TAPE_BYTES,
    MAX_TAPE_EVENTS, TAPE_FORMAT_VERSION,
};
