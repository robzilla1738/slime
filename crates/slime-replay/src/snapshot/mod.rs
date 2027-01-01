//! Portable whole-program snapshots (`SLMSNP01`) with 2-level 4 KiB CoW dirty pages,
//! S04 portable task frames, logical pointer rewriting/rebasing, GPU buffer diffs,
//! symbolic external handle effect requests, atomic capability rebinding, and
//! quiescent epoch-consistent capture.

pub mod codec;
pub mod heap;
pub mod state;
pub mod vm_bridge;

use std::fmt;

use crate::slimerun::ReplayFidelity;

pub use codec::{
    apply_delta_snapshot, decode_snapshot_bin, encode_snapshot_bin, encode_snapshot_json,
};
pub use heap::{
    CowPageHeap, DirtyPage, GpuBufferFormat, GpuBufferSnapshot, HeapObject, HeapReloc,
    HeapSnapshot, RelocTarget, CHUNK_PAGES,
};
pub use state::{
    rebind_effects, scrub_snapshot_secrets, AtomicSnapshot, CapabilityRebinder, EffectState,
    ExternalEffectKind, ExternalEffectRequest, FileOpenMode, IdRemap, MutatorGuard, PauseGuard,
    PortableChan, PortableColumn, PortableColumns, PortableCompactFrame, PortableCompactRef,
    PortableFrame, PortableHandles, PortableLock, PortableLockGuard, PortableNetWaitArgs, PortablePendingStart,
    PortablePlace, PortableProjection, PortableRefStep, PortableRefTarget, PortableSchedScope,
    PortableScheduler, PortableSlotArgs, PortableSlotEntry, PortableSocketArgs, PortableTable, PortableTask,
    PortableTaskScope, PortableValue, PortableWaitOutcome, PortableWaitPayload,
    PortableWaitState, ProgramSnapshot, RebindPolicy, RuntimeCounters, SnapshotCoordinator,
    TaskRunState,
};
pub use vm_bridge::{
    decode_and_restore_vm, restore_vm, snapshot_and_encode_vm, snapshot_vm,
};

/// Binary magic header for portable whole-program snapshots.
pub const SNAPSHOT_MAGIC: &[u8; 8] = b"SLMSNP01";
/// Current `SLMSNP01` binary format version.
pub const SNAPSHOT_VERSION: u16 = 1;
/// Fixed CoW page size matching `runtime/slime-rt-checkpoint/slime_checkpoint.h`.
pub const SNAPSHOT_PAGE_SIZE: usize = 4096;
/// Maximum encoded `SLMSNP01` archive size (256 MiB).
pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;
/// Maximum dirty pages permitted in a single snapshot or GPU buffer payload (65,536 = 256 MiB).
pub const MAX_SNAPSHOT_PAGES: usize = 65_536;
/// Maximum heap objects, tasks, effects, tables, or recursive nesting depth.
pub const MAX_SNAPSHOT_ITEMS: usize = 1_000_000;
/// Maximum nesting depth for recursive `PortableValue` encoding/decoding.
pub const MAX_VALUE_DEPTH: usize = 64;
/// Maximum string byte length in snapshot metadata.
pub const MAX_SNAPSHOT_STRING_LEN: usize = 1024 * 1024;

/// Snapshot header flag: portable across chips and backends (forbids tainted/fast-math state).
pub const FLAG_PORTABLE: u16 = 1 << 0;
/// Snapshot header flag: incremental delta over `parent_snapshot_id`.
pub const FLAG_DELTA: u16 = 1 << 1;
/// Snapshot header flag: secret spans have been scrubbed prior to encoding.
pub const FLAG_SECRETS_SCRUBBED: u16 = 1 << 2;
/// Bitmask of all recognized header flags; any unknown bit is rejected on decode.
pub const KNOWN_FLAGS_MASK: u16 = FLAG_PORTABLE | FLAG_DELTA | FLAG_SECRETS_SCRUBBED;

/// Architecture that produced a snapshot (informational for portable snapshots).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetArch {
    Unknown = 0,
    Arm64 = 1,
    X86_64 = 2,
    Wasm32 = 3,
    RiscV64 = 4,
}

