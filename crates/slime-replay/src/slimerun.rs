//! Production multicore `.slimerun` flight recorder (`SLMRUN01`), lock-free per-task
//! rings supporting both 4-word capability events and 2-word batched sync events,
//! deduplicated `Fs.read` metadata references, incremental snapshots with `Secret<T>`
//! scrubbing, deterministic JSON export, and lossless `.tape` conversion (`T14`).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_vm::Value;

use crate::codec::{decode_tape_bin, encode_tape_bin};
use crate::error::ReplayError;
use crate::secret::scrub_secret_spans;
use crate::tape::{DeterminismProfile, Tape, MAX_STRING_LEN, MAX_TAPE_BYTES};

/// Binary magic header for production `.slimerun` archives.
pub const SLMRUN_MAGIC: &[u8; 8] = b"SLMRUN01";
/// Current `.slimerun` binary format version.
pub const SLMRUN_VERSION: u16 = 1;
/// High tag bit on `word0` identifying a 2-word (16 B) batched sync event.
pub const SYNC_WORD_TAG: u64 = 1u64 << 63;
/// Number of 2-word sync events buffered before a `Release` cursor flush.
pub const SYNC_BATCH_EVENTS: usize = 64;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Replay portability / fidelity guarantee recorded in `.slimerun`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReplayFidelity {
    /// Bit-exact portable replay across CPU, JIT, native LLVM, and `wasm32`.
    Exact = 0,
    /// Touched `@fast_math`; replayable on matching CPU architecture.
    LocalFastMath = 1,
    /// Crossed a `MutPtr` or unrecorded C callback FFI edge.
    BoundaryTainted = 2,
}

impl ReplayFidelity {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Exact),
            1 => Some(Self::LocalFastMath),
            2 => Some(Self::BoundaryTainted),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::LocalFastMath => "local_fast_math",
            Self::BoundaryTainted => "boundary_tainted",
        }
    }
}

/// Compute `.slimerun` replay fidelity from executed MIR functions (`@fast_math` -> `LocalFastMath`)
/// and foreign `MutPtr` taint (`BoundaryTainted` takes precedence).
pub fn fidelity_for_functions(
    module: &slime_mir::Module,
    touched_funcs: &[slime_mir::FuncId],
    boundary_tainted: bool,
) -> ReplayFidelity {
    if boundary_tainted {
        return ReplayFidelity::BoundaryTainted;
    }
    if touched_funcs
        .iter()
        .any(|fid| module.functions.get(fid.index()).is_some_and(|f| f.is_fast_math))
    {
        return ReplayFidelity::LocalFastMath;
    }
    ReplayFidelity::Exact
}

/// Event kind stored inside `.slimerun` task ring streams.
/// Discriminants match `contracts/v007_ops.toml` verbatim; deleted IDs are never reused.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunEventKind {
    /// 4-word capability invocation/return event.
    CapCall = 1,
    /// 4-word hot-path `Fs.read` metadata reference (zero body hashing).
    FsMetaRef = 2,
    /// 4-word `@on_cancel` handler invocation.
    Cancel = 3,
    /// v0.0.7 sanitized request arrival / admission boundary.
    RequestStart = 4,
    /// v0.0.7 reconstructible starting DB prestate rows/versions.
    TxPrestate = 5,
    /// v0.0.7 staged transaction commit intent boundary.
    TxCommitIntent = 6,
    /// v0.0.7 definitive durable transaction outcome boundary.
    TxOutcome = 7,
    /// v0.0.7 reply / receipt bytes sent boundary.
    ResponseSent = 8,
    /// v0.0.7 client disconnect observation.
    ClientDisconnect = 9,
    /// v0.0.7 explicit recording gap (ring loss, redaction, truncation, etc.).
    RecordGap = 10,
    /// v0.0.7 owned resource handle opened (logical generation|slot only).
    HandleOpen = 11,
    /// v0.0.7 owned resource handle closed (logical generation|slot only).
    HandleClose = 12,
    /// 2-word batched channel send with Lamport/ticket sequence.
    ChanSend = 16,
    /// 2-word batched channel recv with Lamport/ticket sequence.
    ChanRecv = 17,
    /// 2-word batched mutex acquire with ticket sequence.
    LockAcquire = 18,
    /// 2-word batched mutex release with ticket sequence.
    LockRelease = 19,
    /// 2-word batched atomic load with ticket sequence.
    AtomicLoad = 20,
    /// 2-word batched atomic store with ticket sequence.
    AtomicStore = 21,
    /// 2-word batched channel close.
    ChanClose = 22,
    /// 2-word batched nonblocking owned try_send.
    ChanTrySend = 23,
    /// 2-word batched channel wait park.
    ChanWait = 24,
    /// 2-word batched channel waiter wake.
    ChanWake = 25,
    /// 2-word batched channel wait timeout.
    ChanTimeout = 26,
    /// 2-word batched channel wait cancel.
    ChanCancel = 27,
    /// 2-word batched cooperative task park.
    TaskPark = 28,
    /// 2-word batched cooperative task resume.
    TaskResume = 29,
}

