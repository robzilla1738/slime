//! Portable whole-program state types, S04 task frames, symbolic external handles,
//! logical pointer rebasing, atomic capability rebinding, secret scrubbing, and
//! quiescent epoch-consistent concurrency barrier.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Condvar, Mutex};

use crate::identity::ResourceFamily;
use crate::secret::scrub_secret_spans;
use crate::slimerun::LogicalHandle;
use crate::snapshot::heap::{GpuBufferSnapshot, HeapSnapshot, RelocTarget};
use crate::snapshot::{SnapshotError, SnapshotHeader, FLAG_SECRETS_SCRUBBED};

/// Monotonic runtime counters preserved across snapshot/restore.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeCounters {
    pub tick: u64,
    pub steps: u64,
    pub virtual_now_ns: u64,
    pub alloc_count: u64,
    pub alloc_bytes: u64,
    /// Nonempty owned buffer copies performed in this execution context.
    pub buffer_copies: u64,
    pub free_count: u64,
    pub drop_count: u64,
    pub max_memory_bytes: u64,
    pub reserved_bytes: u64,
    pub next_heap_id: u64,
    pub next_temp_id: u64,
    pub next_shared_id: u64,
    pub next_arena_id: u32,
    pub next_fat_ref_id: u64,
    pub next_sync_id: u64,
    pub task_id: u32,
    pub last_task_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableRefStep {
    Field(u32),
    Index(u64),
    Downcast(u32),
}

