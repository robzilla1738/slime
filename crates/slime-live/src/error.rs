//! Error types for verified live program updates.

use std::fmt;

/// Typed failure returned by [`crate::LiveUpdater`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveError {
    /// Target schema differs structurally from the active schema and no explicit migration was provided.
    MigrationRequired {
        /// Structural FNV-1a hash of the active schema.
        old_schema_hash: u64,
        /// Structural FNV-1a hash of the candidate schema.
        new_schema_hash: u64,
    },
    /// Schema definition failed validation (duplicate field or mismatched default type).
    SchemaInvalid(String),
    /// Candidate failed offline replay proof against a recorded `SLMRUN02` archive.
    ReplayProofFailed {
        /// Name of the recording archive that failed verification.
        archive: String,
        /// Verdict string reported by `slime_replay::judge_request_proof`.
        verdict: String,
        /// Machine-readable error code reported by `slime_replay::judge_request_proof`.
        error_code: String,
        /// Exit code returned by `slime_replay::judge_request_proof` (only `0` passes).
        exit_code: i32,
        /// Human-readable explanation of the failure.
        detail: String,
    },
    /// Fewer recordings were available than required by [`crate::LiveConfig::min_recordings_for_update`].
    MissingRecordings {
        /// Minimum required number of recordings.
        required_min: usize,
        /// Number of recordings actually available.
        found: usize,
    },
    /// Explicit user migration function returned an error.
    MigrationFailed {
        /// Active generation before the attempted migration.
        from_gen: u64,
        /// Candidate generation being migrated to.
        to_gen: u64,
        /// Error message returned by the migration function.
        reason: String,
    },
    /// Explicit user migration function panicked (contained cleanly).
    MigrationPanicked {
        /// Active generation before the attempted migration.
        from_gen: u64,
        /// Candidate generation being migrated to.
        to_gen: u64,
        /// Stringified panic payload.
        payload: String,
    },
    /// Migrated state did not conform to the candidate schema.
    MigrationInvalidState(String),
    /// Candidate initialization check failed or panicked prior to swap.
    InitFailed {
        /// Candidate generation that failed initialization.
        to_gen: u64,
        /// Failure detail.
        reason: String,
    },
    /// State invariant check failed or panicked.
    InvariantFailed {
        /// Generation where the invariant failed.
        generation: u64,
        /// Failure detail.
        reason: String,
    },
    /// Snapshot capture, encoding, or restore failed.
    SnapshotFailed(String),
    /// Update was built against a stale base generation.
    StaleBaseGeneration {
        /// Base generation specified by the caller.
        expected: u64,
        /// Current active generation.
        actual: u64,
    },
    /// Candidate generation is not strictly greater than the active generation.
    NonMonotonicGeneration {
        /// Current active generation.
        active: u64,
        /// Candidate generation supplied in the update plan.
        attempted: u64,
    },
    /// Candidate capability epoch does not match the active epoch.
    EpochMismatch {
        /// Active capability epoch.
        expected: u64,
        /// Candidate capability epoch.
        actual: u64,
    },
    /// Candidate content digest matches a previously faulted version and cannot be reused blindly.
    FaultedVersionRejected {
        /// Hex-encoded SHA-256 digest of the faulted candidate.
        digest: String,
    },
    /// No warm previous version is available to roll back to.
    NoRollbackTarget,
    /// Rollback refused to avoid silently discarding unrecoverable writes or invalid state.
    RollbackDenied {
        /// Why rollback was denied.
        reason: String,
    },
    /// Replaying committed requests onto the warm previous version during rollback failed.
    RollbackReplayFailed {
        /// Generation of the warm previous version.
        target_gen: u64,
        /// Identifier of the request that failed to replay.
        request_id: String,
        /// Failure detail.
        reason: String,
    },
    /// Delta catch-up exhausted its bounded retry budget under extreme load.
    CatchupFailed {
        /// Number of catch-up rounds attempted.
        attempts: usize,
        /// Failure detail.
        reason: String,
    },
    /// Replaying an in-flight delta request onto the candidate prior to swap failed or panicked.
    DeltaTrap {
        /// Active generation serving traffic.
        from_gen: u64,
        /// Candidate generation that failed delta replay.
        to_gen: u64,
        /// Identifier of the delta request that failed.
        request_id: String,
        /// Failure detail.
        reason: String,
    },
    /// Live request failed after exhausting recovery retries.
    RequestFailed {
        /// Identifier of the failed request.
        request_id: String,
        /// Failure detail.
        reason: String,
    },
    /// Configuration parameter failed validation.
    InvalidConfig(String),
    /// Internal mutex or RwLock was poisoned.
    InternalPoisoned(&'static str),
}

