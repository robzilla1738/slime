//! Unified bidirectional timeline, inverted write index, cross-boundary value
//! lineage (tasks, database rows, GPU kernels), multi-backend adapters, and
//! human/agent JSON parity queries (`W02`).

pub mod adapters;
pub mod codec;
pub mod index;
pub mod query;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

pub use adapters::{
    from_external_writes, from_identity_trace, from_offline_bundle, from_request_archive,
    from_session_trace, from_vm_trace, from_wasm_trace_json, record_gpu_debugger,
    ExternalWriteRecord, GpuWriteRecord,
};
pub use codec::{decode_timeline_json, encode_timeline_json, TIMELINE_FORMAT_TAG, TIMELINE_SCHEMA_VERSION};
pub use index::TimelineIndex;
pub use query::{
    execute_timeline_query, CauseHop, CauseReport, CauseVerdict, TimelineAnswer, TimelineQuery,
};
pub use slime_replay::identity::{ExecutionEngine, InconclusiveReason};
pub use slime_replay::vm_trace::Scalar;

use crate::checkpoint::{PagedMemory, SourceLoc, TrapKind, PAGE_SIZE};

/// Error returned by timeline parsing, decoding, or navigation operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineError {
    /// Machine-readable error category.
    pub code: &'static str,
    /// Human-readable error detail.
    pub detail: String,
}

impl TimelineError {
    /// Construct a typed timeline error.
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for TimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for TimelineError {}

/// Honest coverage status attached to every timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverageStatus {
    /// Full requested event and write coverage is present.
    Complete,
    /// Some event families, values, or native interleavings were not observed.
    Partial {
        /// Reason coverage is partial.
        reason: String,
    },
    /// The recording hit a ring/size/time limit or ended mid-stream.
    Truncated {
        /// Reason recording was truncated.
        reason: String,
    },
    /// Sensitive fields were redacted from the recording.
    Redacted {
        /// Names or descriptions of redacted fields.
        fields: Vec<String>,
    },
    /// Value/write observations are unavailable in this recording.
    Unavailable {
        /// Reason observations are unavailable.
        reason: String,
    },
}

impl CoverageStatus {
    /// True only when full coverage is present with no truncation, redaction, or omissions.
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Stable short tag for JSON and human summaries.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial { .. } => "partial",
            Self::Truncated { .. } => "truncated",
            Self::Redacted { .. } => "redacted",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    /// Return the inconclusive reason if this status prevents a conclusive write verdict.
    ///
    /// `Truncated`, `Redacted`, and `Unavailable` are always inconclusive; `Partial`
    /// allows returning an explicitly found write (with `coverage: partial`) while
    /// refusing to assert `NotFound`.
    pub fn inconclusive_reason(&self) -> Option<(InconclusiveReason, String)> {
        match self {
            Self::Complete | Self::Partial { .. } => None,
            Self::Truncated { reason } => Some((InconclusiveReason::Truncated, reason.clone())),
            Self::Redacted { fields } => Some((
                InconclusiveReason::OmittedData,
                format!("redacted fields: {}", fields.join(", ")),
            )),
            Self::Unavailable { reason } => {
                Some((InconclusiveReason::MissingObservation, reason.clone()))
            }
        }
    }

    /// Return an inconclusive reason if `NotFound` would be dishonest under this coverage.
    pub fn inconclusive_if_not_found(&self) -> Option<(InconclusiveReason, String)> {
        match self {
            Self::Complete => None,
            Self::Partial { reason } => {
                Some((InconclusiveReason::MissingObservation, reason.clone()))
            }
            other => other.inconclusive_reason(),
        }
    }

    /// Optional human-readable detail message.
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Complete => None,
            Self::Partial { reason } | Self::Truncated { reason } | Self::Unavailable { reason } => {
                Some(reason.clone())
            }
            Self::Redacted { fields } => Some(fields.join(", ")),
        }
    }
}

/// Kind of database row mutation recorded on a timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DbRowOp {
    /// Row inserted.
    Put,
    /// Existing row updated.
    Update,
    /// Row deleted.
    Remove,
    /// Baseline snapshot row captured before transaction mutation.
    Snapshot,
}

impl DbRowOp {
    /// Stable lowercase string tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Put => "put",
            Self::Update => "update",
            Self::Remove => "remove",
            Self::Snapshot => "snapshot",
        }
    }

    /// Parse a string tag into a [`DbRowOp`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "put" => Some(Self::Put),
            "update" => Some(Self::Update),
            "remove" => Some(Self::Remove),
            "snapshot" => Some(Self::Snapshot),
            _ => None,
        }
    }
}

/// Lifecycle outcome of a recorded database transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DbTxOutcome {
    /// Transaction durably committed.
    Committed,
    /// Transaction rolled back (mutations did not take effect).
    RolledBack,
    /// Commit outcome could not be determined (must surface as inconclusive).
    Uncertain,
    /// Transaction outcome has not occurred yet at the inspected event index.
    Pending,
}

impl DbTxOutcome {
    /// Stable lowercase string tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::RolledBack => "rolled_back",
            Self::Uncertain => "uncertain",
            Self::Pending => "pending",
        }
    }

    /// Parse a string tag into a [`DbTxOutcome`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "committed" => Some(Self::Committed),
            "rolled_back" => Some(Self::RolledBack),
            "uncertain" => Some(Self::Uncertain),
            "pending" => Some(Self::Pending),
            _ => None,
        }
    }
}

