//! Per-core multicore synchronization recording and any-core deterministic replay (`SLMMCR01`).
//!
//! Incorporates the E02 finding (`docs/v0.1.0/evidence/orders/E02/README.md`): logging
//! channel/lock/wake call order alone cannot reproduce concurrent runs. Every [`SyncEvent`]
//! therefore carries:
//! - strictly monotonic per-core sequence numbers (`core_seq`) and per-resource linearization
//!   tickets (`resource_seq`);
//! - explicit message identity (`msg_id`) for channel transfers;
//! - explicit nonblocking/poll/deadline outcomes (`outcome: SyncOutcome`);
//! - observed values (`value`: atomic values, monotonic clock nanoseconds, barrier epochs);
//! - explicit happens-before producer coordinates (`dep_core`, `dep_seq`);
//! - explicit `trusted` synchronization contracts ([`TrustedSyncManifest`]).
//!
//! Non-complete recordings (`Dropped`/`Partial`) and runs invoking `OpaqueExternal` trusted
//! code never report [`ReplayVerdict::ExactMatch`]; they return [`ReplayVerdict::Inconclusive`].

pub mod codec;
pub mod native;
pub mod primitives;
pub mod recorder;
pub mod replay;
pub mod trusted;

use std::collections::BTreeMap;

use slime_mir::TrapCode;

use crate::error::ReplayError;
use crate::slimerun::{ReplayFidelity, RunEvent, RunEventKind};

pub use codec::{
    decode_multicore_bin, encode_multicore_bin, encode_multicore_json, validate_archive,
};
pub use native::{
    decode_native_mcr_from_paths, decode_native_mcr_raw, decode_native_mcr_raw_with_metadata,
    parse_trusted_symbols_sidecar, verify_native_mcr_replay, NativeMcrMetadata,
    SLMMCRR1_MAGIC, SLMMCRR1_VERSION,
};
pub use primitives::{
    ChanRecvStatus, ChanSendStatus, RecordedAtomicU64, RecordedBarrier, RecordedChannel,
    RecordedClock, RecordedMutex, ReplayBarrierState, ReplayChannelState, ReplayClockState,
    ReplayContext, ReplayMutexState, SyncRuntime, TaskYield,
};
pub use recorder::{
    from_slimerun_events, to_slimerun_archive, CompactSyncRecord, CoreRecorder, LinearizedPoint,
    MulticoreRecorder,
};
pub use replay::{compare_outcomes, ReplayCursor, ReplayScheduler, StepPoll};
pub use trusted::{
    verify_inventory_sync_declarations, verify_trusted_contracts, TrustedCheckResult,
    TrustedOrderMode, TrustedOrderStrength, TrustedSyncContract, TrustedSyncManifest,
    TrustedSyncPointDecl,
};

/// Binary magic header for `SLMMCR01` multicore replay archives.
pub const SLMMCR01_MAGIC: &[u8; 8] = b"SLMMCR01";
/// Current `SLMMCR01` format version.
pub const SLMMCR01_VERSION: u16 = 1;

pub const MAX_MULTICORE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_CORES: usize = 1024;
pub const MAX_EVENTS_PER_CORE: usize = 1_000_000;
pub const MAX_TOTAL_EVENTS: usize = 4_000_000;
pub const MAX_TRUSTED_DECLS: usize = 4_096;
pub const MAX_EXTERNAL_INPUTS: usize = 262_144;
pub const MAX_OUTPUTS: usize = 262_144;
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Synchronization or nondeterministic boundary event kind recorded per core.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncKind {
    ChanSend = 1,
    ChanRecv = 2,
    ChanTrySend = 3,
    ChanTryRecv = 4,
    ChanClose = 5,
    ChanWait = 6,
    ChanWake = 7,
    ChanTimeout = 8,
    ChanCancel = 9,
    LockAcquire = 10,
    LockRelease = 11,
    LockTryAcquire = 12,
    AtomicLoad = 13,
    AtomicStore = 14,
    AtomicRmw = 15,
    Fence = 16,
    Barrier = 17,
    TaskSpawn = 18,
    TaskJoin = 19,
    TaskPark = 20,
    TaskResume = 21,
    TaskTrap = 22,
    ClockRead = 23,
    DeadlineCheck = 24,
    ExternalEvent = 25,
    TrustedSyncPoint = 26,
}