impl RunEventKind {
    pub fn from_u16(v: u16) -> Option<Self> {
        match v {
            1 => Some(Self::CapCall),
            2 => Some(Self::FsMetaRef),
            3 => Some(Self::Cancel),
            4 => Some(Self::RequestStart),
            5 => Some(Self::TxPrestate),
            6 => Some(Self::TxCommitIntent),
            7 => Some(Self::TxOutcome),
            8 => Some(Self::ResponseSent),
            9 => Some(Self::ClientDisconnect),
            10 => Some(Self::RecordGap),
            11 => Some(Self::HandleOpen),
            12 => Some(Self::HandleClose),
            16 => Some(Self::ChanSend),
            17 => Some(Self::ChanRecv),
            18 => Some(Self::LockAcquire),
            19 => Some(Self::LockRelease),
            20 => Some(Self::AtomicLoad),
            21 => Some(Self::AtomicStore),
            22 => Some(Self::ChanClose),
            23 => Some(Self::ChanTrySend),
            24 => Some(Self::ChanWait),
            25 => Some(Self::ChanWake),
            26 => Some(Self::ChanTimeout),
            27 => Some(Self::ChanCancel),
            28 => Some(Self::TaskPark),
            29 => Some(Self::TaskResume),
            _ => None,
        }
    }

    pub fn is_compact_sync(self) -> bool {
        (self as u16) >= 16
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CapCall => "cap_call",
            Self::FsMetaRef => "fs_meta_ref",
            Self::Cancel => "cancel",
            Self::RequestStart => "request_start",
            Self::TxPrestate => "tx_prestate",
            Self::TxCommitIntent => "tx_commit_intent",
            Self::TxOutcome => "tx_outcome",
            Self::ResponseSent => "response_sent",
            Self::ClientDisconnect => "client_disconnect",
            Self::RecordGap => "record_gap",
            Self::HandleOpen => "handle_open",
            Self::HandleClose => "handle_close",
            Self::ChanSend => "chan_send",
            Self::ChanRecv => "chan_recv",
            Self::LockAcquire => "lock_acquire",
            Self::LockRelease => "lock_release",
            Self::AtomicLoad => "atomic_load",
            Self::AtomicStore => "atomic_store",
            Self::ChanClose => "chan_close",
            Self::ChanTrySend => "chan_try_send",
            Self::ChanWait => "chan_wait",
            Self::ChanWake => "chan_wake",
            Self::ChanTimeout => "chan_timeout",
            Self::ChanCancel => "chan_cancel",
            Self::TaskPark => "task_park",
            Self::TaskResume => "task_resume",
        }
    }
}

/// Logical resource handle encoded as `u64((generation << 32) | slot)` with `gen >= 1, slot >= 1`.
/// Never holds raw memory addresses or OS file descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LogicalHandle {
    pub generation: u32,
    pub slot: u32,
}

impl LogicalHandle {
    /// Creates a validated logical handle (`generation >= 1`, `slot >= 1`).
    pub fn new(generation: u32, slot: u32) -> Option<Self> {
        (generation >= 1 && slot >= 1).then_some(Self { generation, slot })
    }

    /// Packs into the canonical 64-bit ABI representation from `contracts/v007_ops.toml`.
    pub fn pack(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.slot)
    }

    /// Unpacks a canonical 64-bit handle ID, rejecting zero generation or zero slot.
    pub fn unpack(raw: u64) -> Option<Self> {
        Self::new((raw >> 32) as u32, (raw & 0xffff_ffff) as u32)
    }

    /// Human-readable label (`gen:slot`).
    pub fn label(self) -> String {
        format!("{}:{}", self.generation, self.slot)
    }
}

/// Decoded event from either a 4-word capability entry or a 2-word batched sync entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEvent {
    pub task_id: u32,
    pub kind: RunEventKind,
    /// Capability/op ID (for 4-word) or channel/lock/atomic object ID (for 2-word).
    pub target_id: u32,
    /// Global Lamport or mutex-linearized ticket sequence number.
    pub seq: u64,
    /// Canonical argument hash (0 for 2-word sync events).
    pub arg_hash: u64,
    /// Return value or metadata reference index (0 for 2-word sync events).
    pub value: u64,
}

/// Deduplicated `Fs.read` reference logged on hot paths instead of synchronous body hashing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsReadRef {
    pub path_hash: u64,
    pub dev_inode: u64,
    pub size: u64,
    pub mtime_ns: u64,
    /// Optional content digest populated lazily on `--portable` or mutation fallback.
    pub content_sha256: Option<[u8; 32]>,
    /// Optional inline payload populated when `--portable` or source file mutated.
    pub inline_bytes: Option<Vec<u8>>,
}

/// Incremental dirty-page or resumable-task-frame snapshot stored in `.slimerun`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotChunk {
    pub tick: u64,
    pub task_id: u32,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Archive header pinning `.slimerun` to exact build, interface, target, and seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlimerunHeader {
    pub version: u16,
    pub build_sha256: [u8; 32],
    pub iface_sha256: [u8; 32],
    pub target_triple: String,
    pub seed: u64,
    pub fidelity: ReplayFidelity,
    pub ring_tasks: u32,
    pub ring_bytes_per_task: u32,
    pub portable: bool,
}

impl SlimerunHeader {
    /// Update `fidelity` and `portable` based on touched MIR functions and foreign `MutPtr` taint.
    pub fn apply_fidelity_from_module(
        &mut self,
        module: &slime_mir::Module,
        touched_funcs: &[slime_mir::FuncId],
        boundary_tainted: bool,
    ) {
        self.fidelity = fidelity_for_functions(module, touched_funcs, boundary_tainted);
        self.portable = self.fidelity == ReplayFidelity::Exact;
    }
}