/// Database row provenance attached to a timeline write event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbRowMeta {
    /// Logical table name.
    pub table: String,
    /// Stable primary key or rowid string.
    pub row_key: String,
    /// Optional column name for cell-level writes.
    pub column: Option<String>,
    /// Transaction identifier.
    pub tx_id: u64,
    /// Connection identifier (0 when unavailable).
    pub connection: u64,
    /// Row operation kind.
    pub op: DbRowOp,
    /// Static outcome recorded on the row itself (overridden dynamically by `DbTxBoundary`).
    pub outcome: DbTxOutcome,
}

/// GPU/compute kernel provenance attached to a timeline write event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelMeta {
    /// Kernel entry function name.
    pub kernel: String,
    /// Dispatch identifier within the session.
    pub dispatch_id: u64,
    /// Workgroup coordinates `[x, y, z]`.
    pub workgroup: [u32; 3],
    /// Local invocation coordinates `[x, y, z]`.
    pub invocation: [u32; 3],
    /// Global or workgroup buffer/binding name.
    pub buffer: String,
    /// Element or byte offset inside `buffer`.
    pub offset: u64,
    /// Address space label (e.g. `storage`, `workgroup`).
    pub space: String,
}

/// Payload for a recorded write event across VM, JIT, native, Wasm, DB, or GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteMeta {
    /// Optional linear byte address for byte-range overlap watches.
    pub addr: Option<usize>,
    /// Logical variable, field, or resource path.
    pub field_path: Option<String>,
    /// Invocation frame ID (0 for global or unavailable).
    pub frame: u64,
    /// Storage owner frame ID (0 for global or unavailable).
    pub owner: u64,
    /// Logical slot within `owner`.
    pub slot: u32,
    /// Previous bytes immediately before the write (for O(1) undo and provenance).
    pub prev_bytes: Vec<u8>,
    /// Newly written bytes.
    pub new_bytes: Vec<u8>,
    /// Optional exact scalar value before the write.
    pub before: Option<Scalar>,
    /// Optional exact scalar value after the write.
    pub after: Option<Scalar>,
    /// Optional database row metadata.
    pub db: Option<DbRowMeta>,
    /// Optional GPU/compute kernel metadata.
    pub kernel: Option<KernelMeta>,
}

/// Unified event variant stored on a [`Timeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// Memory, local, field, DB row, or GPU buffer write.
    Write(Box<WriteMeta>),
    /// Scheduler switched execution between tasks.
    TaskSwitch {
        /// Prior task ID if known.
        from_task: Option<u32>,
        /// Newly scheduled task ID.
        to_task: u32,
    },
    /// Parent task spawned a child task.
    TaskSpawn {
        /// Spawning task ID.
        parent_task: u32,
        /// Spawned child task ID.
        child_task: u32,
    },
    /// Value transferred across a channel between tasks.
    ChannelTransfer {
        /// Logical channel identifier.
        channel: String,
        /// Sending task ID.
        from_task: u32,
        /// Receiving task ID if paired.
        to_task: Option<u32>,
        /// True for send, false for receive.
        is_send: bool,
        /// Canonical summary of transferred value.
        value_summary: String,
    },
    /// Transaction commit/rollback/uncertain boundary event.
    DbTxBoundary {
        /// Transaction identifier.
        tx_id: u64,
        /// Connection identifier (0 when unavailable).
        connection: u64,
        /// Authoritative transaction outcome.
        outcome: DbTxOutcome,
        /// Optional diagnostic detail.
        detail: String,
    },
    /// GPU workgroup or storage barrier event.
    KernelBarrier {
        /// Kernel entry name.
        kernel: String,
        /// Dispatch identifier.
        dispatch_id: u64,
        /// Workgroup coordinates `[x, y, z]`.
        workgroup: [u32; 3],
        /// Barrier kind label.
        barrier: String,
    },
    /// External capability boundary event.
    Cap {
        /// Capability name (e.g. `Db`, `Fs`, `Net`, `Clock`, `Random`).
        capability: String,
        /// Method name.
        method: String,
        /// Canonicalized arguments (never raw secret bytes).
        args: String,
        /// Recorded outcome string.
        outcome: String,
        /// True if originating from `Secret<T>`.
        is_secret: bool,
    },
    /// Runtime trap or assertion failure.
    Trap {
        /// Trap category.
        kind: TrapKind,
        /// Human-readable message.
        message: String,
    },
    /// Auxiliary structured marker (e.g. request start, response sent, gap).
    Note {
        /// Short stable label.
        label: String,
        /// Human-readable detail.
        detail: String,
    },
}

/// One event in a unified [`Timeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEvent {
    /// Dense 0-based index into `Timeline::events`.
    pub event_idx: usize,
    /// Monotonic or backend-recorded execution step number.
    pub step: u64,
    /// Responsible task identifier.
    pub task_id: u32,
    /// Backend engine that emitted this event.
    pub engine: ExecutionEngine,
    /// Source location of the event.
    pub loc: SourceLoc,
    /// Call stack snapshot (innermost first).
    pub call_stack: Vec<SourceLoc>,
    /// Typed event payload.
    pub kind: EventKind,
    /// True if payload contains secret-tainted data requiring scrubbing.
    pub is_secret: bool,
}