impl SyncKind {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::ChanSend),
            2 => Some(Self::ChanRecv),
            3 => Some(Self::ChanTrySend),
            4 => Some(Self::ChanTryRecv),
            5 => Some(Self::ChanClose),
            6 => Some(Self::ChanWait),
            7 => Some(Self::ChanWake),
            8 => Some(Self::ChanTimeout),
            9 => Some(Self::ChanCancel),
            10 => Some(Self::LockAcquire),
            11 => Some(Self::LockRelease),
            12 => Some(Self::LockTryAcquire),
            13 => Some(Self::AtomicLoad),
            14 => Some(Self::AtomicStore),
            15 => Some(Self::AtomicRmw),
            16 => Some(Self::Fence),
            17 => Some(Self::Barrier),
            18 => Some(Self::TaskSpawn),
            19 => Some(Self::TaskJoin),
            20 => Some(Self::TaskPark),
            21 => Some(Self::TaskResume),
            22 => Some(Self::TaskTrap),
            23 => Some(Self::ClockRead),
            24 => Some(Self::DeadlineCheck),
            25 => Some(Self::ExternalEvent),
            26 => Some(Self::TrustedSyncPoint),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChanSend => "chan_send",
            Self::ChanRecv => "chan_recv",
            Self::ChanTrySend => "chan_try_send",
            Self::ChanTryRecv => "chan_try_recv",
            Self::ChanClose => "chan_close",
            Self::ChanWait => "chan_wait",
            Self::ChanWake => "chan_wake",
            Self::ChanTimeout => "chan_timeout",
            Self::ChanCancel => "chan_cancel",
            Self::LockAcquire => "lock_acquire",
            Self::LockRelease => "lock_release",
            Self::LockTryAcquire => "lock_try_acquire",
            Self::AtomicLoad => "atomic_load",
            Self::AtomicStore => "atomic_store",
            Self::AtomicRmw => "atomic_rmw",
            Self::Fence => "fence",
            Self::Barrier => "barrier",
            Self::TaskSpawn => "task_spawn",
            Self::TaskJoin => "task_join",
            Self::TaskPark => "task_park",
            Self::TaskResume => "task_resume",
            Self::TaskTrap => "task_trap",
            Self::ClockRead => "clock_read",
            Self::DeadlineCheck => "deadline_check",
            Self::ExternalEvent => "external_event",
            Self::TrustedSyncPoint => "trusted_sync_point",
        }
    }

    pub fn from_run_event_kind(kind: RunEventKind) -> Option<Self> {
        match kind {
            RunEventKind::ChanSend => Some(Self::ChanSend),
            RunEventKind::ChanRecv => Some(Self::ChanRecv),
            RunEventKind::ChanTrySend => Some(Self::ChanTrySend),
            RunEventKind::ChanClose => Some(Self::ChanClose),
            RunEventKind::ChanWait => Some(Self::ChanWait),
            RunEventKind::ChanWake => Some(Self::ChanWake),
            RunEventKind::ChanTimeout => Some(Self::ChanTimeout),
            RunEventKind::ChanCancel => Some(Self::ChanCancel),
            RunEventKind::LockAcquire => Some(Self::LockAcquire),
            RunEventKind::LockRelease => Some(Self::LockRelease),
            RunEventKind::AtomicLoad => Some(Self::AtomicLoad),
            RunEventKind::AtomicStore => Some(Self::AtomicStore),
            RunEventKind::TaskPark => Some(Self::TaskPark),
            RunEventKind::TaskResume => Some(Self::TaskResume),
            _ => None,
        }
    }

    pub fn to_run_event_kind(self) -> Option<RunEventKind> {
        match self {
            Self::ChanSend => Some(RunEventKind::ChanSend),
            Self::ChanRecv => Some(RunEventKind::ChanRecv),
            Self::ChanTrySend => Some(RunEventKind::ChanTrySend),
            Self::ChanClose => Some(RunEventKind::ChanClose),
            Self::ChanWait => Some(RunEventKind::ChanWait),
            Self::ChanWake => Some(RunEventKind::ChanWake),
            Self::ChanTimeout => Some(RunEventKind::ChanTimeout),
            Self::ChanCancel => Some(RunEventKind::ChanCancel),
            Self::LockAcquire => Some(RunEventKind::LockAcquire),
            Self::LockRelease => Some(RunEventKind::LockRelease),
            Self::AtomicLoad => Some(RunEventKind::AtomicLoad),
            Self::AtomicStore => Some(RunEventKind::AtomicStore),
            Self::TaskPark => Some(RunEventKind::TaskPark),
            Self::TaskResume => Some(RunEventKind::TaskResume),
            _ => None,
        }
    }
}