impl Default for SlimerunHeader {
    fn default() -> Self {
        Self {
            version: SLMRUN_VERSION,
            build_sha256: [0u8; 32],
            iface_sha256: [0u8; 32],
            target_triple: String::from("local"),
            seed: 0,
            fidelity: ReplayFidelity::Exact,
            ring_tasks: 8,
            ring_bytes_per_task: 8 * 1024 * 1024,
            portable: false,
        }
    }
}

/// Complete `.slimerun` archive unifying multicore native recordings and `.tape` histories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlimerunArchive {
    pub header: SlimerunHeader,
    pub events: Vec<RunEvent>,
    pub fs_refs: Vec<FsReadRef>,
    pub snapshots: Vec<SnapshotChunk>,
    pub payloads: Vec<Vec<u8>>,
    /// Optional embedded `SLMTAPE1` binary bytes for lossless `.tape` <-> `.slimerun` round-trips.
    pub embedded_tape: Option<Vec<u8>>,
    /// Recorded GPU numeric precision modes executed during this run (M01).
    pub gpu_math_modes: Vec<GpuMathModeRecord>,
}

/// Optional trailing tag marking recorded GPU exactness/tolerance metadata inside `SLMRUN01`.
pub const SLMRUN_GPU_MODE_TAG: &[u8; 4] = b"GPUM";

/// GPU numeric precision mode recorded in `.slimerun` so replays know what mode actually ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuMathModeRecord {
    /// Entry-point or kernel name.
    pub kernel_name: String,
    /// Execution backend (`"metal"`, `"vulkan"`, `"d3d12"`, `"webgpu"`, `"ptx"`, `"cpu_oracle"`).
    pub backend: String,
    /// Mode label: `"exact"`, `"exact_chip_native"`, `"exact_chip_native_guarded"`, or `"within_<k>_ulps"`.
    pub mode: String,
    /// Declared max ULP tolerance (`0` for exact mode).
    pub max_ulps: u32,
    /// FIPS 180-4 SHA-256 device identity fingerprint.
    pub device_fingerprint: String,
    /// FIPS 180-4 SHA-256 digest of the emitted shader bundle.
    pub shader_sha256: String,
    /// Optional SHA-256 digest of the chip proof certificate authorizing native ops.
    pub proof_sha256: Option<String>,
}

impl SlimerunArchive {
    pub fn new(header: SlimerunHeader) -> Self {
        Self {
            header,
            events: Vec::new(),
            fs_refs: Vec::new(),
            snapshots: Vec::new(),
            payloads: Vec::new(),
            embedded_tape: None,
            gpu_math_modes: Vec::new(),
        }
    }

    /// Validates and appends a GPU numeric precision mode record for `.slimerun` `GPUM` emission.
    pub fn record_gpu_math_mode(&mut self, rec: GpuMathModeRecord) -> Result<(), ReplayError> {
        validate_gpu_math_mode(&rec, self.header.portable)?;
        self.gpu_math_modes.push(rec);
        Ok(())
    }

    /// Appends a snapshot after scrubbing all registered secret byte spans in-place.
    pub fn push_snapshot_scrubbed(
        &mut self,
        tick: u64,
        task_id: u32,
        offset: u64,
        mut bytes: Vec<u8>,
        secret_spans: &[(usize, usize)],
    ) {
        scrub_secret_spans(&mut bytes, secret_spans);
        self.snapshots.push(SnapshotChunk {
            tick,
            task_id,
            offset,
            bytes,
        });
    }

    /// Appends a payload after scrubbing all registered secret byte spans in-place.
    pub fn push_payload_scrubbed(
        &mut self,
        mut bytes: Vec<u8>,
        secret_spans: &[(usize, usize)],
    ) -> u64 {
        scrub_secret_spans(&mut bytes, secret_spans);
        let idx = self.payloads.len() as u64;
        self.payloads.push(bytes);
        idx
    }

    /// Adds a deduplicated `Fs.read` reference, returning its stable index.
    /// Backfills `content_sha256` / `inline_bytes` if the existing entry had `None`.
    pub fn register_fs_ref(&mut self, r: FsReadRef) -> u64 {
        if let Some(pos) = self.fs_refs.iter().position(|existing| {
            existing.path_hash == r.path_hash
                && existing.dev_inode == r.dev_inode
                && existing.size == r.size
                && existing.mtime_ns == r.mtime_ns
        }) {
            let existing = &mut self.fs_refs[pos];
            if existing.content_sha256.is_none() && r.content_sha256.is_some() {
                existing.content_sha256 = r.content_sha256;
            }
            if existing.inline_bytes.is_none() && r.inline_bytes.is_some() {
                existing.inline_bytes = r.inline_bytes;
            }
            return pos as u64;
        }
        let idx = self.fs_refs.len() as u64;
        self.fs_refs.push(r);
        idx
    }
}

/// Cache-line-padded lock-free single-producer task ring buffer (safe Rust).
/// Encodes both 4-word (32 B) capability records and 2-word (16 B) batched sync records.
#[repr(align(64))]
pub struct TaskRing {
    pub task_id: u32,
    words: Vec<u64>,
    local_cursor: usize,
    flushed_cursor: AtomicU64,
    pending_sync: usize,
    wrapped: bool,
    dropped: u64,
}

impl TaskRing {
    /// Creates a new task ring with capacity rounded to a multiple of 4 `u64` words.
    pub fn new(task_id: u32, word_cap: usize) -> Self {
        let cap = word_cap.max(8) & !3usize;
        Self {
            task_id,
            words: vec![0u64; cap],
            local_cursor: 0,
            flushed_cursor: AtomicU64::new(0),
            pending_sync: 0,
            wrapped: false,
            dropped: 0,
        }
    }