impl TimelineEvent {
    /// Short stable event category name.
    pub const fn kind_label(&self) -> &'static str {
        match &self.kind {
            EventKind::Write(w) if w.db.is_some() => "db_write",
            EventKind::Write(w) if w.kernel.is_some() => "kernel_write",
            EventKind::Write(_) => "write",
            EventKind::TaskSwitch { .. } => "task_switch",
            EventKind::TaskSpawn { .. } => "task_spawn",
            EventKind::ChannelTransfer { .. } => "channel",
            EventKind::DbTxBoundary { .. } => "db_tx",
            EventKind::KernelBarrier { .. } => "kernel_barrier",
            EventKind::Cap { .. } => "cap",
            EventKind::Trap { .. } => "trap",
            EventKind::Note { .. } => "note",
        }
    }

    /// Logical target summary string for display and JSON parity.
    pub fn target_label(&self) -> String {
        match &self.kind {
            EventKind::Write(w) => {
                if let Some(db) = &w.db {
                    return match &db.column {
                        Some(col) => format!("db:{}#{}.{}", db.table, db.row_key, col),
                        None => format!("db:{}#{}", db.table, db.row_key),
                    };
                }
                if let Some(k) = &w.kernel {
                    return format!("kernel:{}#{}:{}[{}]", k.kernel, k.dispatch_id, k.buffer, k.offset);
                }
                if let Some(fp) = &w.field_path {
                    return fp.clone();
                }
                if let Some(addr) = w.addr {
                    return format!("0x{addr:x}:{}", w.new_bytes.len());
                }
                "write".to_owned()
            }
            EventKind::TaskSwitch { to_task, .. } => format!("task:{to_task}"),
            EventKind::TaskSpawn { child_task, .. } => format!("spawn:{child_task}"),
            EventKind::ChannelTransfer { channel, .. } => format!("chan:{channel}"),
            EventKind::DbTxBoundary { tx_id, outcome, .. } => {
                format!("tx:{tx_id}:{}", outcome.as_str())
            }
            EventKind::KernelBarrier { kernel, dispatch_id, .. } => {
                format!("kernel:{kernel}#{dispatch_id}:barrier")
            }
            EventKind::Cap { capability, method, .. } => format!("{capability}.{method}"),
            EventKind::Trap { kind, .. } => format!("trap:{}", kind.as_str()),
            EventKind::Note { label, .. } => label.clone(),
        }
    }
}

/// Directed edge category linking a cause event to a downstream effect event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlowKind {
    /// Local/field copy or computed assignment.
    CopyAssign,
    /// Value transferred between tasks through a channel.
    ChannelHandoff,
    /// Parent write propagated into a spawned child task.
    TaskSpawn,
    /// Shared memory write read by another task.
    SharedMemory,
    /// Program value written into a database row.
    DbRowWrite,
    /// Database row staged write finalized by a transaction boundary.
    DbTxCommit,
    /// Host data passed into a GPU/compute kernel dispatch.
    KernelDispatch,
    /// Kernel computation wrote to a device/workgroup buffer slot.
    KernelWrite,
    /// External capability boundary fed into a downstream event.
    CapEffect,
    /// Event directly preceded or triggered a runtime trap.
    TrapOrigin,
}

impl FlowKind {
    /// Stable lowercase string tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CopyAssign => "copy_assign",
            Self::ChannelHandoff => "channel_handoff",
            Self::TaskSpawn => "task_spawn",
            Self::SharedMemory => "shared_memory",
            Self::DbRowWrite => "db_row_write",
            Self::DbTxCommit => "db_tx_commit",
            Self::KernelDispatch => "kernel_dispatch",
            Self::KernelWrite => "kernel_write",
            Self::CapEffect => "cap_effect",
            Self::TrapOrigin => "trap_origin",
        }
    }

    /// Parse a string tag into a [`FlowKind`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "copy_assign" => Some(Self::CopyAssign),
            "channel_handoff" => Some(Self::ChannelHandoff),
            "task_spawn" => Some(Self::TaskSpawn),
            "shared_memory" => Some(Self::SharedMemory),
            "db_row_write" => Some(Self::DbRowWrite),
            "db_tx_commit" => Some(Self::DbTxCommit),
            "kernel_dispatch" => Some(Self::KernelDispatch),
            "kernel_write" => Some(Self::KernelWrite),
            "cap_effect" => Some(Self::CapEffect),
            "trap_origin" => Some(Self::TrapOrigin),
            _ => None,
        }
    }
}

/// Explicit causal/dataflow link `from_event -> to_event` across tasks, DB rows, or kernels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueFlowEdge {
    /// Earlier event index that supplied or caused the value.
    pub from_event: usize,
    /// Later event index that consumed, propagated, or trapped on the value.
    pub to_event: usize,
    /// Edge category.
    pub kind: FlowKind,
    /// Concise explanation label.
    pub note: String,
}