/// Logical reference target (never a raw memory pointer or native stack address).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableRefTarget {
    StaticBytes {
        bytes: Vec<u8>,
        steps: Vec<PortableRefStep>,
    },
    Local {
        frame: u64,
        local: u32,
        steps: Vec<PortableRefStep>,
    },
    TableRow {
        owner: Box<PortableRefTarget>,
        slot: u32,
        row_steps: Vec<PortableRefStep>,
    },
    Temp {
        id: u64,
        steps: Vec<PortableRefStep>,
    },
    Heap {
        alloc_id: u64,
        steps: Vec<PortableRefStep>,
    },
    Shared {
        handle: u64,
        steps: Vec<PortableRefStep>,
    },
    ColumnSlice {
        owner: Box<PortableRefTarget>,
        col_idx: u32,
        steps: Vec<PortableRefStep>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableSlotEntry {
    pub gen: u32,
    pub dense_idx: u32,
    pub alive: bool,
    pub exhausted: bool,
}

/// Canonical little-endian SoA column (floats stored as exact IEEE 754 bit patterns).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableColumn {
    Unit(u32),
    Bool(Vec<bool>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    U32(Vec<u32>),
    U64(Vec<u64>),
    F32Bits(Vec<u32>),
    F64Bits(Vec<u64>),
    Vec2Bits(Vec<[u32; 2]>),
    Vec3Bits(Vec<[u32; 3]>),
    Vec4Bits(Vec<[u32; 4]>),
    Mat4Bits(Vec<[u32; 16]>),
    Generic(Vec<PortableValue>),
}

impl PortableColumn {
    pub fn len(&self) -> usize {
        match self {
            Self::Unit(n) => *n as usize,
            Self::Bool(v) => v.len(),
            Self::I32(v) => v.len(),
            Self::I64(v) => v.len(),
            Self::U32(v) => v.len(),
            Self::U64(v) => v.len(),
            Self::F32Bits(v) => v.len(),
            Self::F64Bits(v) => v.len(),
            Self::Vec2Bits(v) => v.len(),
            Self::Vec3Bits(v) => v.len(),
            Self::Vec4Bits(v) => v.len(),
            Self::Mat4Bits(v) => v.len(),
            Self::Generic(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Canonical generational SoA `table<T>` snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableTable {
    pub table_id: u32,
    pub arena_id: u32,
    pub struct_id: Option<u32>,
    pub col_names: Vec<String>,
    pub columns: Vec<PortableColumn>,
    pub slots: Vec<PortableSlotEntry>,
    pub dense_to_slot: Vec<u32>,
    pub free_list: Vec<u32>,
    pub capacity: u32,
    pub alloc_events: u64,
    pub frozen: Option<Vec<u8>>,
}

impl PortableTable {
    /// Verifies every SoA generational handle and free-list invariant.
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.col_names.len() != self.columns.len() {
            return Err(SnapshotError::InvalidData(format!(
                "table {} col_names ({}) != columns ({})",
                self.table_id,
                self.col_names.len(),
                self.columns.len()
            )));
        }
        let n_dense = self.dense_to_slot.len();
        if (self.capacity as usize) < n_dense {
            return Err(SnapshotError::InvalidData(format!(
                "table {} capacity {} < dense len {n_dense}",
                self.table_id, self.capacity
            )));
        }
        for (i, col) in self.columns.iter().enumerate() {
            if col.len() != n_dense {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} column {i} len {} != dense len {n_dense}",
                    self.table_id,
                    col.len()
                )));
            }
        }
        for (idx, s) in self.slots.iter().enumerate() {
            if s.alive && s.exhausted {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} slot {idx} is both alive and exhausted",
                    self.table_id
                )));
            }
            if s.alive && s.gen == 0 {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} alive slot {idx} has generation 0",
                    self.table_id
                )));
            }
        }
        let mut seen_dense = BTreeSet::new();
        for (d, &slot_idx) in self.dense_to_slot.iter().enumerate() {
            let s = self.slots.get(slot_idx as usize).ok_or_else(|| {
                SnapshotError::InvalidData(format!(
                    "table {} dense_to_slot[{d}] = {slot_idx} out of bounds ({})",
                    self.table_id,
                    self.slots.len()
                ))
            })?;
            if !s.alive || s.dense_idx as usize != d {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} slot {slot_idx} disagrees with dense_to_slot[{d}]",
                    self.table_id
                )));
            }
            if !seen_dense.insert(slot_idx) {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} duplicate slot {slot_idx} in dense_to_slot",
                    self.table_id
                )));
            }
        }
        let alive_count = self.slots.iter().filter(|s| s.alive).count();
        if alive_count != n_dense {
            return Err(SnapshotError::InvalidData(format!(
                "table {} alive slot count {alive_count} != dense len {n_dense}",
                self.table_id
            )));
        }
        let mut seen_free = BTreeSet::new();
        for &slot_idx in &self.free_list {
            let s = self.slots.get(slot_idx as usize).ok_or_else(|| {
                SnapshotError::InvalidData(format!(
                    "table {} free_list slot {slot_idx} out of bounds",
                    self.table_id
                ))
            })?;
            if s.alive || s.exhausted {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} free_list slot {slot_idx} is alive or exhausted",
                    self.table_id
                )));
            }
            if !seen_free.insert(slot_idx) {
                return Err(SnapshotError::InvalidData(format!(
                    "table {} duplicate slot {slot_idx} in free_list",
                    self.table_id
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableColumns {
    pub struct_id: Option<u32>,
    pub col_names: Vec<String>,
    pub columns: Vec<PortableColumn>,
    pub len: u32,
    pub capacity: u32,
}

impl PortableColumns {
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.col_names.len() != self.columns.len() {
            return Err(SnapshotError::InvalidData(
                "columns col_names/columns mismatch".to_owned(),
            ));
        }
        if self.capacity < self.len {
            return Err(SnapshotError::InvalidData(
                "columns capacity < len".to_owned(),
            ));
        }
        for (i, col) in self.columns.iter().enumerate() {
            if col.len() != self.len as usize {
                return Err(SnapshotError::InvalidData(format!(
                    "columns col {i} len {} != {}",
                    col.len(),
                    self.len
                )));
            }
        }
        Ok(())
    }
}

/// Canonical pointer-free runtime value (exact float bit patterns preserved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableValue {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32Bits(u32),
    F64Bits(u64),
    Vec2Bits([u32; 2]),
    Vec3Bits([u32; 3]),
    Vec4Bits([u32; 4]),
    Mat4Bits([u32; 16]),
    Struct {
        id: u32,
        fields: Vec<PortableValue>,
    },
    Enum {
        id: u32,
        variant: u32,
        payload: Vec<PortableValue>,
    },
    Tuple(Vec<PortableValue>),
    Array(Vec<PortableValue>),
    Table(PortableTable),
    Columns(PortableColumns),
    ColumnsView {
        owner: Box<PortableRefTarget>,
        fields: Vec<u32>,
        len: u32,
    },
    Handle {
        table_id: u32,
        slot: u32,
        gen: u32,
    },
    Func(u32),
    Ref(PortableRefTarget),
    Slice {
        target: PortableRefTarget,
        start: u64,
        len: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableProjection {
    Field(u32),
    Index(u32),
    Downcast(u32),
    Deref,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortablePlace {
    pub local: u32,
    pub projections: Vec<PortableProjection>,
}

/// Portable active frame on the cactus stack (zero native stack pointers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableFrame {
    pub func_id: u32,
    pub invocation: u64,
    pub span_file: u32,
    pub span_start: u32,
    pub span_end: u32,
    pub locals: Vec<Option<PortableValue>>,
    pub block: u32,
    pub stmt_idx: u32,
    pub dst: Option<PortablePlace>,
    pub ret_block: u32,
    pub is_boundary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableCompactCold {
    pub values: Vec<PortableValue>,
    pub places: Vec<PortablePlace>,
}

/// S04 compact movable parked-task frame buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableCompactFrame {
    pub frame_count: u16,
    pub bytes: Vec<u8>,
    pub cold: Option<PortableCompactCold>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableCompactRef {
    Local { frame: u16, local: u16 },
    Heap(u64),
    Temp(u64),
    Full(PortableRefTarget),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableLockGuard {
    pub lock_id: u64,
    pub heap_id: u64,
    pub frame_depth: u32,
    pub caller_dst_local: Option<u32>,
    pub caller_dst_spill: Option<PortablePlace>,
    pub caller_next: u32,
    pub span_file: u32,
    pub span_start: u32,
    pub span_end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableNetWaitArgs {
    pub listener: u64,
    pub streams: Vec<u64>,
    pub chan: u64,
    pub chan_open: bool,
    pub out_stream: PortableCompactRef,
    pub out_ready: PortableCompactRef,
    pub out_msg: PortableCompactRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableSocketArgs {
    pub cap: String,
    pub method: String,
    pub call_method: String,
    pub call_args: Vec<PortableValue>,
    pub slice_target: Option<(PortableCompactRef, u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableSlotArgs {
    pub task_fn: u32,
    pub on_cancel: Option<u32>,
    pub discard: Option<u32>,
    pub context: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableWaitPayload {
    ChanRecv { out_ref: PortableCompactRef },
    ChanSend { rej_ref: PortableCompactRef },
    LockAcquire,
    LockWith { callback: u32, extra: u64 },
    Socket(PortableSocketArgs),
    NetWait(PortableNetWaitArgs),
    Slot(PortableSlotArgs),
    Join,
    Select(Vec<u64>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableWaitState {
    pub kind: u8,
    pub target: u64,
    pub deadline_ns: u64,
    pub dst: Option<u32>,
    pub dst_spill: Option<PortablePlace>,
    pub next: u32,
    pub span_file: u32,
    pub span_start: u32,
    pub span_end: u32,
    pub payload: PortableWaitPayload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableWaitOutcome {
    RecvItem(PortableValue),
    RecvClosed,
    RecvTimedOut,
    RecvCancelled,
    SendOk,
    SendClosed(PortableValue),
    SendTimedOut(PortableValue),
    SendCancelled(PortableValue),
    LockGranted,
    ScopeJoined(i32),
    SlotAdmitted(u64),
    SocketDoneOk(PortableValue),
    SocketDoneTrap(u32),
    NetWaitDone(u32),
    TimerFired,
    ChanSelectReady(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortablePendingStart {
    pub func_id: u32,
    pub context: u64,
    pub on_cancel: Option<u32>,
    pub discard: Option<u32>,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskRunState {
    Runnable = 0,
    Parked = 1,
    PendingStart = 2,
    Terminal = 3,
}

/// Complete portable task entry (zero native stack bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableTask {
    pub task_id: u32,
    pub parent: Option<u32>,
    pub scope_id: Option<u64>,
    pub base_depth: u32,
    pub top_depth: u32,
    pub started: bool,
    pub terminal: bool,
    pub cancelled: bool,
    pub is_slot_priority: bool,
    pub wait_kind: u8,
    pub saved_frames: Option<PortableCompactFrame>,
    pub wait: Option<PortableWaitState>,
    pub committed: Option<PortableWaitOutcome>,
    pub pending_start: Option<PortablePendingStart>,
    pub lock_guards: Option<Vec<PortableLockGuard>>,
    pub pending_trap: Option<i32>,
    pub polled_at_gen: u64,
}

impl PortableTask {
    pub fn run_state(&self) -> TaskRunState {
        if self.terminal {
            TaskRunState::Terminal
        } else if !self.started {
            TaskRunState::PendingStart
        } else if self.wait.is_some() {
            TaskRunState::Parked
        } else {
            TaskRunState::Runnable
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableSchedScope {
    pub owner_task: u32,
    pub limit: Option<u64>,
    pub running_limit: Option<u64>,
    pub live: u64,
    pub admitted: u64,
    pub cancelled: bool,
    pub traps: BTreeMap<u32, i32>,
    pub child_tasks: Vec<u32>,
    pub pending_admission: Vec<u32>,
    pub join_waiters: Vec<u32>,
    pub cleanups: Vec<(u32, u32, u64)>,
    pub cleanups_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableScheduler {
    pub root_task: u32,
    pub active_task: u32,
    pub tasks: BTreeMap<u32, PortableTask>,
    pub scopes: BTreeMap<u64, PortableSchedScope>,
    pub ready: Vec<u32>,
    pub priority_ready: Vec<u32>,
    pub timers: Vec<(u64, u32, u8)>,
    pub net_waiters: Vec<u32>,
    pub chan_net_waiters: BTreeMap<u64, Vec<u32>>,
    pub net_progress_gen: u64,
    pub quantum_yielded: Vec<u32>,
    pub virtual_now_ns: u64,
    pub yield_quantum: u64,
    pub next_inline_scope: u64,
    pub resume_active: bool,
    pub quantum_end: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableChan {
    pub cap: u64,
    pub closed: bool,
    pub buf: Vec<PortableValue>,
    pub recv_waiters: Vec<u32>,
    pub send_waiters: Vec<(u32, PortableValue)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableLock {
    pub locked: bool,
    pub owner: Option<u32>,
    pub value: PortableValue,
    pub waiters: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortableTaskScope {
    pub limit: Option<u64>,
    pub running_limit: Option<u64>,
    pub failed: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtomicSnapshot {
    U64(u64),
    Bool(bool),
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOpenMode {
    Read = 0,
    Write = 1,
    ReadWrite = 2,
    Append = 3,
}

impl FileOpenMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Read),
            1 => Some(Self::Write),
            2 => Some(Self::ReadWrite),
            3 => Some(Self::Append),
            _ => None,
        }
    }
}

/// Symbolic external handle description — NEVER holds a raw OS fd, SOCKET, or pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalEffectKind {
    File {
        path_key: String,
        mode: FileOpenMode,
        cursor: u64,
        content_sha256: Option<[u8; 32]>,
    },
    TcpListen {
        bind_addr: String,
        backlog: u32,
    },
    TcpStream {
        peer_key: String,
        local_key: Option<String>,
        protocol: String,
        tls_sni: Option<String>,
        pending_read_len: u32,
    },
    HttpRequest {
        method: String,
        target: String,
        request_id: u64,
        headers_sha256: [u8; 32],
    },
    DatabaseConn {
        dsn_key: String,
        tx_epoch: u64,
        read_only: bool,
    },
    TimerSource {
        virtual_epoch_ns: u64,
        interval_ns: Option<u64>,
    },
    RandomStream {
        seed: u64,
        consumed_bytes: u64,
    },
    Custom {
        capability: String,
        operation: String,
        args_payload: Vec<u8>,
    },
}

/// Lifecycle state of an external handle effect request at snapshot time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectState {
    Open,
    PendingRead,
    PendingWrite,
    Committed { receipt_sha256: [u8; 32] },
    Closed,
}

/// Explicit policy enforced when rebinding an external handle on restore.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebindPolicy {
    RequireExactIdentity = 0,
    ReopenWithCapability = 1,
    ReplayFromReceipt = 2,
    RejectOnRestore = 3,
}

impl RebindPolicy {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::RequireExactIdentity),
            1 => Some(Self::ReopenWithCapability),
            2 => Some(Self::ReplayFromReceipt),
            3 => Some(Self::RejectOnRestore),
            _ => None,
        }
    }
}

/// External handle saved purely as a symbolic capability/effect request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalEffectRequest {
    pub logical_handle: LogicalHandle,
    pub family: ResourceFamily,
    pub kind: ExternalEffectKind,
    pub idempotency_key: String,
    pub state: EffectState,
    pub rebind_policy: RebindPolicy,
}

impl ExternalEffectRequest {
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.logical_handle.generation == 0 || self.logical_handle.slot == 0 {
            return Err(SnapshotError::RawHandleForbidden(
                "logical handle generation and slot must both be >= 1".to_owned(),
            ));
        }
        if self.idempotency_key.is_empty() {
            return Err(SnapshotError::InvalidData(
                "external effect request requires non-empty idempotency_key".to_owned(),
            ));
        }
        match &self.kind {
            ExternalEffectKind::File { path_key, .. }
                if path_key.is_empty() || path_key.contains('\0') =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "file effect requires non-empty NUL-free symbolic path_key".to_owned(),
                ));
            }
            ExternalEffectKind::TcpListen { bind_addr, .. }
                if bind_addr.is_empty() || bind_addr.contains('\0') =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "tcp listener effect requires non-empty NUL-free symbolic bind_addr".to_owned(),
                ));
            }
            ExternalEffectKind::TcpStream {
                peer_key,
                local_key,
                tls_sni,
                ..
            } if peer_key.is_empty()
                || peer_key.contains('\0')
                || local_key.as_deref().is_some_and(|s| s.contains('\0'))
                || tls_sni.as_deref().is_some_and(|s| s.contains('\0')) =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "tcp stream effect requires non-empty NUL-free symbolic addresses".to_owned(),
                ));
            }
            ExternalEffectKind::DatabaseConn { dsn_key, .. }
                if dsn_key.is_empty() || dsn_key.contains('\0') =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "db effect requires non-empty NUL-free symbolic dsn_key".to_owned(),
                ));
            }
            ExternalEffectKind::HttpRequest { method, target, .. }
                if method.is_empty()
                    || target.is_empty()
                    || method.contains('\0')
                    || target.contains('\0') =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "http request effect requires non-empty NUL-free method and target".to_owned(),
                ));
            }
            ExternalEffectKind::Custom {
                capability,
                operation,
                ..
            } if capability.is_empty()
                || operation.is_empty()
                || capability.contains('\0')
                || operation.contains('\0') =>
            {
                return Err(SnapshotError::RawHandleForbidden(
                    "custom effect requires non-empty NUL-free capability and operation".to_owned(),
                ));
            }
            _ => {}
        }
        if self.idempotency_key.contains('\0') {
            return Err(SnapshotError::InvalidData(
                "external effect idempotency_key must not contain NUL".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Caller-supplied capability provider authorizing & rebinding external effects on restore.
pub trait CapabilityRebinder {
    fn expected_epoch(&self) -> u64;
    fn rebind(&mut self, req: &ExternalEffectRequest) -> Result<LogicalHandle, SnapshotError>;
}

/// Last issued key and idle or leased handles. Keys are program-visible
/// integers, so rebasing internal resources never renumbers them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortableHandles {
    pub last_key: u64,
    pub slots: BTreeMap<u64, (u32, Option<PortableValue>)>,
}

/// Complete portable snapshot of a running Slime program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramSnapshot {
    pub header: SnapshotHeader,
    pub counters: RuntimeCounters,
    pub heap: HeapSnapshot,
    pub tables: Vec<PortableTable>,
    pub globals: Vec<PortableValue>,
    pub frames: Vec<PortableFrame>,
    pub temp_cells: BTreeMap<u64, PortableValue>,
    pub heap_cells: BTreeMap<u64, PortableValue>,
    pub shared_cells: BTreeMap<u64, (u64, u64, Option<PortableValue>)>,
    pub borrowed_fat_refs: BTreeMap<u64, PortableRefTarget>,
    pub fat_cell_vtables: BTreeMap<u64, u32>,
    pub atomics: BTreeMap<u64, AtomicSnapshot>,
    pub chans: BTreeMap<u64, PortableChan>,
    pub typed_handles: PortableHandles,
    pub locks: BTreeMap<u64, PortableLock>,
    pub task_scopes: BTreeMap<u64, PortableTaskScope>,
    pub scheduler: Option<PortableScheduler>,
    pub gpu_buffers: Vec<GpuBufferSnapshot>,
    pub effects: Vec<ExternalEffectRequest>,
    pub stdout: String,
}

impl ProgramSnapshot {
    /// Validates all structural, portability, table, heap, GPU, effect, and reference invariants.
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.header.version != crate::snapshot::SNAPSHOT_VERSION {
            return Err(SnapshotError::UnsupportedVersion(self.header.version));
        }
        if (self.header.flags & !crate::snapshot::KNOWN_FLAGS_MASK) != 0 {
            return Err(SnapshotError::UnknownFlags(self.header.flags));
        }
        if self.header.is_portable() && self.header.fidelity != crate::slimerun::ReplayFidelity::Exact {
            return Err(SnapshotError::PortabilityViolation(format!(
                "portable snapshot cannot have fidelity {:?}",
                self.header.fidelity
            )));
        }
        if self.header.is_delta() && self.header.parent_snapshot_id == 0 {
            return Err(SnapshotError::BaseMismatch(
                "delta snapshot flag set with parent_snapshot_id == 0".to_owned(),
            ));
        }
        if !self.header.is_delta() && self.header.parent_snapshot_id != 0 {
            return Err(SnapshotError::BaseMismatch(
                "full snapshot must have parent_snapshot_id == 0".to_owned(),
            ));
        }
        if !self.header.is_delta() && self.heap.base_snapshot_id != 0 {
            return Err(SnapshotError::BaseMismatch(format!(
                "full snapshot must have heap.base_snapshot_id == 0, got {}",
                self.heap.base_snapshot_id
            )));
        }
        if self.header.is_delta() && self.heap.base_snapshot_id != self.header.parent_snapshot_id {
            return Err(SnapshotError::BaseMismatch(format!(
                "delta heap.base_snapshot_id {} != parent_snapshot_id {}",
                self.heap.base_snapshot_id, self.header.parent_snapshot_id
            )));
        }
        self.heap.validate()?;
        let mut table_ids = BTreeSet::new();
        for t in &self.tables {
            t.validate()?;
            if !table_ids.insert(t.table_id) {
                return Err(SnapshotError::InvalidData(format!(
                    "duplicate table_id {}",
                    t.table_id
                )));
            }
        }
        let mut gpu_ids = BTreeSet::new();
        for g in &self.gpu_buffers {
            g.validate()?;
            if !gpu_ids.insert(g.buffer_id) {
                return Err(SnapshotError::InvalidData(format!(
                    "duplicate GPU buffer_id {}",
                    g.buffer_id
                )));
            }
            if g.base_snapshot_id != 0 && !self.header.is_delta() {
                return Err(SnapshotError::BaseMismatch(format!(
                    "full snapshot contains delta GPU buffer {}",
                    g.buffer_id
                )));
            }
            if self.header.is_delta()
                && g.base_snapshot_id != 0
                && g.base_snapshot_id != self.header.parent_snapshot_id
            {
                return Err(SnapshotError::BaseMismatch(format!(
                    "delta GPU buffer {} base_snapshot_id {} != parent_snapshot_id {}",
                    g.buffer_id, g.base_snapshot_id, self.header.parent_snapshot_id
                )));
            }
        }
        let mut effect_handles = BTreeSet::new();
        let mut idem_keys = BTreeSet::new();
        for e in &self.effects {
            e.validate()?;
            if !effect_handles.insert(e.logical_handle.pack()) {
                return Err(SnapshotError::RawHandleForbidden(format!(
                    "duplicate logical effect handle {}",
                    e.logical_handle.label()
                )));
            }
            if !idem_keys.insert(e.idempotency_key.as_str()) {
                return Err(SnapshotError::InvalidData(format!(
                    "duplicate effect idempotency_key `{}`",
                    e.idempotency_key
                )));
            }
        }
        let obj_ids: BTreeSet<u64> = self.heap.objects.iter().map(|o| o.alloc_id).collect();
        for obj in &self.heap.objects {
            for rel in &obj.relocations {
                match &rel.target {
                    RelocTarget::HeapAlloc(target) => {
                        if !obj_ids.contains(target) {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} references missing alloc {target}",
                                obj.alloc_id
                            )));
                        }
                    }
                    RelocTarget::TaskFrame { task_id, .. } => {
                        let Ok(tid_u32) = u32::try_from(*task_id) else {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} task_id {task_id} exceeds u32 range",
                                obj.alloc_id
                            )));
                        };
                        let ok = self
                            .scheduler
                            .as_ref()
                            .is_some_and(|s| s.tasks.contains_key(&tid_u32));
                        if !ok {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} references missing task {task_id}",
                                obj.alloc_id
                            )));
                        }
                    }
                    RelocTarget::TableHandle { table_id, slot, gen } => {
                        if *gen == 0 {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} has zero-generation handle for table {table_id}",
                                obj.alloc_id
                            )));
                        }
                        if let Some(t) = self.tables.iter().find(|t| t.table_id == *table_id) {
                            let alive = t
                                .slots
                                .get(*slot as usize)
                                .is_some_and(|s| s.alive && s.gen == *gen);
                            if !alive {
                                return Err(SnapshotError::DanglingReference(format!(
                                    "heap alloc {} references dead/stale handle ({table_id}:{slot}:{gen})",
                                    obj.alloc_id
                                )));
                            }
                        } else {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} references missing table {table_id}",
                                obj.alloc_id
                            )));
                        }
                    }
                    RelocTarget::GpuBuffer(bid) => {
                        if !gpu_ids.contains(bid) {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} references missing GPU buffer {bid}",
                                obj.alloc_id
                            )));
                        }
                    }
                    RelocTarget::ExternalEffect(h) => {
                        if !effect_handles.contains(&h.pack()) {
                            return Err(SnapshotError::DanglingReference(format!(
                                "heap alloc {} references missing external effect {}",
                                obj.alloc_id,
                                h.label()
                            )));
                        }
                    }
                }
            }
        }
        if let Some(ref sched) = self.scheduler {
            if !sched.tasks.contains_key(&sched.root_task) {
                return Err(SnapshotError::DanglingReference(format!(
                    "scheduler root_task {} missing",
                    sched.root_task
                )));
            }
            if !sched.tasks.contains_key(&sched.active_task) {
                return Err(SnapshotError::DanglingReference(format!(
                    "scheduler active_task {} missing",
                    sched.active_task
                )));
            }
            for (&tid, t) in &sched.tasks {
                if t.wait_kind > 9 {
                    return Err(SnapshotError::InvalidData(format!(
                        "task {tid} invalid wait_kind {}",
                        t.wait_kind
                    )));
                }
                if let Some(p) = t.parent {
                    if !sched.tasks.contains_key(&p) {
                        return Err(SnapshotError::DanglingReference(format!(
                            "task {tid} parent {p} missing"
                        )));
                    }
                }
                if let Some(sid) = t.scope_id {
                    if !sched.scopes.contains_key(&sid) {
                        return Err(SnapshotError::DanglingReference(format!(
                            "task {tid} scope {sid} missing"
                        )));
                    }
                }
                if let Some(ref cf) = t.saved_frames {
                    crate::snapshot::vm_bridge::validate_compact_frame(cf)?;
                }
                if let Some(ref w) = t.wait {
                    match &w.payload {
                        PortableWaitPayload::ChanRecv { .. }
                        | PortableWaitPayload::ChanSend { .. } => {
                            if !self.chans.contains_key(&w.target) {
                                return Err(SnapshotError::DanglingReference(format!(
                                    "task {tid} wait references missing channel {}",
                                    w.target
                                )));
                            }
                        }
                        PortableWaitPayload::LockAcquire | PortableWaitPayload::LockWith { .. } => {
                            if !self.locks.contains_key(&w.target) {
                                return Err(SnapshotError::DanglingReference(format!(
                                    "task {tid} wait references missing lock {}",
                                    w.target
                                )));
                            }
                        }
                        PortableWaitPayload::NetWait(args) => {
                            if !self.chans.contains_key(&args.chan) {
                                return Err(SnapshotError::DanglingReference(format!(
                                    "task {tid} net wait references missing channel {}",
                                    args.chan
                                )));
                            }
                        }
                        PortableWaitPayload::Slot(_) | PortableWaitPayload::Join => {
                            if !sched.scopes.contains_key(&w.target) {
                                return Err(SnapshotError::DanglingReference(format!(
                                    "task {tid} wait references missing scope {}",
                                    w.target
                                )));
                            }
                        }
                        PortableWaitPayload::Select(chans) => {
                            for &ch in chans {
                                if ch != 0 && !self.chans.contains_key(&ch) {
                                    return Err(SnapshotError::DanglingReference(format!(
                                        "task {tid} select wait references missing channel {ch}"
                                    )));
                                }
                            }
                        }
                        PortableWaitPayload::Socket(_) => {}
                    }
                }
                if let Some(ref gs) = t.lock_guards {
                    for g in gs {
                        if !self.locks.contains_key(&g.lock_id) {
                            return Err(SnapshotError::DanglingReference(format!(
                                "task {tid} lock_guard references missing lock {}",
                                g.lock_id
                            )));
                        }
                        if !self.heap_cells.contains_key(&g.heap_id)
                            && !obj_ids.contains(&g.heap_id)
                        {
                            return Err(SnapshotError::DanglingReference(format!(
                                "task {tid} lock_guard references missing heap_id {}",
                                g.heap_id
                            )));
                        }
                    }
                }
            }
            for &tid in sched
                .ready
                .iter()
                .chain(&sched.priority_ready)
                .chain(&sched.net_waiters)
                .chain(&sched.quantum_yielded)
            {
                if !sched.tasks.contains_key(&tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "scheduler queue references missing task {tid}"
                    )));
                }
            }
            for (&cid, waiters) in &sched.chan_net_waiters {
                if !self.chans.contains_key(&cid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "chan_net_waiters references missing channel {cid}"
                    )));
                }
                for &tid in waiters {
                    if !sched.tasks.contains_key(&tid) {
                        return Err(SnapshotError::DanglingReference(format!(
                            "chan_net_waiters references missing task {tid}"
                        )));
                    }
                }
            }
            for (&sid, sc) in &sched.scopes {
                if !sched.tasks.contains_key(&sc.owner_task) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "scope {sid} owner_task {} missing",
                        sc.owner_task
                    )));
                }
                for &tid in sc
                    .child_tasks
                    .iter()
                    .chain(&sc.pending_admission)
                    .chain(&sc.join_waiters)
                    .chain(sc.traps.keys())
                {
                    if !sched.tasks.contains_key(&tid) {
                        return Err(SnapshotError::DanglingReference(format!(
                            "scope {sid} references missing task {tid}"
                        )));
                    }
                }
                for &(tid, _, _) in &sc.cleanups {
                    if !sched.tasks.contains_key(&tid) {
                        return Err(SnapshotError::DanglingReference(format!(
                            "scope {sid} cleanup references missing task {tid}"
                        )));
                    }
                }
            }
            for &(_, tid, kind) in &sched.timers {
                if kind > 9 || !sched.tasks.contains_key(&tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "scheduler timer references invalid task {tid} or kind {kind}"
                    )));
                }
            }
        }
        // Check channel and lock task references even when scheduler is None.
        let has_task = |tid: u32| -> bool {
            self.scheduler
                .as_ref()
                .is_some_and(|s| s.tasks.contains_key(&tid))
        };
        for (&cid, ch) in &self.chans {
            for &tid in &ch.recv_waiters {
                if !has_task(tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "chan {cid} recv_waiter references missing task {tid}"
                    )));
                }
            }
            for &(tid, _) in &ch.send_waiters {
                if !has_task(tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "chan {cid} send_waiter references missing task {tid}"
                    )));
                }
            }
        }
        for (&key, (tag, value)) in &self.typed_handles.slots {
            if key == 0 || key > self.typed_handles.last_key || *tag == 0
                || value.as_ref().is_some_and(|v| !matches!(v, PortableValue::Enum { variant: 1, payload, .. } if payload.len() == 1))
            {
                return Err(SnapshotError::InvalidData(format!("invalid typed handle {key}")));
            }
        }
        for (&lid, lk) in &self.locks {
            if let Some(tid) = lk.owner {
                if !has_task(tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "lock {lid} owner references missing task {tid}"
                    )));
                }
            }
            for &tid in &lk.waiters {
                if !has_task(tid) {
                    return Err(SnapshotError::DanglingReference(format!(
                        "lock {lid} waiter references missing task {tid}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Rewrites all logical IDs/pointers in this snapshot using `remap`, rejecting collisions
    /// (including collisions with surviving unmapped IDs) and leaving zero dangling references.
    pub fn rebase(&self, remap: &IdRemap) -> Result<ProgramSnapshot, SnapshotError> {
        remap.validate_bijective_against(self)?;
        let mut out = self.clone();

        for obj in &mut out.heap.objects {
            if let Some(&n) = remap.heap_allocs.get(&obj.alloc_id) {
                obj.alloc_id = n;
            }
            for rel in &mut obj.relocations {
                rel.target = match rel.target {
                    RelocTarget::HeapAlloc(a) => {
                        RelocTarget::HeapAlloc(*remap.heap_allocs.get(&a).unwrap_or(&a))
                    }
                    RelocTarget::TaskFrame {
                        task_id,
                        frame,
                        local,
                    } => {
                        let tid_u32 = u32::try_from(task_id).map_err(|_| {
                            SnapshotError::DanglingReference(format!(
                                "heap alloc {} task_id {task_id} exceeds u32 range",
                                obj.alloc_id
                            ))
                        })?;
                        let nt = u64::from(*remap.tasks.get(&tid_u32).unwrap_or(&tid_u32));
                        RelocTarget::TaskFrame {
                            task_id: nt,
                            frame,
                            local,
                        }
                    }
                    RelocTarget::TableHandle {
                        table_id,
                        slot,
                        gen,
                    } => RelocTarget::TableHandle {
                        table_id: *remap.tables.get(&table_id).unwrap_or(&table_id),
                        slot,
                        gen,
                    },
                    RelocTarget::GpuBuffer(b) => {
                        RelocTarget::GpuBuffer(*remap.gpu_buffers.get(&b).unwrap_or(&b))
                    }
                    RelocTarget::ExternalEffect(h) => {
                        RelocTarget::ExternalEffect(*remap.effects.get(&h).unwrap_or(&h))
                    }
                };
            }
        }
        for t in &mut out.tables {
            if let Some(&nt) = remap.tables.get(&t.table_id) {
                t.table_id = nt;
            }
            for col in &mut t.columns {
                rewrite_column(col, remap);
            }
        }
        for g in &mut out.gpu_buffers {
            if let Some(&nb) = remap.gpu_buffers.get(&g.buffer_id) {
                g.buffer_id = nb;
            }
        }
        for e in &mut out.effects {
            if let Some(&nh) = remap.effects.get(&e.logical_handle) {
                e.logical_handle = nh;
            }
        }
        for v in &mut out.globals {
            rewrite_value(v, remap);
        }
        for fr in &mut out.frames {
            for l in fr.locals.iter_mut().flatten() {
                rewrite_value(l, remap);
            }
        }
        out.temp_cells = out
            .temp_cells
            .into_iter()
            .map(|(k, mut v)| {
                rewrite_value(&mut v, remap);
                (*remap.temps.get(&k).unwrap_or(&k), v)
            })
            .collect();
        out.heap_cells = out
            .heap_cells
            .into_iter()
            .map(|(k, mut v)| {
                rewrite_value(&mut v, remap);
                (*remap.heap_allocs.get(&k).unwrap_or(&k), v)
            })
            .collect();
        out.shared_cells = out
            .shared_cells
            .into_iter()
            .map(|(k, (a, b, mut v))| {
                if let Some(ref mut val) = v {
                    rewrite_value(val, remap);
                }
                (*remap.shared.get(&k).unwrap_or(&k), (a, b, v))
            })
            .collect();
        out.borrowed_fat_refs = out
            .borrowed_fat_refs
            .into_iter()
            .map(|(k, mut rt)| {
                rewrite_ref_target(&mut rt, remap);
                (k, rt)
            })
            .collect();
        out.fat_cell_vtables = out
            .fat_cell_vtables
            .into_iter()
            .map(|(k, v)| (*remap.heap_allocs.get(&k).unwrap_or(&k), v))
            .collect();
        out.chans = out
            .chans
            .into_iter()
            .map(|(cid, mut c)| {
                for v in &mut c.buf {
                    rewrite_value(v, remap);
                }
                for tid in &mut c.recv_waiters {
                    *tid = *remap.tasks.get(tid).unwrap_or(tid);
                }
                for (tid, v) in &mut c.send_waiters {
                    *tid = *remap.tasks.get(tid).unwrap_or(tid);
                    rewrite_value(v, remap);
                }
                (*remap.chans.get(&cid).unwrap_or(&cid), c)
            })
            .collect();
        for (_, value) in out.typed_handles.slots.values_mut() {
            if let Some(value) = value {
                rewrite_value(value, remap);
            }
        }
        out.locks = out
            .locks
            .into_iter()
            .map(|(lid, mut l)| {
                l.owner = l.owner.map(|t| *remap.tasks.get(&t).unwrap_or(&t));
                rewrite_value(&mut l.value, remap);
                for tid in &mut l.waiters {
                    *tid = *remap.tasks.get(tid).unwrap_or(tid);
                }
                (*remap.locks.get(&lid).unwrap_or(&lid), l)
            })
            .collect();
        out.task_scopes = out
            .task_scopes
            .into_iter()
            .map(|(sid, s)| (*remap.scopes.get(&sid).unwrap_or(&sid), s))
            .collect();
        if let Some(ref mut s) = out.scheduler {
            s.root_task = *remap.tasks.get(&s.root_task).unwrap_or(&s.root_task);
            s.active_task = *remap.tasks.get(&s.active_task).unwrap_or(&s.active_task);
            s.tasks = s
                .tasks
                .clone()
                .into_iter()
                .map(|(tid, mut t)| {
                    t.parent = t.parent.map(|p| *remap.tasks.get(&p).unwrap_or(&p));
                    t.scope_id = t.scope_id.map(|sc| *remap.scopes.get(&sc).unwrap_or(&sc));
                    if let Some(ref mut cf) = t.saved_frames {
                        *cf = crate::snapshot::vm_bridge::rebase_compact_frame(cf, remap)?;
                    }
                    if let Some(ref mut w) = t.wait {
                        rewrite_wait_state(w, remap);
                    }
                    if let Some(ref mut o) = t.committed {
                        rewrite_wait_outcome(o, remap);
                    }
                    if let Some(ref mut gs) = t.lock_guards {
                        for g in gs {
                            g.lock_id = *remap.locks.get(&g.lock_id).unwrap_or(&g.lock_id);
                            g.heap_id = *remap.heap_allocs.get(&g.heap_id).unwrap_or(&g.heap_id);
                        }
                    }
                    Ok((*remap.tasks.get(&tid).unwrap_or(&tid), t))
                })
                .collect::<Result<_, SnapshotError>>()?;
            s.scopes = s
                .scopes
                .clone()
                .into_iter()
                .map(|(sid, mut sc)| {
                    sc.owner_task = *remap.tasks.get(&sc.owner_task).unwrap_or(&sc.owner_task);
                    sc.traps = sc
                        .traps
                        .into_iter()
                        .map(|(t, rc)| (*remap.tasks.get(&t).unwrap_or(&t), rc))
                        .collect();
                    for t in &mut sc.child_tasks {
                        *t = *remap.tasks.get(t).unwrap_or(t);
                    }
                    for t in &mut sc.pending_admission {
                        *t = *remap.tasks.get(t).unwrap_or(t);
                    }
                    for t in &mut sc.join_waiters {
                        *t = *remap.tasks.get(t).unwrap_or(t);
                    }
                    for (t, _, _) in &mut sc.cleanups {
                        *t = *remap.tasks.get(t).unwrap_or(t);
                    }
                    (*remap.scopes.get(&sid).unwrap_or(&sid), sc)
                })
                .collect();
            for t in &mut s.ready {
                *t = *remap.tasks.get(t).unwrap_or(t);
            }
            for t in &mut s.priority_ready {
                *t = *remap.tasks.get(t).unwrap_or(t);
            }
            for (_, t, _) in &mut s.timers {
                *t = *remap.tasks.get(t).unwrap_or(t);
            }
            for t in &mut s.net_waiters {
                *t = *remap.tasks.get(t).unwrap_or(t);
            }
            s.chan_net_waiters = s
                .chan_net_waiters
                .clone()
                .into_iter()
                .map(|(cid, mut ts)| {
                    for t in &mut ts {
                        *t = *remap.tasks.get(t).unwrap_or(t);
                    }
                    (*remap.chans.get(&cid).unwrap_or(&cid), ts)
                })
                .collect();
            for t in &mut s.quantum_yielded {
                *t = *remap.tasks.get(t).unwrap_or(t);
            }
        }
        out.counters.task_id = *remap.tasks.get(&out.counters.task_id).unwrap_or(&out.counters.task_id);
        out.counters.next_heap_id = out
            .counters
            .next_heap_id
            .max(out.heap_cells.keys().copied().max().unwrap_or(0).saturating_add(1))
            .max(out.heap.objects.iter().map(|o| o.alloc_id).max().unwrap_or(0).saturating_add(1));
        out.counters.next_temp_id = out
            .counters
            .next_temp_id
            .max(out.temp_cells.keys().copied().max().unwrap_or(0).saturating_add(1));
        out.counters.next_shared_id = out
            .counters
            .next_shared_id
            .max(out.shared_cells.keys().copied().max().unwrap_or(0).saturating_add(1));
        let max_arena = max_arena_id(&out);
        out.counters.next_arena_id = out
            .counters
            .next_arena_id
            .max(max_arena.saturating_add(1));
        out.counters.next_sync_id = out
            .counters
            .next_sync_id
            .max(out.chans.keys().copied().max().unwrap_or(0).saturating_add(1))
            .max(out.locks.keys().copied().max().unwrap_or(0).saturating_add(1))
            .max(out.atomics.keys().copied().max().unwrap_or(0).saturating_add(1))
            .max(out.task_scopes.keys().copied().max().unwrap_or(0).saturating_add(1));
        if let Some(ref s) = out.scheduler {
            out.counters.last_task_id = out
                .counters
                .last_task_id
                .max(s.tasks.keys().copied().max().unwrap_or(0));
        }
        out.validate()?;
        Ok(out)
    }
}

/// Mapping table used to rewrite all logical pointers/IDs when loading onto a new runtime.
/// Note: `tables` remaps `TableInstance::table_id` (and `RelocTarget::TableHandle::table_id`);
/// `TableInstance::arena_id` and `PortableValue::Handle::table_id` stay preserved in the arena
/// namespace so existing table handles remain attached to their table instance.
#[derive(Clone, Debug, Default)]
pub struct IdRemap {
    pub heap_allocs: BTreeMap<u64, u64>,
    pub temps: BTreeMap<u64, u64>,
    pub shared: BTreeMap<u64, u64>,
    pub tasks: BTreeMap<u32, u32>,
    pub scopes: BTreeMap<u64, u64>,
    pub chans: BTreeMap<u64, u64>,
    pub locks: BTreeMap<u64, u64>,
    pub tables: BTreeMap<u32, u32>,
    pub gpu_buffers: BTreeMap<u64, u64>,
    pub effects: BTreeMap<LogicalHandle, LogicalHandle>,
}

impl IdRemap {
    fn check_injective<T: Ord + std::fmt::Debug>(
        map: &BTreeMap<T, T>,
        label: &str,
    ) -> Result<(), SnapshotError> {
        let mut seen = BTreeSet::new();
        for dst in map.values() {
            if !seen.insert(dst) {
                return Err(SnapshotError::InvalidData(format!(
                    "non-injective {label} remap targeting {dst:?}"
                )));
            }
        }
        Ok(())
    }

    fn check_bijection_on<T: Ord + Copy + std::fmt::Debug>(
        map: &BTreeMap<T, T>,
        existing: impl IntoIterator<Item = T>,
        label: &str,
    ) -> Result<(), SnapshotError> {
        Self::check_injective(map, label)?;
        if map.is_empty() {
            return Ok(());
        }
        let surviving: BTreeSet<T> = existing
            .into_iter()
            .filter(|id| !map.contains_key(id))
            .collect();
        for dst in map.values() {
            if surviving.contains(dst) {
                return Err(SnapshotError::InvalidData(format!(
                    "{label} remap target {dst:?} collides with surviving unmapped id"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_bijective(&self) -> Result<(), SnapshotError> {
        Self::check_injective(&self.heap_allocs, "heap_alloc")?;
        Self::check_injective(&self.temps, "temp")?;
        Self::check_injective(&self.shared, "shared")?;
        Self::check_injective(&self.tasks, "task")?;
        Self::check_injective(&self.scopes, "scope")?;
        Self::check_injective(&self.chans, "chan")?;
        Self::check_injective(&self.locks, "lock")?;
        Self::check_injective(&self.tables, "table")?;
        Self::check_injective(&self.gpu_buffers, "gpu_buffer")?;
        if self.gpu_buffers.values().any(|&id| id == 0) {
            return Err(SnapshotError::InvalidData(
                "gpu_buffer remap target 0 is reserved".to_owned(),
            ));
        }
        Self::check_injective(&self.effects, "effect")?;
        if self
            .effects
            .values()
            .any(|h| h.generation == 0 || h.slot == 0)
        {
            return Err(SnapshotError::RawHandleForbidden(
                "effect remap target cannot have zero generation or slot".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn validate_bijective_against(&self, snap: &ProgramSnapshot) -> Result<(), SnapshotError> {
        self.validate_bijective()?;
        let heap_ids = snap
            .heap
            .objects
            .iter()
            .map(|o| o.alloc_id)
            .chain(snap.heap_cells.keys().copied())
            .chain(snap.fat_cell_vtables.keys().copied());
        Self::check_bijection_on(&self.heap_allocs, heap_ids, "heap_alloc")?;
        Self::check_bijection_on(&self.temps, snap.temp_cells.keys().copied(), "temp")?;
        Self::check_bijection_on(&self.shared, snap.shared_cells.keys().copied(), "shared")?;
        let task_ids: BTreeSet<u32> = snap
            .scheduler
            .as_ref()
            .map(|s| {
                s.tasks
                    .keys()
                    .copied()
                    .chain(s.scopes.values().flat_map(|sc| sc.traps.keys().copied()))
                    .collect()
            })
            .unwrap_or_default();
        Self::check_bijection_on(&self.tasks, task_ids, "task")?;
        let scope_ids = snap.task_scopes.keys().copied().chain(
            snap.scheduler
                .iter()
                .flat_map(|s| s.scopes.keys().copied()),
        );
        Self::check_bijection_on(&self.scopes, scope_ids, "scope")?;
        let chan_ids = snap.chans.keys().copied().chain(
            snap.scheduler
                .iter()
                .flat_map(|s| s.chan_net_waiters.keys().copied()),
        );
        Self::check_bijection_on(&self.chans, chan_ids, "chan")?;
        Self::check_bijection_on(&self.locks, snap.locks.keys().copied(), "lock")?;
        Self::check_bijection_on(
            &self.tables,
            snap.tables.iter().map(|t| t.table_id),
            "table",
        )?;
        Self::check_bijection_on(
            &self.gpu_buffers,
            snap.gpu_buffers.iter().map(|g| g.buffer_id),
            "gpu_buffer",
        )?;
        Self::check_bijection_on(
            &self.effects,
            snap.effects.iter().map(|e| e.logical_handle),
            "effect",
        )?;
        Ok(())
    }
}

fn max_arena_in_value(v: &PortableValue, best: &mut u32) {
    match v {
        PortableValue::Table(t) => {
            *best = (*best).max(t.arena_id);
            for c in &t.columns {
                if let PortableColumn::Generic(vs) = c {
                    for x in vs {
                        max_arena_in_value(x, best);
                    }
                }
            }
        }
        PortableValue::Columns(c) => {
            for col in &c.columns {
                if let PortableColumn::Generic(vs) = col {
                    for x in vs {
                        max_arena_in_value(x, best);
                    }
                }
            }
        }
        PortableValue::Struct { fields, .. }
        | PortableValue::Enum { payload: fields, .. }
        | PortableValue::Tuple(fields)
        | PortableValue::Array(fields) => {
            for f in fields {
                max_arena_in_value(f, best);
            }
        }
        _ => {}
    }
}

fn max_arena_id(snap: &ProgramSnapshot) -> u32 {
    let mut best = 0u32;
    for t in &snap.tables {
        best = best.max(t.arena_id);
        for c in &t.columns {
            if let PortableColumn::Generic(vs) = c {
                for x in vs {
                    max_arena_in_value(x, &mut best);
                }
            }
        }
    }
    for v in snap
        .globals
        .iter()
        .chain(snap.frames.iter().flat_map(|f| f.locals.iter().flatten()))
        .chain(snap.temp_cells.values())
        .chain(snap.heap_cells.values())
        .chain(snap.shared_cells.values().filter_map(|(_, _, v)| v.as_ref()))
        .chain(snap.chans.values().flat_map(|c| c.buf.iter()))
        .chain(snap.chans.values().flat_map(|c| c.send_waiters.iter().map(|(_, v)| v)))
        .chain(snap.typed_handles.slots.values().filter_map(|(_, v)| v.as_ref()))
        .chain(snap.locks.values().map(|l| &l.value))
    {
        max_arena_in_value(v, &mut best);
    }
    if let Some(ref s) = snap.scheduler {
        for t in s.tasks.values() {
            if let Some(ref cf) = t.saved_frames {
                if let Some(ref c) = cf.cold {
                    for v in &c.values {
                        max_arena_in_value(v, &mut best);
                    }
                }
            }
            if let Some(ref w) = t.wait {
                if let PortableWaitPayload::Socket(ref args) = w.payload {
                    for v in &args.call_args {
                        max_arena_in_value(v, &mut best);
                    }
                }
            }
            if let Some(
                PortableWaitOutcome::RecvItem(v)
                | PortableWaitOutcome::SendClosed(v)
                | PortableWaitOutcome::SendTimedOut(v)
                | PortableWaitOutcome::SendCancelled(v)
                | PortableWaitOutcome::SocketDoneOk(v),
            ) = &t.committed
            {
                max_arena_in_value(v, &mut best);
            }
        }
    }
    best
}

fn rewrite_ref_target(rt: &mut PortableRefTarget, remap: &IdRemap) {
    match rt {
        PortableRefTarget::Heap { alloc_id, .. } => {
            *alloc_id = *remap.heap_allocs.get(alloc_id).unwrap_or(alloc_id);
        }
        PortableRefTarget::Temp { id, .. } => {
            *id = *remap.temps.get(id).unwrap_or(id);
        }
        PortableRefTarget::Shared { handle, .. } => {
            *handle = *remap.shared.get(handle).unwrap_or(handle);
        }
        PortableRefTarget::TableRow { owner, .. }
        | PortableRefTarget::ColumnSlice { owner, .. } => {
            rewrite_ref_target(owner, remap);
        }
        PortableRefTarget::StaticBytes { .. } | PortableRefTarget::Local { .. } => {}
    }
}

fn rewrite_compact_ref(cr: &mut PortableCompactRef, remap: &IdRemap) {
    match cr {
        PortableCompactRef::Heap(id) => *id = *remap.heap_allocs.get(id).unwrap_or(id),
        PortableCompactRef::Temp(id) => *id = *remap.temps.get(id).unwrap_or(id),
        PortableCompactRef::Full(rt) => rewrite_ref_target(rt, remap),
        PortableCompactRef::Local { .. } => {}
    }
}

fn rewrite_column(col: &mut PortableColumn, remap: &IdRemap) {
    if let PortableColumn::Generic(vals) = col {
        for v in vals {
            rewrite_value(v, remap);
        }
    }
}

fn rewrite_value(v: &mut PortableValue, remap: &IdRemap) {
    match v {
        PortableValue::Struct { fields, .. }
        | PortableValue::Enum { payload: fields, .. }
        | PortableValue::Tuple(fields)
        | PortableValue::Array(fields) => {
            for f in fields {
                rewrite_value(f, remap);
            }
        }
        PortableValue::Table(t) => {
            if let Some(&nt) = remap.tables.get(&t.table_id) {
                t.table_id = nt;
            }
            for col in &mut t.columns {
                rewrite_column(col, remap);
            }
        }
        PortableValue::Columns(c) => {
            for col in &mut c.columns {
                rewrite_column(col, remap);
            }
        }
        PortableValue::ColumnsView { owner, .. } => rewrite_ref_target(owner, remap),
        PortableValue::Handle { .. } => {}
        PortableValue::Ref(rt) => rewrite_ref_target(rt, remap),
        PortableValue::Slice { target, .. } => rewrite_ref_target(target, remap),
        PortableValue::Unit
        | PortableValue::Bool(_)
        | PortableValue::I32(_)
        | PortableValue::I64(_)
        | PortableValue::U32(_)
        | PortableValue::U64(_)
        | PortableValue::F32Bits(_)
        | PortableValue::F64Bits(_)
        | PortableValue::Vec2Bits(_)
        | PortableValue::Vec3Bits(_)
        | PortableValue::Vec4Bits(_)
        | PortableValue::Mat4Bits(_)
        | PortableValue::Func(_) => {}
    }
}

fn rewrite_wait_state(w: &mut PortableWaitState, remap: &IdRemap) {
    match &mut w.payload {
        PortableWaitPayload::ChanRecv { out_ref } => {
            w.target = *remap.chans.get(&w.target).unwrap_or(&w.target);
            rewrite_compact_ref(out_ref, remap);
        }
        PortableWaitPayload::ChanSend { rej_ref } => {
            w.target = *remap.chans.get(&w.target).unwrap_or(&w.target);
            rewrite_compact_ref(rej_ref, remap);
        }
        PortableWaitPayload::LockAcquire | PortableWaitPayload::LockWith { .. } => {
            w.target = *remap.locks.get(&w.target).unwrap_or(&w.target);
        }
        PortableWaitPayload::Socket(args) => {
            for a in &mut args.call_args {
                rewrite_value(a, remap);
            }
            if let Some((r, _, _)) = &mut args.slice_target {
                rewrite_compact_ref(r, remap);
            }
        }
        PortableWaitPayload::NetWait(args) => {
            args.chan = *remap.chans.get(&args.chan).unwrap_or(&args.chan);
            rewrite_compact_ref(&mut args.out_stream, remap);
            rewrite_compact_ref(&mut args.out_ready, remap);
            rewrite_compact_ref(&mut args.out_msg, remap);
        }
        PortableWaitPayload::Slot(_) | PortableWaitPayload::Join => {
            w.target = *remap.scopes.get(&w.target).unwrap_or(&w.target);
        }
        PortableWaitPayload::Select(chans) => {
            for ch in chans {
                if *ch != 0 {
                    *ch = *remap.chans.get(ch).unwrap_or(ch);
                }
            }
        }
    }
}

fn rewrite_wait_outcome(o: &mut PortableWaitOutcome, remap: &IdRemap) {
    match o {
        PortableWaitOutcome::RecvItem(v)
        | PortableWaitOutcome::SendClosed(v)
        | PortableWaitOutcome::SendTimedOut(v)
        | PortableWaitOutcome::SendCancelled(v)
        | PortableWaitOutcome::SocketDoneOk(v) => rewrite_value(v, remap),
        _ => {}
    }
}

/// Atomically rebinds every symbolic external handle request using `rebinder`.
/// Fails without partial mutation if the epoch mismatches, any policy rejects restore,
/// or two rebound handles collide.
pub fn rebind_effects(
    snap: &ProgramSnapshot,
    rebinder: &mut dyn CapabilityRebinder,
) -> Result<(ProgramSnapshot, BTreeMap<LogicalHandle, LogicalHandle>), SnapshotError> {
    let expected = rebinder.expected_epoch();
    if snap.header.capability_epoch != expected {
        return Err(SnapshotError::EpochMismatch {
            expected,
            found: snap.header.capability_epoch,
        });
    }
    let mut handle_map = BTreeMap::new();
    let mut used = BTreeSet::new();
    for req in &snap.effects {
        req.validate()?;
        if req.rebind_policy == RebindPolicy::RejectOnRestore {
            return Err(SnapshotError::RebindDenied(format!(
                "effect `{}` policy forbids restore",
                req.idempotency_key
            )));
        }
        if req.rebind_policy == RebindPolicy::ReplayFromReceipt
            && !matches!(req.state, EffectState::Committed { .. })
        {
            return Err(SnapshotError::RebindDenied(format!(
                "effect `{}` requires committed receipt to replay",
                req.idempotency_key
            )));
        }
        let fresh = rebinder.rebind(req)?;
        if req.rebind_policy == RebindPolicy::RequireExactIdentity && fresh != req.logical_handle {
            return Err(SnapshotError::RebindDenied(format!(
                "effect `{}` requires exact logical handle {}, got {}",
                req.idempotency_key,
                req.logical_handle.label(),
                fresh.label()
            )));
        }
        if fresh.generation == 0 || fresh.slot == 0 {
            return Err(SnapshotError::RawHandleForbidden(format!(
                "rebinder returned invalid zero handle for `{}`",
                req.idempotency_key
            )));
        }
        if !used.insert(fresh.pack()) {
            return Err(SnapshotError::RebindDenied(format!(
                "rebinder aliased handle {} for `{}`",
                fresh.label(),
                req.idempotency_key
            )));
        }
        handle_map.insert(req.logical_handle, fresh);
    }
    let remap = IdRemap {
        effects: handle_map.clone(),
        ..Default::default()
    };
    // Single-pass rebase rewrites both `effects` and heap relocations exactly once (handles swaps/shifts).
    let mut rebound = snap.rebase(&remap)?;
    rebound.header.capability_epoch = expected;
    Ok((rebound, handle_map))
}

/// Scrubs registered secret byte spans across heap dirty pages and custom effect payloads.
pub fn scrub_snapshot_secrets(
    snap: &mut ProgramSnapshot,
    heap_page_spans: &[(u32, Vec<(usize, usize)>)],
    effect_spans: &[(usize, Vec<(usize, usize)>)],
) {
    let mut scrubbed_heap = false;
    for (pidx, spans) in heap_page_spans {
        if let Some(dp) = snap.heap.dirty_pages.iter_mut().find(|p| p.page_index == *pidx) {
            scrub_secret_spans(&mut dp.bytes, spans);
            scrubbed_heap = true;
        }
    }
    if scrubbed_heap {
        snap.heap.content_sha256 = None;
    }
    for (eidx, spans) in effect_spans {
        if let Some(eff) = snap.effects.get_mut(*eidx) {
            if let ExternalEffectKind::Custom {
                ref mut args_payload,
                ..
            } = eff.kind
            {
                scrub_secret_spans(args_payload, spans);
            }
        }
    }
    snap.header.flags |= FLAG_SECRETS_SCRUBBED;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarrierPhase {
    Running,
    Pausing,
    Paused,
}

struct BarrierState {
    phase: BarrierPhase,
    active_mutators: usize,
    epoch: u64,
}

/// Thread-safe quiescent barrier ensuring consistent snapshots across concurrent mutators.
pub struct SnapshotCoordinator {
    state: Mutex<BarrierState>,
    cv: Condvar,
}

impl Default for SnapshotCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotCoordinator {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BarrierState {
                phase: BarrierPhase::Running,
                active_mutators: 0,
                epoch: 0,
            }),
            cv: Condvar::new(),
        }
    }

    pub fn epoch(&self) -> u64 {
        self.state.lock().map(|s| s.epoch).unwrap_or(0)
    }

    /// Acquires shared mutation access; blocks cleanly while a snapshot pause is active.
    pub fn enter_mutator(&self) -> Result<MutatorGuard<'_>, SnapshotError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| SnapshotError::InvalidData("barrier mutex poisoned".to_owned()))?;
        while st.phase != BarrierPhase::Running {
            st = self
                .cv
                .wait(st)
                .map_err(|_| SnapshotError::InvalidData("barrier mutex poisoned".to_owned()))?;
        }
        st.active_mutators += 1;
        Ok(MutatorGuard { coord: self })
    }

    /// Transitions to quiescent `Paused` state once all active mutators exit,
    /// returning an RAII guard holding the consistent snapshot epoch.
    pub fn pause_for_snapshot(&self) -> Result<PauseGuard<'_>, SnapshotError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| SnapshotError::InvalidData("barrier mutex poisoned".to_owned()))?;
        while st.phase != BarrierPhase::Running {
            st = self
                .cv
                .wait(st)
                .map_err(|_| SnapshotError::InvalidData("barrier mutex poisoned".to_owned()))?;
        }
        st.phase = BarrierPhase::Pausing;
        while st.active_mutators > 0 {
            st = self
                .cv
                .wait(st)
                .map_err(|_| SnapshotError::InvalidData("barrier mutex poisoned".to_owned()))?;
        }
        st.phase = BarrierPhase::Paused;
        st.epoch = st.epoch.wrapping_add(1);
        Ok(PauseGuard {
            coord: self,
            epoch: st.epoch,
        })
    }
}

pub struct MutatorGuard<'a> {
    coord: &'a SnapshotCoordinator,
}

impl Drop for MutatorGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.coord.state.lock() {
            st.active_mutators = st.active_mutators.saturating_sub(1);
            if st.active_mutators == 0 && st.phase == BarrierPhase::Pausing {
                self.coord.cv.notify_all();
            }
        }
    }
}

pub struct PauseGuard<'a> {
    coord: &'a SnapshotCoordinator,
    epoch: u64,
}

impl PauseGuard<'_> {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

impl Drop for PauseGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.coord.state.lock() {
            st.phase = BarrierPhase::Running;
            self.coord.cv.notify_all();
        }
    }
}