/// Explicit outcome observed at a synchronization or poll boundary.
///
/// [`SyncOutcome::Unspecified`] marks stripped/legacy logs (such as `SLMRUN01` projections)
/// that lack outcome evidence and therefore cannot satisfy exact replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyncOutcome {
    Unspecified,
    Ok,
    Empty,
    Full,
    Closed,
    TimedOut,
    Cancelled,
    Contended,
    AcquireFailed,
    Value(u64),
    Trap(u32),
    PayloadDigest(u64),
}

impl SyncOutcome {
    pub fn encode_parts(self) -> (u8, u64) {
        match self {
            Self::Unspecified => (0, 0),
            Self::Ok => (1, 0),
            Self::Empty => (2, 0),
            Self::Full => (3, 0),
            Self::Closed => (4, 0),
            Self::TimedOut => (5, 0),
            Self::Cancelled => (6, 0),
            Self::Contended => (7, 0),
            Self::AcquireFailed => (8, 0),
            Self::Value(v) => (9, v),
            Self::Trap(c) => (10, u64::from(c)),
            Self::PayloadDigest(d) => (11, d),
        }
    }

    pub fn decode_parts(tag: u8, data: u64) -> Result<Self, ReplayError> {
        match tag {
            0 if data == 0 => Ok(Self::Unspecified),
            1 if data == 0 => Ok(Self::Ok),
            2 if data == 0 => Ok(Self::Empty),
            3 if data == 0 => Ok(Self::Full),
            4 if data == 0 => Ok(Self::Closed),
            5 if data == 0 => Ok(Self::TimedOut),
            6 if data == 0 => Ok(Self::Cancelled),
            7 if data == 0 => Ok(Self::Contended),
            8 if data == 0 => Ok(Self::AcquireFailed),
            9 => Ok(Self::Value(data)),
            10 => {
                let code = u32::try_from(data).map_err(|_| ReplayError::InvalidTape {
                    reason: format!("SyncOutcome::Trap code {data} overflows u32"),
                })?;
                Ok(Self::Trap(code))
            }
            11 => Ok(Self::PayloadDigest(data)),
            _ => Err(ReplayError::InvalidTape {
                reason: format!("invalid SyncOutcome tag={tag} data={data}"),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unspecified => "unspecified",
            Self::Ok => "ok",
            Self::Empty => "empty",
            Self::Full => "full",
            Self::Closed => "closed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Contended => "contended",
            Self::AcquireFailed => "acquire_failed",
            Self::Value(_) => "value",
            Self::Trap(_) => "trap",
            Self::PayloadDigest(_) => "payload_digest",
        }
    }
}

/// One recorded synchronization, clock, external, or trusted event on a logical core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncEvent {
    pub core_id: u32,
    /// Strictly increasing 1-based sequence number within `core_id`.
    pub core_seq: u64,
    /// Linearization ticket within `resource_id` (1-based).
    pub resource_seq: u64,
    pub task_id: u32,
    pub resource_id: u32,
    pub kind: SyncKind,
    pub outcome: SyncOutcome,
    /// Unique message/request identity for channel operations (0 when not a message op).
    pub msg_id: u64,
    /// Observed atomic value, clock nanoseconds, deadline, or barrier epoch.
    pub value: u64,
    /// Optional happens-before producer coordinate `(dep_core, dep_seq)`.
    pub dep_core: Option<u32>,
    pub dep_seq: Option<u64>,
    /// 1-based index into `MulticoreArchive::trusted_symbols` (`0` for non-trusted events).
    pub trusted_sym_id: u32,
}

/// Per-core event stream logged independently without cross-core locking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreStream {
    pub core_id: u32,
    pub events: Vec<SyncEvent>,
    pub dropped_events: u64,
}