/// Target selector accepted by `last-write`, `cause`, `value`, and `history` queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineTarget {
    /// Named variable or logical field path, optionally scoped by frame/owner/task.
    Field {
        /// Logical field/variable path.
        path: String,
        /// Optional writer frame filter.
        frame: Option<u64>,
        /// Optional storage owner frame filter.
        owner: Option<u64>,
        /// Optional task ID filter.
        task_id: Option<u32>,
    },
    /// Byte address range `[addr..addr + len)`.
    Bytes {
        /// Start byte address.
        addr: usize,
        /// Length in bytes.
        len: usize,
    },
    /// Database row (or single column).
    DbRow {
        /// Table name.
        table: String,
        /// Primary key or rowid string.
        row_key: String,
        /// Optional column name.
        column: Option<String>,
    },
    /// GPU/compute kernel buffer slot.
    KernelSlot {
        /// Kernel entry name.
        kernel: String,
        /// Optional dispatch ID.
        dispatch_id: Option<u64>,
        /// Buffer/binding name.
        buffer: String,
        /// Optional element/byte offset.
        offset: Option<u64>,
    },
    /// Explicit starting event index (for tracing backward from a trap/effect).
    Event {
        /// Target 0-based event index.
        event_idx: usize,
    },
    /// Match the latest write regardless of target name.
    Any,
}

impl TimelineTarget {
    /// Convenience constructor for an unscoped named field path.
    pub fn field(path: impl Into<String>) -> Self {
        Self::Field {
            path: path.into(),
            frame: None,
            owner: None,
            task_id: None,
        }
    }

    /// Parse a compact CLI/agent selector string:
    /// - `db:<table>#<row>[.<col>]`
    /// - `kernel:<name>[#<dispatch>]:<buffer>[<offset>]`
    /// - `event:<idx>`
    /// - `<addr>:<len>` (decimal or `0x`-prefixed hex)
    /// - `*` or empty -> `Any`
    /// - otherwise -> `Field`
    pub fn parse(raw: &str) -> Result<Self, TimelineError> {
        let s = raw.trim();
        if s.is_empty() || s == "*" {
            return Ok(Self::Any);
        }
        if let Some(rest) = s.strip_prefix("event:") {
            let idx = rest
                .parse::<usize>()
                .map_err(|_| TimelineError::new("E_BAD_TARGET", format!("invalid event index `{rest}`")))?;
            return Ok(Self::Event { event_idx: idx });
        }
        if let Some(rest) = s.strip_prefix("db:") {
            let (table, tail) = rest
                .split_once('#')
                .ok_or_else(|| TimelineError::new("E_BAD_TARGET", "db target requires `db:<table>#<row>[.<col>]`"))?;
            if table.is_empty() || tail.is_empty() {
                return Err(TimelineError::new("E_BAD_TARGET", "db target table and row cannot be empty"));
            }
            let (row_key, column) = match tail.split_once('.') {
                Some((r, c)) if !r.is_empty() && !c.is_empty() => (r.to_owned(), Some(c.to_owned())),
                Some(_) => {
                    return Err(TimelineError::new("E_BAD_TARGET", "db target column cannot be empty"));
                }
                None => (tail.to_owned(), None),
            };
            return Ok(Self::DbRow {
                table: table.to_owned(),
                row_key,
                column,
            });
        }
        if let Some(rest) = s.strip_prefix("kernel:") {
            let (khead, btail) = rest
                .split_once(':')
                .ok_or_else(|| TimelineError::new("E_BAD_TARGET", "kernel target requires `kernel:<name>[#<dispatch>]:<buf>[<off>]`"))?;
            let (kernel, dispatch_id) = match khead.split_once('#') {
                Some((k, d)) => {
                    let id = d
                        .parse::<u64>()
                        .map_err(|_| TimelineError::new("E_BAD_TARGET", format!("invalid dispatch id `{d}`")))?;
                    (k.to_owned(), Some(id))
                }
                None => (khead.to_owned(), None),
            };
            if kernel.is_empty() || btail.is_empty() {
                return Err(TimelineError::new("E_BAD_TARGET", "kernel name and buffer cannot be empty"));
            }
            let (buffer, offset) = if let Some((b, o)) = btail.split_once('[') {
                let off_s = o
                    .strip_suffix(']')
                    .ok_or_else(|| TimelineError::new("E_BAD_TARGET", "unclosed `[` in kernel offset"))?;
                let off = off_s
                    .parse::<u64>()
                    .map_err(|_| TimelineError::new("E_BAD_TARGET", format!("invalid kernel offset `{off_s}`")))?;
                (b.to_owned(), Some(off))
            } else {
                (btail.to_owned(), None)
            };
            if buffer.is_empty() {
                return Err(TimelineError::new("E_BAD_TARGET", "kernel buffer cannot be empty"));
            }
            return Ok(Self::KernelSlot {
                kernel,
                dispatch_id,
                buffer,
                offset,
            });
        }
        if let Some((a, l)) = s.split_once(':') {
            if let (Ok(addr), Ok(len)) = (parse_usize_auto(a), l.parse::<usize>()) {
                return Ok(Self::Bytes { addr, len });
            }
        }
        // Parse optional trailing `@t<task>`, `@f<frame>`, `@o<owner>` field scopes.
        let mut base = s;
        let mut frame = None;
        let mut owner = None;
        let mut task_id = None;
        while let Some((prefix, tag)) = base.rsplit_once('@') {
            if prefix.is_empty() {
                break;
            }
            if let Some(num) = tag.strip_prefix('o') {
                if let Ok(v) = num.parse::<u64>() {
                    owner = Some(v);
                    base = prefix;
                    continue;
                }
            } else if let Some(num) = tag.strip_prefix('f') {
                if let Ok(v) = num.parse::<u64>() {
                    frame = Some(v);
                    base = prefix;
                    continue;
                }
            } else if let Some(num) = tag.strip_prefix('t') {
                if let Ok(v) = num.parse::<u32>() {
                    task_id = Some(v);
                    base = prefix;
                    continue;
                }
            }
            break;
        }
        Ok(Self::Field {
            path: base.to_owned(),
            frame,
            owner,
            task_id,
        })
    }