    /// Records a 4-word (32 B) capability, `FsMetaRef`, or cancel event.
    #[inline]
    pub fn record_cap(&mut self, kind: RunEventKind, target_id: u32, seq: u64, arg_hash: u64, value: u64) {
        debug_assert!(!kind.is_compact_sync(), "use record_sync_batched for {:?}", kind);
        if self.local_cursor + 4 > self.words.len() {
            self.wrapped = true;
            self.dropped += 1;
            return;
        }
        let i = self.local_cursor;
        let w0 = ((kind as u64) & 0x7fff) | ((u64::from(target_id)) << 16);
        self.words[i] = w0;
        self.words[i + 1] = seq;
        self.words[i + 2] = arg_hash;
        self.words[i + 3] = value;
        self.local_cursor = i + 4;
        self.flushed_cursor.store(self.local_cursor as u64, Ordering::Release);
        self.pending_sync = 0;
    }

    /// Records a 2-word (16 B) sync event, publishing with `Release` every 64 events.
    #[inline]
    pub fn record_sync_batched(&mut self, kind: RunEventKind, target_id: u32, seq: u64) {
        debug_assert!(kind.is_compact_sync(), "use record_cap for {:?}", kind);
        if self.local_cursor + 2 > self.words.len() {
            self.wrapped = true;
            self.dropped += 1;
            return;
        }
        let i = self.local_cursor;
        let w0 = SYNC_WORD_TAG | ((kind as u64) & 0x7fff) | ((u64::from(target_id)) << 16);
        self.words[i] = w0;
        self.words[i + 1] = seq;
        self.local_cursor = i + 2;
        self.pending_sync += 1;
        if self.pending_sync >= SYNC_BATCH_EVENTS {
            self.flushed_cursor.store(self.local_cursor as u64, Ordering::Release);
            self.pending_sync = 0;
        }
    }

    /// Flushes any pending batched sync events so readers observe them.
    #[inline]
    pub fn flush(&mut self) {
        if self.pending_sync > 0 {
            self.flushed_cursor.store(self.local_cursor as u64, Ordering::Release);
            self.pending_sync = 0;
        }
    }

    /// Total words written and whether wraparound/drops occurred.
    pub fn stats(&self) -> (usize, bool, u64) {
        (self.local_cursor, self.wrapped, self.dropped)
    }

    /// Number of events lost due to bounded ring capacity.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Resets cursors for reusing a pooled task ring across runs without reallocating.
    pub fn reset(&mut self) {
        self.local_cursor = 0;
        self.flushed_cursor.store(0, Ordering::Release);
        self.pending_sync = 0;
        self.wrapped = false;
        self.dropped = 0;
    }

    /// Decodes all flushed 2-word and 4-word records in ring order without losing any entry.
    pub fn decode_all(&self) -> Result<Vec<RunEvent>, ReplayError> {
        let len = self.flushed_cursor.load(Ordering::Acquire) as usize;
        if len > self.words.len() {
            return Err(ReplayError::InvalidTape {
                reason: format!("ring flushed cursor {len} exceeds capacity {}", self.words.len()),
            });
        }
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < len {
            let w0 = self.words[i];
            let is_sync = (w0 & SYNC_WORD_TAG) != 0;
            let raw_kind = (w0 & 0x7fff) as u16;
            let kind = RunEventKind::from_u16(raw_kind).ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("unknown ring event kind {raw_kind} at word {i}"),
            })?;
            if is_sync != kind.is_compact_sync() {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "ring framing mismatch at word {i}: sync_tag={is_sync} for kind {}",
                        kind.as_str()
                    ),
                });
            }
            let target_id = ((w0 >> 16) & 0xffff_ffff) as u32;
            if is_sync {
                if i + 2 > len {
                    return Err(ReplayError::InvalidTape {
                        reason: "truncated 2-word sync record".to_owned(),
                    });
                }
                out.push(RunEvent {
                    task_id: self.task_id,
                    kind,
                    target_id,
                    seq: self.words[i + 1],
                    arg_hash: 0,
                    value: 0,
                });
                i += 2;
            } else {
                if i + 4 > len {
                    return Err(ReplayError::InvalidTape {
                        reason: "truncated 4-word cap record".to_owned(),
                    });
                }
                out.push(RunEvent {
                    task_id: self.task_id,
                    kind,
                    target_id,
                    seq: self.words[i + 1],
                    arg_hash: self.words[i + 2],
                    value: self.words[i + 3],
                });
                i += 4;
            }
        }
        Ok(out)
    }
}