/// External input payload replayed deterministically on `SyncKind::ExternalEvent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalInput {
    pub seq: u64,
    pub resource_id: u32,
    pub kind: String,
    pub payload: Vec<u8>,
    pub redacted: bool,
}

/// Named output captured at run completion for exact replay verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedOutput {
    pub key: String,
    pub value: Vec<u8>,
}

/// Recorded trap details verified identically on replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedTrap {
    pub code: TrapCode,
    pub task_id: u32,
    pub core_id: u32,
    pub at_core_seq: u64,
    pub message: String,
}

/// Complete observable outcome of a multicore execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutcome {
    pub outputs: Vec<NamedOutput>,
    pub stdout: Vec<u8>,
    pub trap: Option<RecordedTrap>,
    pub state_hash: [u8; 32],
}

impl RunOutcome {
    /// Computes canonical SHA-256 digest over outputs, stdout, and optional trap.
    pub fn compute_state_hash(
        outputs: &[NamedOutput],
        stdout: &[u8],
        trap: Option<&RecordedTrap>,
    ) -> [u8; 32] {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(outputs.len() as u64).to_le_bytes());
        for out in outputs {
            buf.extend_from_slice(&(out.key.len() as u64).to_le_bytes());
            buf.extend_from_slice(out.key.as_bytes());
            buf.extend_from_slice(&(out.value.len() as u64).to_le_bytes());
            buf.extend_from_slice(&out.value);
        }
        buf.extend_from_slice(&(stdout.len() as u64).to_le_bytes());
        buf.extend_from_slice(stdout);
        match trap {
            None => buf.push(0),
            Some(t) => {
                buf.push(1);
                buf.extend_from_slice(&(t.code as u32).to_le_bytes());
                buf.extend_from_slice(&t.task_id.to_le_bytes());
                buf.extend_from_slice(&t.core_id.to_le_bytes());
                buf.extend_from_slice(&t.at_core_seq.to_le_bytes());
                buf.extend_from_slice(&(t.message.len() as u64).to_le_bytes());
                buf.extend_from_slice(t.message.as_bytes());
            }
        }
        crate::identity::sha256(&buf)
    }

    pub fn new(
        outputs: Vec<NamedOutput>,
        stdout: Vec<u8>,
        trap: Option<RecordedTrap>,
    ) -> Self {
        let state_hash = Self::compute_state_hash(&outputs, &stdout, trap.as_ref());
        Self {
            outputs,
            stdout,
            trap,
            state_hash,
        }
    }
}

/// Recording completeness status; anything other than [`CoverageState::Complete`] forces `Inconclusive`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverageState {
    Complete,
    Dropped { dropped_events: u64, reason: String },
    Partial { reason: String },
}

impl CoverageState {
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    pub fn inconclusive_reason(&self) -> Option<String> {
        match self {
            Self::Complete => None,
            Self::Dropped {
                dropped_events,
                reason,
            } => Some(format!("dropped {dropped_events} sync events: {reason}")),
            Self::Partial { reason } => Some(format!("partial recording: {reason}")),
        }
    }
}

/// Header pinning a `SLMMCR01` archive to build, interface, target, seed, and coverage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MulticoreHeader {
    pub version: u16,
    pub build_sha256: [u8; 32],
    pub iface_sha256: [u8; 32],
    pub target_triple: String,
    pub seed: u64,
    pub recorded_cores: u32,
    pub fidelity: ReplayFidelity,
    pub coverage: CoverageState,
}

/// Complete portable multicore replay archive (`SLMMCR01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MulticoreArchive {
    pub header: MulticoreHeader,
    pub core_streams: Vec<CoreStream>,
    pub trusted_symbols: Vec<String>,
    pub trusted_manifest: TrustedSyncManifest,
    pub external_inputs: Vec<ExternalInput>,
    pub expected_outcome: RunOutcome,
}

impl MulticoreArchive {
    pub fn total_events(&self) -> usize {
        self.core_streams.iter().map(|s| s.events.len()).sum()
    }