    /// Canonical label used in JSON and human output.
    pub fn label(&self) -> String {
        match self {
            Self::Field {
                path,
                frame,
                owner,
                task_id,
            } => {
                let mut out = path.clone();
                if let Some(t) = task_id {
                    out.push_str(&format!("@t{t}"));
                }
                if let Some(f) = frame {
                    out.push_str(&format!("@f{f}"));
                }
                if let Some(o) = owner {
                    out.push_str(&format!("@o{o}"));
                }
                out
            }
            Self::Bytes { addr, len } => format!("0x{addr:x}:{len}"),
            Self::DbRow {
                table,
                row_key,
                column: Some(c),
            } => format!("db:{table}#{row_key}.{c}"),
            Self::DbRow {
                table,
                row_key,
                column: None,
            } => format!("db:{table}#{row_key}"),
            Self::KernelSlot {
                kernel,
                dispatch_id,
                buffer,
                offset,
            } => {
                let d = dispatch_id.map_or_else(String::new, |id| format!("#{id}"));
                let o = offset.map_or_else(String::new, |off| format!("[{off}]"));
                format!("kernel:{kernel}{d}:{buffer}{o}")
            }
            Self::Event { event_idx } => format!("event:{event_idx}"),
            Self::Any => "*".to_owned(),
        }
    }
}

fn build_mem_checkpoints(
    initial_mem: &PagedMemory,
    events: &mut [TimelineEvent],
    ckpt_stride: usize,
    keyframe_every: usize,
) -> Vec<MemCheckpoint> {
    let stride = ckpt_stride.max(1);
    let kf = keyframe_every.max(1);
    if initial_mem.is_empty() {
        for (i, ev) in events.iter_mut().enumerate() {
            ev.event_idx = i;
        }
        return Vec::new();
    }
    let mut mem = initial_mem.clone();
    let mut dirty = BTreeMap::<usize, bool>::new();
    let mut since_ckpt = 0usize;
    let mut checkpoints = Vec::new();
    for (i, ev) in events.iter_mut().enumerate() {
        ev.event_idx = i;
        if let EventKind::Write(w) = &mut ev.kind {
            if let Some(addr) = w.addr {
                if w.prev_bytes.is_empty() && !w.new_bytes.is_empty() {
                    w.prev_bytes = mem.read_bytes(addr, w.new_bytes.len());
                }
                for p in mem.write_bytes(addr, &w.new_bytes) {
                    dirty.insert(p, true);
                }
                since_ckpt += 1;
            }
        }
        if since_ckpt >= stride {
            let is_kf = checkpoints.len() % kf == 0;
            let dirty_pages = dirty
                .keys()
                .filter_map(|&p| mem.page(p).map(|arc| (p, Arc::clone(arc))))
                .collect();
            dirty.clear();
            since_ckpt = 0;
            checkpoints.push(MemCheckpoint {
                event_idx: i,
                full_pages: if is_kf { Some(mem.clone()) } else { None },
                dirty_pages,
            });
        }
    }
    checkpoints
}

/// Scrub secret byte sequences across a `PagedMemory`, including matches that
/// span a 4 KiB page boundary.
fn scrub_paged_memory_spanning(mem: &mut PagedMemory, secrets: &[String]) -> usize {
    if mem.is_empty() {
        return 0;
    }
    let total = mem.len();
    let mut hits = 0usize;
    for sec in secrets {
        let sb = sec.as_bytes();
        if sb.is_empty() || sb.len() > total {
            continue;
        }
        let max_len = sb.len();
        for pidx in 0..mem.page_count() {
            let p_start = pidx * PAGE_SIZE;
            if mem.is_zero_page(pidx) && (pidx + 1 >= mem.page_count() || mem.is_zero_page(pidx + 1)) {
                continue;
            }
            let win_end = (p_start + PAGE_SIZE + max_len - 1).min(total);
            let win = mem.read_bytes(p_start, win_end - p_start);
            let mut i = 0usize;
            while i + sb.len() <= win.len() {
                if &win[i..i + sb.len()] == sb {
                    let stars = vec![b'*'; sb.len()];
                    let _ = mem.write_bytes(p_start + i, &stars);
                    hits += 1;
                    i += sb.len();
                } else {
                    i += 1;
                }
            }
        }
    }
    hits
}

fn parse_usize_auto(raw: &str) -> Result<usize, std::num::ParseIntError> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16)
    } else {
        raw.parse::<usize>()
    }
}

