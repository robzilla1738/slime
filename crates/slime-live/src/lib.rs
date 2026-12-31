//! Verified live program updates for Slime (`W07`).
//!
//! Combines:
//! - Offline recording proof via `slime-replay` (`SLMRUN02`, `judge_request_proof`)
//! - O(dirty pages + chunks) CoW snapshots via W04 (`CowPageHeap`, `SLMSNP01`)
//! - Explicit user-written migration functions for any structural/type change
//! - Atomic generation cutover with bounded delta catch-up (`< 5 ms` pause target)
//! - Warm previous-version retention with instant, lossless automatic & explicit rollback
//! - Faulted-digest quarantine and monotonic generation/epoch enforcement.

#![forbid(unsafe_code)]

pub mod coordinator;
pub mod error;
pub mod hash;
pub mod proof;
pub mod version;
pub mod vm_adapter;

pub use coordinator::{
    LatencySummary, LiveConfig, LiveMetrics, LiveUpdater, RollbackOutcome, SlotStatus,
    UpdateAuditEntry, UpdateOutcome,
};
pub use error::LiveError;
pub use hash::{fnv1a64, hex_encode, sha256};
pub use proof::{
    prove_candidate_against_recordings, record_live_exchange, ProofSummary, RecordingBuffer,
};
pub use version::{
    schema_structural_hash, schema_structural_sha256, schema_structurally_equal,
    validate_state_against_schema, AppSnapshot, FieldSpec, FieldType, LiveProgram, LiveRequest,
    LiveResponse, LiveState, MigrationFn, RecordedCase, RequestOutcome, StateSchema, StateValue,
    UpdatePlan, VersionMeta,
};
pub use vm_adapter::{
    find_mir_struct, migrate_mir_world, restore_vm_for_update, roundtrip_slmsnp01,
    snapshot_vm_for_update, MirWorldConverter, VmHandleFn, VmLiveProgram, VmProveFn,
};