/// Encodes a [`SlimerunArchive`] into the checksummed `SLMRUN01` binary format.
pub fn encode_slimerun_bin(archive: &SlimerunArchive) -> Result<Vec<u8>, ReplayError> {
    if archive.header.version != SLMRUN_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported slimerun version {}", archive.header.version),
        });
    }
    if archive.header.target_triple.len() > MAX_STRING_LEN {
        return Err(ReplayError::InvalidTape {
            reason: "target_triple exceeds MAX_STRING_LEN".to_owned(),
        });
    }
    let mut body = Vec::new();
    body.extend_from_slice(&archive.header.version.to_le_bytes());
    body.extend_from_slice(&archive.header.build_sha256);
    body.extend_from_slice(&archive.header.iface_sha256);
    write_bytes(archive.header.target_triple.as_bytes(), &mut body)?;
    body.extend_from_slice(&archive.header.seed.to_le_bytes());
    body.push(archive.header.fidelity as u8);
    body.push(u8::from(archive.header.portable));
    body.extend_from_slice(&archive.header.ring_tasks.to_le_bytes());
    body.extend_from_slice(&archive.header.ring_bytes_per_task.to_le_bytes());

    body.extend_from_slice(&len_u32(archive.events.len(), "events")?.to_le_bytes());
    for ev in &archive.events {
        body.extend_from_slice(&ev.task_id.to_le_bytes());
        body.extend_from_slice(&(ev.kind as u16).to_le_bytes());
        body.extend_from_slice(&ev.target_id.to_le_bytes());
        body.extend_from_slice(&ev.seq.to_le_bytes());
        body.extend_from_slice(&ev.arg_hash.to_le_bytes());
        body.extend_from_slice(&ev.value.to_le_bytes());
    }

    body.extend_from_slice(&len_u32(archive.fs_refs.len(), "fs_refs")?.to_le_bytes());
    for r in &archive.fs_refs {
        body.extend_from_slice(&r.path_hash.to_le_bytes());
        body.extend_from_slice(&r.dev_inode.to_le_bytes());
        body.extend_from_slice(&r.size.to_le_bytes());
        body.extend_from_slice(&r.mtime_ns.to_le_bytes());
        match r.content_sha256 {
            Some(sha) => {
                body.push(1);
                body.extend_from_slice(&sha);
            }
            None => body.push(0),
        }
        match &r.inline_bytes {
            Some(bytes) => {
                body.push(1);
                write_bytes(bytes, &mut body)?;
            }
            None => body.push(0),
        }
    }

    body.extend_from_slice(&len_u32(archive.snapshots.len(), "snapshots")?.to_le_bytes());
    for sn in &archive.snapshots {
        body.extend_from_slice(&sn.tick.to_le_bytes());
        body.extend_from_slice(&sn.task_id.to_le_bytes());
        body.extend_from_slice(&sn.offset.to_le_bytes());
        write_bytes(&sn.bytes, &mut body)?;
    }

    body.extend_from_slice(&len_u32(archive.payloads.len(), "payloads")?.to_le_bytes());
    for p in &archive.payloads {
        write_bytes(p, &mut body)?;
    }

    match &archive.embedded_tape {
        Some(t) => {
            body.push(1);
            write_bytes(t, &mut body)?;
        }
        None => body.push(0),
    }

    if !archive.gpu_math_modes.is_empty() {
        body.extend_from_slice(SLMRUN_GPU_MODE_TAG);
        body.extend_from_slice(&len_u32(archive.gpu_math_modes.len(), "gpu_math_modes")?.to_le_bytes());
        for rec in &archive.gpu_math_modes {
            validate_gpu_math_mode(rec, archive.header.portable)?;
            write_bytes(rec.kernel_name.as_bytes(), &mut body)?;
            write_bytes(rec.backend.as_bytes(), &mut body)?;
            write_bytes(rec.mode.as_bytes(), &mut body)?;
            body.extend_from_slice(&rec.max_ulps.to_le_bytes());
            write_bytes(rec.device_fingerprint.as_bytes(), &mut body)?;
            write_bytes(rec.shader_sha256.as_bytes(), &mut body)?;
            match &rec.proof_sha256 {
                Some(p) => {
                    body.push(1);
                    write_bytes(p.as_bytes(), &mut body)?;
                }
                None => body.push(0),
            }
        }
    }

    let total = 8 + body.len() + 8;
    if total > MAX_TAPE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("encoded slimerun ({total} B) exceeds MAX_TAPE_BYTES"),
        });
    }
    let csum = fnv1a64(&body);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(SLMRUN_MAGIC);
    out.extend_from_slice(&body);
    out.extend_from_slice(&csum.to_le_bytes());
    Ok(out)
}

fn validate_gpu_math_mode(rec: &GpuMathModeRecord, portable: bool) -> Result<(), ReplayError> {
    let bad = |msg: String| ReplayError::InvalidTape { reason: msg };
    if rec.kernel_name.is_empty()
        || rec.backend.is_empty()
        || rec.device_fingerprint.is_empty()
        || rec.shader_sha256.is_empty()
    {
        return Err(bad("gpu_math_modes record has empty required field".to_owned()));
    }
    if portable && rec.max_ulps > 0 {
        return Err(bad(format!(
            "portable SLMRUN01 archive cannot record inexact GPU mode `{}` (max_ulps={})",
            rec.mode, rec.max_ulps
        )));
    }
    match rec.mode.as_str() {
        "exact" | "exact_portable" => {
            if rec.max_ulps != 0 {
                return Err(bad(format!(
                    "GPU mode `{}` requires max_ulps == 0, got {}",
                    rec.mode, rec.max_ulps
                )));
            }
        }
        "exact_chip_native" | "exact_chip_native_guarded" => {
            if rec.max_ulps != 0 {
                return Err(bad(format!(
                    "GPU mode `{}` requires max_ulps == 0, got {}",
                    rec.mode, rec.max_ulps
                )));
            }
            if !rec.proof_sha256.as_deref().is_some_and(|p| !p.is_empty()) {
                return Err(bad(format!(
                    "GPU mode `{}` requires non-empty proof_sha256",
                    rec.mode
                )));
            }
        }
        other => {
            let parsed = other
                .strip_prefix("within_")
                .and_then(|s| s.strip_suffix("_ulps"))
                .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|d| d.parse::<u32>().ok())
                .filter(|&k| k > 0 && other == format!("within_{k}_ulps"));
            match parsed {
                Some(k) if rec.max_ulps == k => {}
                Some(k) => {
                    return Err(bad(format!(
                        "GPU mode `{other}` requires max_ulps == {k}, got {}",
                        rec.max_ulps
                    )));
                }
                None => {
                    return Err(bad(format!("unknown GPU math mode `{other}`")));
                }
            }
        }
    }
    Ok(())
}