/// Metadata describing a recorded [`Timeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineMeta {
    /// Human-readable session identifier.
    pub session_id: String,
    /// Primary backend engine that produced this timeline.
    pub engine: ExecutionEngine,
    /// Honest coverage status.
    pub coverage: CoverageStatus,
    /// Addressable byte length for linear memory replay (0 when logical-only).
    pub mem_len: usize,
    /// Deterministic seed recorded with the session.
    pub seed: u64,
    /// True when native OS thread interleavings were not exhaustively observed.
    pub native_interleavings_missing: bool,
    /// Known `Secret<T>` values to scrub during export.
    pub secrets: Vec<String>,
}

impl Default for TimelineMeta {
    fn default() -> Self {
        Self {
            session_id: "timeline".to_owned(),
            engine: ExecutionEngine::Vm,
            coverage: CoverageStatus::Complete,
            mem_len: 0,
            seed: 0,
            native_interleavings_missing: false,
            secrets: Vec::new(),
        }
    }
}

/// Incremental CoW checkpoint entry for fast random `jump_to_event` seeks.
#[derive(Clone)]
pub(crate) struct MemCheckpoint {
    pub event_idx: usize,
    full_pages: Option<PagedMemory>,
    dirty_pages: Vec<(usize, Arc<[u8; PAGE_SIZE]>)>,
}

/// Indexed, backend-agnostic bidirectional execution timeline.
#[derive(Clone)]
pub struct Timeline {
    /// Timeline header metadata.
    pub meta: TimelineMeta,
    /// Initial memory image before event 0.
    pub initial_mem: PagedMemory,
    /// Ordered events (`event.event_idx == slice index`).
    pub events: Vec<TimelineEvent>,
    /// Directed value-flow and causal edges between events.
    pub flows: Vec<ValueFlowEdge>,
    /// Precomputed inverted index for sub-millisecond queries on 10-minute traces.
    pub index: TimelineIndex,
    pub(crate) checkpoints: Vec<MemCheckpoint>,
}

impl Timeline {
    /// Build a timeline without a linear byte memory image (`mem_len == 0`).
    pub fn new(
        meta: TimelineMeta,
        events: Vec<TimelineEvent>,
        flows: Vec<ValueFlowEdge>,
    ) -> Self {
        let initial_mem = PagedMemory::new(meta.mem_len);
        Self::from_parts_with_mem(meta, initial_mem, events, flows, 1024, 32)
    }

    /// Build a timeline with an explicit initial CoW memory image and checkpoint stride.
    ///
    /// Automatically normalizes `event_idx`, populates missing `prev_bytes` for addressed
    /// writes, builds periodic CoW checkpoints, and computes the inverted index in one pass.
    pub fn from_parts_with_mem(
        mut meta: TimelineMeta,
        initial_mem: PagedMemory,
        mut events: Vec<TimelineEvent>,
        flows: Vec<ValueFlowEdge>,
        ckpt_stride: usize,
        keyframe_every: usize,
    ) -> Self {
        meta.mem_len = initial_mem.len();
        let checkpoints = build_mem_checkpoints(&initial_mem, &mut events, ckpt_stride, keyframe_every);

        let valid_flows: Vec<ValueFlowEdge> = flows
            .into_iter()
            .filter(|f| f.from_event < events.len() && f.to_event < events.len() && f.from_event != f.to_event)
            .collect();
        let index = TimelineIndex::build(&events, &valid_flows);
        Self {
            meta,
            initial_mem,
            events,
            flows: valid_flows,
            index,
            checkpoints,
        }
    }

    /// Rebuild the inverted index and CoW checkpoints after external mutations to
    /// `events`, `flows`, or `initial_mem`.
    pub fn rebuild_index(&mut self) {
        for (i, ev) in self.events.iter_mut().enumerate() {
            ev.event_idx = i;
        }
        self.meta.mem_len = self.initial_mem.len();
        self.checkpoints = build_mem_checkpoints(&self.initial_mem, &mut self.events, 1024, 32);
        self.index = TimelineIndex::build(&self.events, &self.flows);
    }