    pub fn is_complete(&self) -> bool {
        self.header.coverage.is_complete()
            && self.core_streams.iter().all(|s| s.dropped_events == 0)
    }

    pub fn total_dropped_events(&self) -> u64 {
        let stream_dropped: u64 = self
            .core_streams
            .iter()
            .map(|s| s.dropped_events)
            .fold(0u64, u64::saturating_add);
        match &self.header.coverage {
            CoverageState::Dropped { dropped_events, .. } => (*dropped_events).max(stream_dropped),
            _ => stream_dropped,
        }
    }

    /// Produces an E02 negative-control copy stripped to sync-call order only
    /// (`msg_id = 0`, `outcome = Unspecified`, `value = 0`, no producer deps),
    /// marking coverage `Partial` so replay refuses to pretend it is exact.
    pub fn strip_to_sync_order_only(&self) -> Self {
        let mut stripped = self.clone();
        stripped.header.coverage = CoverageState::Partial {
            reason: "stripped to sync-call order only (missing msg_id, outcome, value, deps)"
                .to_owned(),
        };
        for stream in &mut stripped.core_streams {
            for ev in &mut stream.events {
                ev.msg_id = 0;
                ev.outcome = SyncOutcome::Unspecified;
                ev.value = 0;
                ev.dep_core = None;
                ev.dep_seq = None;
            }
        }
        stripped
    }

    /// Canonical sync-call-order signature (kind, task, resource) ignoring message identity,
    /// outcomes, and values — reproduces E02's collision proof directly.
    pub fn sync_order_signature(&self) -> Vec<(u32, u32, SyncKind)> {
        let mut indexed: Vec<(u64, u32, u64, u32, u32, SyncKind)> = Vec::new();
        for s in &self.core_streams {
            for ev in &s.events {
                indexed.push((
                    ev.resource_seq,
                    ev.core_id,
                    ev.core_seq,
                    ev.task_id,
                    ev.resource_id,
                    ev.kind,
                ));
            }
        }
        indexed.sort();
        indexed
            .into_iter()
            .map(|(_, _, _, task_id, resource_id, kind)| (task_id, resource_id, kind))
            .collect()
    }

    /// Builds a lookup table mapping `core_id -> index` in `self.core_streams`.
    pub(crate) fn core_index_map(&self) -> BTreeMap<u32, usize> {
        self.core_streams
            .iter()
            .enumerate()
            .map(|(i, s)| (s.core_id, i))
            .collect()
    }

    /// Projects non-compact sync events back to `SLMRUN01` [`RunEvent`] entries.
    pub(crate) fn to_run_events(&self) -> Vec<RunEvent> {
        let mut out = Vec::new();
        for s in &self.core_streams {
            for ev in &s.events {
                if let Some(kind) = ev.kind.to_run_event_kind() {
                    out.push(RunEvent {
                        task_id: ev.task_id,
                        kind,
                        target_id: ev.resource_id,
                        seq: ev.resource_seq,
                        arg_hash: ev.msg_id,
                        value: ev.value,
                    });
                }
            }
        }
        out.sort_by_key(|ev| (ev.seq, ev.task_id, ev.target_id, ev.kind as u16));
        out
    }
}

/// First divergence detected during replay verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayMismatch {
    pub core_id: u32,
    pub core_seq: u64,
    pub resource_id: u32,
    pub resource_seq: u64,
    pub field: String,
    pub expected: String,
    pub actual: String,
    pub detail: String,
}

impl std::fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "core {} seq {} (res {}#{}): {} mismatch (expected {}, actual {}): {}",
            self.core_id,
            self.core_seq,
            self.resource_id,
            self.resource_seq,
            self.field,
            self.expected,
            self.actual,
            self.detail
        )
    }
}

/// Final verdict returned by multicore replay execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayVerdict {
    ExactMatch {
        recorded_cores: u32,
        replay_cores: usize,
        events_replayed: usize,
    },
    Diverged(ReplayMismatch),
    Inconclusive {
        reason: String,
    },
}

impl ReplayVerdict {
    pub fn is_exact_match(&self) -> bool {
        matches!(self, Self::ExactMatch { .. })
    }
}