/// Verifies that GPU math modes observed during replay match the recorded `GPUM` trailer.
///
/// Exact portable modes may replay across distinct chips as long as kernel, mode, `max_ulps`,
/// and shader digest match. Chip-native and `@within(k)` modes also require matching backend,
/// device fingerprint, and proof certificate digest.
pub fn check_gpu_math_mode_replay(
    recorded: &[GpuMathModeRecord],
    actual: &[GpuMathModeRecord],
) -> Result<(), ReplayError> {
    if recorded.len() != actual.len() {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "GPU math mode count mismatch: recorded {}, replay observed {}",
                recorded.len(),
                actual.len()
            ),
        });
    }
    for (idx, (rec, act)) in recorded.iter().zip(actual.iter()).enumerate() {
        validate_gpu_math_mode(rec, false)?;
        validate_gpu_math_mode(act, false)?;
        let mismatch = |field: &str, want: &str, got: &str| {
            ReplayError::InvalidTape {
                reason: format!(
                    "GPU math mode mismatch at index {idx} (`{}`): {field} recorded `{want}`, replay observed `{got}`",
                    rec.kernel_name
                ),
            }
        };
        if rec.kernel_name != act.kernel_name {
            return Err(mismatch("kernel_name", &rec.kernel_name, &act.kernel_name));
        }
        if rec.mode != act.mode {
            return Err(mismatch("mode", &rec.mode, &act.mode));
        }
        if rec.max_ulps != act.max_ulps {
            return Err(mismatch(
                "max_ulps",
                &rec.max_ulps.to_string(),
                &act.max_ulps.to_string(),
            ));
        }
        if rec.shader_sha256 != act.shader_sha256 {
            return Err(mismatch("shader_sha256", &rec.shader_sha256, &act.shader_sha256));
        }
        let exact_portable = matches!(rec.mode.as_str(), "exact" | "exact_portable");
        if !exact_portable {
            if rec.backend != act.backend {
                return Err(mismatch("backend", &rec.backend, &act.backend));
            }
            if rec.device_fingerprint != act.device_fingerprint {
                return Err(mismatch(
                    "device_fingerprint",
                    &rec.device_fingerprint,
                    &act.device_fingerprint,
                ));
            }
            if rec.proof_sha256 != act.proof_sha256 {
                return Err(mismatch(
                    "proof_sha256",
                    rec.proof_sha256.as_deref().unwrap_or("<none>"),
                    act.proof_sha256.as_deref().unwrap_or("<none>"),
                ));
            }
        }
    }
    Ok(())
}