    /// Open a bidirectional navigation cursor positioned before event 0.
    pub fn cursor(&self) -> TimelineCursor<'_> {
        TimelineCursor::new(self)
    }

    /// Execute a single structured query against this timeline.
    pub fn query(&self, query: &TimelineQuery) -> TimelineAnswer {
        execute_timeline_query(self, query)
    }

    /// Scrub `ev.is_secret` payloads and all registered `meta.secrets` substrings
    /// across event fields, metadata, flows, `initial_mem` (including page boundaries),
    /// and rebuilt CoW checkpoints.
    pub fn scrub_secrets(&mut self) -> usize {
        let secrets = self.meta.secrets.clone();
        let mut scrubbed = 0usize;
        let scrub_text = |s: &mut String, count: &mut usize| {
            for sec in &secrets {
                if !sec.is_empty() && s.contains(sec.as_str()) {
                    *s = s.replace(sec.as_str(), "***");
                    *count += 1;
                }
            }
        };
        let scrub_bytes = |buf: &mut Vec<u8>, count: &mut usize| {
            for sec in &secrets {
                let sb = sec.as_bytes();
                if sb.is_empty() || sb.len() > buf.len() {
                    continue;
                }
                let mut i = 0usize;
                while i + sb.len() <= buf.len() {
                    if &buf[i..i + sb.len()] == sb {
                        buf[i..i + sb.len()].fill(b'*');
                        *count += 1;
                        i += sb.len();
                    } else {
                        i += 1;
                    }
                }
            }
        };

        for ev in &mut self.events {
            let cap_secret = matches!(&ev.kind, EventKind::Cap { is_secret: true, .. });
            if ev.is_secret || cap_secret {
                ev.is_secret = true;
                match &mut ev.kind {
                    EventKind::Write(w) => {
                        w.prev_bytes.fill(b'*');
                        w.new_bytes.fill(b'*');
                        w.before = None;
                        w.after = None;
                        scrubbed += 1;
                    }
                    EventKind::Cap { args, outcome, .. } => {
                        *args = "***".to_owned();
                        *outcome = "***".to_owned();
                        scrubbed += 1;
                    }
                    EventKind::ChannelTransfer { value_summary, .. } => {
                        *value_summary = "***".to_owned();
                        scrubbed += 1;
                    }
                    EventKind::Note { detail, .. } => {
                        *detail = "***".to_owned();
                        scrubbed += 1;
                    }
                    EventKind::Trap { message, .. } => {
                        *message = "***".to_owned();
                        scrubbed += 1;
                    }
                    _ => {}
                }
            }
            if !secrets.is_empty() {
                scrub_text(&mut ev.loc.file, &mut scrubbed);
                scrub_text(&mut ev.loc.func, &mut scrubbed);
                for frame in &mut ev.call_stack {
                    scrub_text(&mut frame.file, &mut scrubbed);
                    scrub_text(&mut frame.func, &mut scrubbed);
                }
                match &mut ev.kind {
                    EventKind::Write(w) => {
                        if let Some(fp) = &mut w.field_path {
                            scrub_text(fp, &mut scrubbed);
                        }
                        scrub_bytes(&mut w.prev_bytes, &mut scrubbed);
                        scrub_bytes(&mut w.new_bytes, &mut scrubbed);
                        if let Some(db) = &mut w.db {
                            scrub_text(&mut db.table, &mut scrubbed);
                            scrub_text(&mut db.row_key, &mut scrubbed);
                            if let Some(col) = &mut db.column {
                                scrub_text(col, &mut scrubbed);
                            }
                        }
                        if let Some(k) = &mut w.kernel {
                            scrub_text(&mut k.kernel, &mut scrubbed);
                            scrub_text(&mut k.buffer, &mut scrubbed);
                            scrub_text(&mut k.space, &mut scrubbed);
                        }
                    }
                    EventKind::Cap {
                        capability,
                        method,
                        args,
                        outcome,
                        ..
                    } => {
                        scrub_text(capability, &mut scrubbed);
                        scrub_text(method, &mut scrubbed);
                        scrub_text(args, &mut scrubbed);
                        scrub_text(outcome, &mut scrubbed);
                    }
                    EventKind::ChannelTransfer {
                        channel,
                        value_summary,
                        ..
                    } => {
                        scrub_text(channel, &mut scrubbed);
                        scrub_text(value_summary, &mut scrubbed);
                    }
                    EventKind::Trap { message, .. } => {
                        scrub_text(message, &mut scrubbed);
                    }
                    EventKind::DbTxBoundary { detail, .. }
                    | EventKind::Note { detail, .. } => {
                        scrub_text(detail, &mut scrubbed);
                    }
                    EventKind::KernelBarrier {
                        kernel, barrier, ..
                    } => {
                        scrub_text(kernel, &mut scrubbed);
                        scrub_text(barrier, &mut scrubbed);
                    }
                    _ => {}
                }
            }
        }
        if !secrets.is_empty() {
            for fl in &mut self.flows {
                scrub_text(&mut fl.note, &mut scrubbed);
            }
            let mem_hits = scrub_paged_memory_spanning(&mut self.initial_mem, &secrets);
            if mem_hits > 0 {
                scrubbed += mem_hits;
            }
        }
        if scrubbed > 0 {
            if !self.initial_mem.is_empty() {
                self.checkpoints =
                    build_mem_checkpoints(&self.initial_mem, &mut self.events, 1024, 32);
                if !secrets.is_empty() {
                    for cp in &mut self.checkpoints {
                        if let Some(fp) = cp.full_pages.as_mut() {
                            let _ = scrub_paged_memory_spanning(fp, &secrets);
                        }
                    }
                }
            }
            if !matches!(self.meta.coverage, CoverageStatus::Redacted { .. }) {
                self.meta.coverage = CoverageStatus::Redacted {
                    fields: vec!["scrubbed_secrets".to_owned()],
                };
            }
        }
        scrubbed
    }

    /// Encode this timeline as canonical lossless JSON (`SLMTIM01`).
    pub fn to_json(&self) -> String {
        encode_timeline_json(self)
    }

    /// Decode a canonical JSON timeline (`SLMTIM01`).
    pub fn from_json(raw: &str) -> Result<Self, TimelineError> {
        decode_timeline_json(raw)
    }

    /// Restore memory immediately after `target_idx` using the nearest CoW checkpoint.
    pub(crate) fn restore_mem_after(&self, target_idx: Option<usize>) -> PagedMemory {
        let Some(target) = target_idx else {
            return self.initial_mem.clone();
        };
        if self.initial_mem.is_empty() {
            return self.initial_mem.clone();
        }
        let cp_pos = match self
            .checkpoints
            .binary_search_by_key(&target, |c| c.event_idx)
        {
            Ok(i) => Some(i),
            Err(0) => None,
            Err(i) => Some(i - 1),
        };
        let (mut mem, start_idx) = match cp_pos {
            None => (self.initial_mem.clone(), 0usize),
            Some(pos) => {
                let mut kf_idx = pos;
                while kf_idx > 0 && self.checkpoints[kf_idx].full_pages.is_none() {
                    kf_idx -= 1;
                }
                let mut m = self.checkpoints[kf_idx]
                    .full_pages
                    .as_ref()
                    .cloned()
                    .unwrap_or_else(|| self.initial_mem.clone());
                for cp in &self.checkpoints[(kf_idx + 1)..=pos] {
                    for (pidx, page) in &cp.dirty_pages {
                        m.set_page(*pidx, Arc::clone(page));
                    }
                }
                (m, self.checkpoints[pos].event_idx.saturating_add(1))
            }
        };
        for ev in &self.events[start_idx..=target.min(self.events.len().saturating_sub(1))] {
            if let EventKind::Write(w) = &ev.kind {
                if let Some(addr) = w.addr {
                    let _ = mem.write_bytes(addr, &w.new_bytes);
                }
            }
        }
        mem
    }
}