impl fmt::Display for LiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MigrationRequired {
                old_schema_hash,
                new_schema_hash,
            } => write!(
                f,
                "explicit migration function required for schema change (0x{old_schema_hash:016x} -> 0x{new_schema_hash:016x})"
            ),
            Self::SchemaInvalid(msg) => write!(f, "invalid schema: {msg}"),
            Self::ReplayProofFailed {
                archive,
                verdict,
                error_code,
                exit_code,
                detail,
            } => write!(
                f,
                "replay proof failed for `{archive}`: {verdict} [{error_code}] (exit {exit_code}): {detail}"
            ),
            Self::MissingRecordings {
                required_min,
                found,
            } => write!(
                f,
                "insufficient recordings for update proof: need >= {required_min}, found {found}"
            ),
            Self::MigrationFailed {
                from_gen,
                to_gen,
                reason,
            } => write!(f, "migration failed ({from_gen} -> {to_gen}): {reason}"),
            Self::MigrationPanicked {
                from_gen,
                to_gen,
                payload,
            } => write!(f, "migration panicked ({from_gen} -> {to_gen}): {payload}"),
            Self::MigrationInvalidState(msg) => write!(f, "migrated state invalid: {msg}"),
            Self::InitFailed { to_gen, reason } => {
                write!(f, "candidate gen {to_gen} init failed: {reason}")
            }
            Self::InvariantFailed { generation, reason } => {
                write!(f, "invariant failed on gen {generation}: {reason}")
            }
            Self::SnapshotFailed(msg) => write!(f, "snapshot failed: {msg}"),
            Self::StaleBaseGeneration { expected, actual } => {
                write!(f, "stale base generation: expected {expected}, active is {actual}")
            }
            Self::NonMonotonicGeneration { active, attempted } => {
                write!(
                    f,
                    "candidate generation {attempted} must exceed active generation {active}"
                )
            }
            Self::EpochMismatch { expected, actual } => {
                write!(f, "capability epoch mismatch: expected {expected}, got {actual}")
            }
            Self::FaultedVersionRejected { digest } => {
                write!(f, "candidate digest {digest} was previously faulted and rolled back")
            }
            Self::NoRollbackTarget => write!(f, "no warm previous version available for rollback"),
            Self::RollbackDenied { reason } => write!(f, "rollback denied: {reason}"),
            Self::RollbackReplayFailed {
                target_gen,
                request_id,
                reason,
            } => write!(
                f,
                "rollback replay failed on gen {target_gen} for request `{request_id}`: {reason}"
            ),
            Self::CatchupFailed { attempts, reason } => {
                write!(f, "delta catch-up failed after {attempts} attempts: {reason}")
            }
            Self::DeltaTrap {
                from_gen,
                to_gen,
                request_id,
                reason,
            } => write!(
                f,
                "delta replay trapped ({from_gen} -> {to_gen}) on request `{request_id}`: {reason}"
            ),
            Self::RequestFailed { request_id, reason } => {
                write!(f, "request `{request_id}` failed: {reason}")
            }
            Self::InvalidConfig(msg) => write!(f, "invalid live-update config: {msg}"),
            Self::InternalPoisoned(name) => write!(f, "internal lock `{name}` poisoned"),
        }
    }
}

impl std::error::Error for LiveError {}