/// Decodes and validates a checksummed `SLMRUN01` binary archive.
pub fn decode_slimerun_bin(bytes: &[u8]) -> Result<SlimerunArchive, ReplayError> {
    if bytes.len() > MAX_TAPE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("SLMRUN01 size {} exceeds MAX_TAPE_BYTES ({MAX_TAPE_BYTES})", bytes.len()),
        });
    }
    if bytes.len() < 16 || &bytes[..8] != SLMRUN_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid SLMRUN01 magic header".to_owned(),
        });
    }
    let body = &bytes[8..bytes.len() - 8];
    let want_csum = u64::from_le_bytes(
        bytes[bytes.len() - 8..]
            .try_into()
            .map_err(|_| ReplayError::InvalidTape {
                reason: "missing checksum".to_owned(),
            })?,
    );
    if fnv1a64(body) != want_csum {
        return Err(ReplayError::InvalidTape {
            reason: "SLMRUN01 checksum mismatch".to_owned(),
        });
    }
    let mut c = Cursor { data: body, pos: 0 };
    let version = c.u16()?;
    if version != SLMRUN_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported SLMRUN01 version {version}"),
        });
    }
    let build_sha256 = c.arr32()?;
    let iface_sha256 = c.arr32()?;
    let triple_bytes = c.bytes(MAX_STRING_LEN)?;
    let target_triple = String::from_utf8(triple_bytes).map_err(|_| ReplayError::InvalidTape {
        reason: "invalid UTF-8 in target_triple".to_owned(),
    })?;
    let seed = c.u64()?;
    let fidelity = ReplayFidelity::from_u8(c.u8()?).ok_or_else(|| ReplayError::InvalidTape {
        reason: "invalid fidelity tag".to_owned(),
    })?;
    let portable = match c.u8()? {
        0 => false,
        1 => true,
        other => {
            return Err(ReplayError::InvalidTape {
                reason: format!("invalid SLMRUN01 portable flag {other} (expected 0 or 1)"),
            });
        }
    };
    if portable && fidelity == ReplayFidelity::BoundaryTainted {
        return Err(ReplayError::InvalidTape {
            reason: "boundary_tainted SLMRUN01 archive cannot claim portable=true".to_owned(),
        });
    }
    let ring_tasks = c.u32()?;
    let ring_bytes_per_task = c.u32()?;

    let ev_count = c.u32()? as usize;
    let remaining = c.data.len().saturating_sub(c.pos);
    if ev_count > remaining / 34 {
        return Err(ReplayError::InvalidTape {
            reason: format!("event count {ev_count} exceeds remaining stream bytes ({remaining})"),
        });
    }
    let mut events = Vec::with_capacity(ev_count.min(4096));
    for _ in 0..ev_count {
        let task_id = c.u32()?;
        let kind_raw = c.u16()?;
        let kind = RunEventKind::from_u16(kind_raw).ok_or_else(|| ReplayError::InvalidTape {
            reason: format!("unknown event kind {kind_raw}"),
        })?;
        events.push(RunEvent {
            task_id,
            kind,
            target_id: c.u32()?,
            seq: c.u64()?,
            arg_hash: c.u64()?,
            value: c.u64()?,
        });
    }

    let ref_count = c.u32()? as usize;
    let mut fs_refs = Vec::with_capacity(ref_count.min(1024));
    for _ in 0..ref_count {
        let path_hash = c.u64()?;
        let dev_inode = c.u64()?;
        let size = c.u64()?;
        let mtime_ns = c.u64()?;
        let content_sha256 = if c.u8()? != 0 { Some(c.arr32()?) } else { None };
        let inline_bytes = if c.u8()? != 0 {
            Some(c.bytes(MAX_TAPE_BYTES)?)
        } else {
            None
        };
        fs_refs.push(FsReadRef {
            path_hash,
            dev_inode,
            size,
            mtime_ns,
            content_sha256,
            inline_bytes,
        });
    }

    let snap_count = c.u32()? as usize;
    let mut snapshots = Vec::with_capacity(snap_count.min(256));
    for _ in 0..snap_count {
        snapshots.push(SnapshotChunk {
            tick: c.u64()?,
            task_id: c.u32()?,
            offset: c.u64()?,
            bytes: c.bytes(MAX_TAPE_BYTES)?,
        });
    }

    let pay_count = c.u32()? as usize;
    let mut payloads = Vec::with_capacity(pay_count.min(1024));
    for _ in 0..pay_count {
        payloads.push(c.bytes(MAX_TAPE_BYTES)?);
    }

    let embedded_tape = if c.u8()? != 0 {
        Some(c.bytes(MAX_TAPE_BYTES)?)
    } else {
        None
    };

    let mut gpu_math_modes = Vec::new();
    if c.pos < c.data.len() {
        let tag = c.take(4)?;
        if tag != SLMRUN_GPU_MODE_TAG {
            return Err(ReplayError::InvalidTape {
                reason: "trailing bytes in SLMRUN01 archive".to_owned(),
            });
        }
        let count = c.u32()? as usize;
        let rem = c.data.len().saturating_sub(c.pos);
        if count > rem / 25 {
            return Err(ReplayError::InvalidTape {
                reason: format!("gpu_math_modes count {count} exceeds remaining bytes ({rem})"),
            });
        }
        gpu_math_modes.reserve(count.min(256));
        for _ in 0..count {
            let kernel_name = String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                ReplayError::InvalidTape {
                    reason: "invalid UTF-8 in gpu_math_modes.kernel_name".to_owned(),
                }
            })?;
            let backend = String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                ReplayError::InvalidTape {
                    reason: "invalid UTF-8 in gpu_math_modes.backend".to_owned(),
                }
            })?;
            let mode = String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                ReplayError::InvalidTape {
                    reason: "invalid UTF-8 in gpu_math_modes.mode".to_owned(),
                }
            })?;
            let max_ulps = c.u32()?;
            let device_fingerprint =
                String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                    ReplayError::InvalidTape {
                        reason: "invalid UTF-8 in gpu_math_modes.device_fingerprint".to_owned(),
                    }
                })?;
            let shader_sha256 = String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                ReplayError::InvalidTape {
                    reason: "invalid UTF-8 in gpu_math_modes.shader_sha256".to_owned(),
                }
            })?;
            let proof_sha256 = if c.u8()? != 0 {
                Some(String::from_utf8(c.bytes(MAX_STRING_LEN)?).map_err(|_| {
                    ReplayError::InvalidTape {
                        reason: "invalid UTF-8 in gpu_math_modes.proof_sha256".to_owned(),
                    }
                })?)
            } else {
                None
            };
            let rec = GpuMathModeRecord {
                kernel_name,
                backend,
                mode,
                max_ulps,
                device_fingerprint,
                shader_sha256,
                proof_sha256,
            };
            validate_gpu_math_mode(&rec, portable)?;
            gpu_math_modes.push(rec);
        }
    }

    if c.pos != c.data.len() {
        return Err(ReplayError::InvalidTape {
            reason: "trailing bytes in SLMRUN01 archive".to_owned(),
        });
    }

    Ok(SlimerunArchive {
        header: SlimerunHeader {
            version,
            build_sha256,
            iface_sha256,
            target_triple,
            seed,
            fidelity,
            ring_tasks,
            ring_bytes_per_task,
            portable,
        },
        events,
        fs_refs,
        snapshots,
        payloads,
        embedded_tape,
        gpu_math_modes,
    })
}