/// Bidirectional O(1)-step-back cursor over a [`Timeline`].
pub struct TimelineCursor<'a> {
    timeline: &'a Timeline,
    position: Option<usize>,
    mem: PagedMemory,
}

impl<'a> TimelineCursor<'a> {
    /// Open a cursor positioned before event 0.
    pub fn new(timeline: &'a Timeline) -> Self {
        Self {
            timeline,
            position: None,
            mem: timeline.initial_mem.clone(),
        }
    }

    /// Current executed event index (`None` before event 0).
    pub fn position(&self) -> Option<usize> {
        self.position
    }

    /// Current event reference if positioned on an event.
    pub fn current(&self) -> Option<&'a TimelineEvent> {
        self.position.and_then(|i| self.timeline.events.get(i))
    }

    /// Borrow the reconstructed CoW memory image at the current cursor position.
    pub fn mem(&self) -> &PagedMemory {
        &self.mem
    }

    /// Jump directly to `event_idx` (`None` resets before event 0).
    pub fn jump_to_event(
        &mut self,
        event_idx: Option<usize>,
    ) -> Result<Option<&'a TimelineEvent>, TimelineError> {
        if let Some(idx) = event_idx {
            if idx >= self.timeline.events.len() {
                return Err(TimelineError::new(
                    "E_EVENT_OOB",
                    format!("event index {idx} out of range (len={})", self.timeline.events.len()),
                ));
            }
        }
        if !self.timeline.initial_mem.is_empty() {
            self.mem = self.timeline.restore_mem_after(event_idx);
        }
        self.position = event_idx;
        Ok(self.current())
    }

    /// Jump to the last event whose `step <= target_step`.
    pub fn jump_to_step(&mut self, target_step: u64) -> Option<&'a TimelineEvent> {
        let idx = self.timeline.index.event_idx_for_step(target_step);
        let _ = self.jump_to_event(idx);
        self.current()
    }

    /// Advance forward by one event.
    pub fn step_forward(&mut self) -> Option<&'a TimelineEvent> {
        let next = match self.position {
            None => 0,
            Some(i) => i.checked_add(1)?,
        };
        let ev = self.timeline.events.get(next)?;
        if !self.mem.is_empty() {
            if let EventKind::Write(w) = &ev.kind {
                if let Some(addr) = w.addr {
                    let _ = self.mem.write_bytes(addr, &w.new_bytes);
                }
            }
        }
        self.position = Some(next);
        Some(ev)
    }

    /// Step backward by one event in O(1) using recorded `prev_bytes` undo deltas
    /// (falling back to checkpoint restore only when an addressed write lacks `prev_bytes`).
    pub fn step_back(&mut self) -> Option<&'a TimelineEvent> {
        let cur_idx = self.position?;
        let target = cur_idx.checked_sub(1);
        let cur_ev = &self.timeline.events[cur_idx];
        if !self.mem.is_empty() {
            if let EventKind::Write(w) = &cur_ev.kind {
                if let Some(addr) = w.addr {
                    if w.prev_bytes.len() == w.new_bytes.len() {
                        let _ = self.mem.write_bytes(addr, &w.prev_bytes);
                    } else {
                        self.mem = self.timeline.restore_mem_after(target);
                    }
                }
            }
        }
        self.position = target;
        self.current()
    }

    /// Step backward by `steps` events, returning the landed event (if any).
    pub fn step_back_n(&mut self, steps: usize) -> Option<&'a TimelineEvent> {
        let cur = self.position?;
        let target = cur.checked_sub(steps);
        let _ = self.jump_to_event(target);
        self.current()
    }

    /// Run backwards from strictly before the current event until `pred` matches.
    pub fn run_backward_until(
        &mut self,
        pred: impl Fn(&TimelineEvent) -> bool,
    ) -> Option<&'a TimelineEvent> {
        let mut idx = self.position?;
        while idx > 0 {
            idx -= 1;
            let ev = &self.timeline.events[idx];
            if pred(ev) {
                let _ = self.jump_to_event(Some(idx));
                return Some(ev);
            }
        }
        let _ = self.jump_to_event(None);
        None
    }
}