impl TargetArch {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Unknown),
            1 => Some(Self::Arm64),
            2 => Some(Self::X86_64),
            3 => Some(Self::Wasm32),
            4 => Some(Self::RiscV64),
            _ => None,
        }
    }

    pub const fn host() -> Self {
        #[cfg(target_arch = "aarch64")]
        {
            Self::Arm64
        }
        #[cfg(target_arch = "x86_64")]
        {
            Self::X86_64
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self::Wasm32
        }
        #[cfg(target_arch = "riscv64")]
        {
            Self::RiscV64
        }
        #[cfg(not(any(
            target_arch = "aarch64",
            target_arch = "x86_64",
            target_arch = "wasm32",
            target_arch = "riscv64"
        )))]
        {
            Self::Unknown
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Arm64 => "aarch64",
            Self::X86_64 => "x86_64",
            Self::Wasm32 => "wasm32",
            Self::RiscV64 => "riscv64",
        }
    }
}

/// Canonical header pinning a snapshot to exact program, schema, epoch, and fidelity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotHeader {
    pub version: u16,
    pub flags: u16,
    pub program_sha256: [u8; 32],
    pub schema_sha256: [u8; 32],
    pub source_target: String,
    pub source_arch: TargetArch,
    pub snapshot_id: u64,
    pub parent_snapshot_id: u64,
    pub tick: u64,
    pub virtual_now_ns: u64,
    pub step_count: u64,
    pub seed: u64,
    pub fidelity: ReplayFidelity,
    pub capability_epoch: u64,
}

impl SnapshotHeader {
    pub fn portable_default(
        program_sha256: [u8; 32],
        schema_sha256: [u8; 32],
        snapshot_id: u64,
    ) -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            flags: FLAG_PORTABLE,
            program_sha256,
            schema_sha256,
            source_target: format!("{}-{}", TargetArch::host().as_str(), std::env::consts::OS),
            source_arch: TargetArch::host(),
            snapshot_id,
            parent_snapshot_id: 0,
            tick: 0,
            virtual_now_ns: 0,
            step_count: 0,
            seed: 0,
            fidelity: ReplayFidelity::Exact,
            capability_epoch: 0,
        }
    }

    pub fn is_portable(&self) -> bool {
        (self.flags & FLAG_PORTABLE) != 0
    }

    pub fn is_delta(&self) -> bool {
        (self.flags & FLAG_DELTA) != 0
    }

    pub fn secrets_scrubbed(&self) -> bool {
        (self.flags & FLAG_SECRETS_SCRUBBED) != 0
    }
}

/// Typed error returned by snapshot capture, codec, validation, rebasing, and restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    BadMagic,
    UnsupportedVersion(u16),
    UnknownFlags(u16),
    ChecksumMismatch,
    Truncated(&'static str),
    TrailingBytes(usize),
    LimitExceeded(String),
    InvalidData(String),
    UnsupportedState(String),
    PortabilityViolation(String),
    DanglingReference(String),
    RawHandleForbidden(String),
    RebindDenied(String),
    EpochMismatch { expected: u64, found: u64 },
    ProgramMismatch,
    SchemaMismatch,
    BaseMismatch(String),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "invalid SLMSNP01 snapshot magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported snapshot version {v}"),
            Self::UnknownFlags(fl) => write!(f, "unknown snapshot header flags 0x{fl:04x}"),
            Self::ChecksumMismatch => write!(f, "snapshot SHA-256 integrity check failed"),
            Self::Truncated(ctx) => write!(f, "truncated snapshot while reading {ctx}"),
            Self::TrailingBytes(n) => write!(f, "snapshot has {n} trailing byte(s)"),
            Self::LimitExceeded(m) => write!(f, "snapshot limit exceeded: {m}"),
            Self::InvalidData(m) => write!(f, "invalid snapshot data: {m}"),
            Self::UnsupportedState(m) => write!(f, "unsupported state for snapshot: {m}"),
            Self::PortabilityViolation(m) => write!(f, "snapshot portability violation: {m}"),
            Self::DanglingReference(m) => write!(f, "dangling snapshot reference: {m}"),
            Self::RawHandleForbidden(m) => write!(f, "raw handle forbidden in snapshot: {m}"),
            Self::RebindDenied(m) => write!(f, "effect rebind denied: {m}"),
            Self::EpochMismatch { expected, found } => {
                write!(f, "capability epoch mismatch: expected {expected}, found {found}")
            }
            Self::ProgramMismatch => write!(f, "snapshot program_sha256 does not match target"),
            Self::SchemaMismatch => write!(f, "snapshot schema_sha256 does not match target"),
            Self::BaseMismatch(m) => write!(f, "delta base snapshot mismatch: {m}"),
        }
    }
}

impl std::error::Error for SnapshotError {}