/// Deterministic JSON export for `slime query` and agent inspection.
pub fn encode_slimerun_json(archive: &SlimerunArchive) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"format\": \"SLMRUN01\",");
    let _ = writeln!(out, "  \"version\": {},", archive.header.version);
    let _ = writeln!(
        out,
        "  \"target_triple\": \"{}\",",
        json_esc(&archive.header.target_triple)
    );
    let _ = writeln!(out, "  \"seed\": {},", archive.header.seed);
    let _ = writeln!(
        out,
        "  \"fidelity\": \"{}\",",
        archive.header.fidelity.as_str()
    );
    let _ = writeln!(out, "  \"portable\": {},", archive.header.portable);
    let _ = writeln!(out, "  \"build_sha256\": \"{}\",", hex32(&archive.header.build_sha256));
    let _ = writeln!(out, "  \"iface_sha256\": \"{}\",", hex32(&archive.header.iface_sha256));
    let _ = writeln!(out, "  \"event_count\": {},", archive.events.len());
    let _ = writeln!(out, "  \"fs_ref_count\": {},", archive.fs_refs.len());
    let _ = writeln!(out, "  \"snapshot_count\": {},", archive.snapshots.len());
    let _ = writeln!(out, "  \"payload_count\": {},", archive.payloads.len());
    let _ = writeln!(
        out,
        "  \"has_embedded_tape\": {},",
        archive.embedded_tape.is_some()
    );
    out.push_str("  \"events\": [");
    for (i, ev) in archive.events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "\n    {{\"task\": {}, \"kind\": \"{}\", \"target\": {}, \"seq\": {}, \"arg_hash\": {}, \"value\": {}}}",
            ev.task_id,
            ev.kind.as_str(),
            ev.target_id,
            ev.seq,
            ev.arg_hash,
            ev.value
        );
    }
    if !archive.events.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("],\n  \"gpu_math_modes\": [");
    for (i, gm) in archive.gpu_math_modes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let proof_json = match &gm.proof_sha256 {
            Some(p) => format!("\"{}\"", json_esc(p)),
            None => "null".to_owned(),
        };
        let _ = write!(
            out,
            "\n    {{\"kernel\": \"{}\", \"backend\": \"{}\", \"mode\": \"{}\", \"max_ulps\": {}, \"device_fingerprint\": \"{}\", \"shader_sha256\": \"{}\", \"proof_sha256\": {proof_json}}}",
            json_esc(&gm.kernel_name),
            json_esc(&gm.backend),
            json_esc(&gm.mode),
            gm.max_ulps,
            json_esc(&gm.device_fingerprint),
            json_esc(&gm.shader_sha256),
        );
    }
    if !archive.gpu_math_modes.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("]\n}\n");
    out
}

/// Losslessly wraps a `Tape<Value>` inside a `.slimerun` archive.
pub fn slimerun_from_tape(
    tape: &Tape<Value>,
    build_sha256: [u8; 32],
    iface_sha256: [u8; 32],
    target_triple: impl Into<String>,
) -> Result<SlimerunArchive, ReplayError> {
    let raw = encode_tape_bin(tape)?;
    let fidelity = match tape.header.profile {
        DeterminismProfile::Portable => ReplayFidelity::Exact,
        DeterminismProfile::Local | DeterminismProfile::Presentation => {
            ReplayFidelity::LocalFastMath
        }
    };
    let mut archive = SlimerunArchive::new(SlimerunHeader {
        version: SLMRUN_VERSION,
        build_sha256,
        iface_sha256,
        target_triple: target_triple.into(),
        seed: tape.header.seed,
        fidelity,
        ring_tasks: 1,
        ring_bytes_per_task: 64 * 1024,
        portable: tape.header.profile == DeterminismProfile::Portable,
    });
    archive.embedded_tape = Some(raw);
    Ok(archive)
}

/// Extracts the exact original `Tape<Value>` from a `.slimerun` archive.
pub fn tape_from_slimerun(archive: &SlimerunArchive) -> Result<Tape<Value>, ReplayError> {
    let raw = archive
        .embedded_tape
        .as_deref()
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: "slimerun archive has no embedded .tape".to_owned(),
        })?;
    decode_tape_bin(raw)
}

fn len_u32(len: usize, field: &str) -> Result<u32, ReplayError> {
    u32::try_from(len).map_err(|_| ReplayError::InvalidTape {
        reason: format!("{field} length {len} exceeds u32::MAX"),
    })
}

fn write_bytes(bytes: &[u8], out: &mut Vec<u8>) -> Result<(), ReplayError> {
    out.extend_from_slice(&len_u32(bytes.len(), "bytes")?.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "length overflow".to_owned(),
        })?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "truncated SLMRUN01 stream".to_owned(),
            })?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn arr32(&mut self) -> Result<[u8; 32], ReplayError> {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.take(32)?);
        Ok(out)
    }

    fn bytes(&mut self, max_len: usize) -> Result<Vec<u8>, ReplayError> {
        let len = self.u32()? as usize;
        if len > max_len {
            return Err(ReplayError::InvalidTape {
                reason: format!("field length {len} exceeds limit {max_len}"),
            });
        }
        Ok(self.take(len)?.to_vec())
    }
}

fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for &b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_decode_rejects_mismatched_sync_tag_framing() {
        let mut ring = TaskRing::new(0, 16);
        ring.words[0] = SYNC_WORD_TAG | (RunEventKind::CapCall as u64);
        ring.words[1] = 1;
        ring.flushed_cursor.store(2, Ordering::Release);
        assert!(ring.decode_all().is_err());

        ring.words[0] = RunEventKind::ChanSend as u64;
        ring.words[1] = 1;
        ring.words[2] = 0;
        ring.words[3] = 0;
        ring.flushed_cursor.store(4, Ordering::Release);
        assert!(ring.decode_all().is_err());
    }
}
