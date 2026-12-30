//! Versioned execution identities (`SLMEID01`) for linking logical events, spans,
//! tasks, operations, resources, causal edges, coverage manifests, precision, and
//! provenance classes across VM, JIT, optimized native builds, and source edits.
//!
//! Corrupt, truncated, incompatible, omitted, sampled-only, or ambiguous evidence
//! yields an explicit [`ObservationVerdict::Inconclusive`] (never a silent pass).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use slime_mir::Module;

use crate::mini_json::{self, Json};
use crate::request_run::RequestArchive;
use crate::slimerun::{LogicalHandle, ReplayFidelity, RunEventKind, SlimerunArchive, SLMRUN_VERSION};
use crate::vm_trace::{Observation, Scalar};

/// Binary magic header for standalone versioned execution identity traces.
pub const EXEC_IDENTITY_MAGIC: &[u8; 8] = b"SLMEID01";
/// Current execution identity schema version.
pub const EXEC_IDENTITY_VERSION: u16 = 1;
/// Maximum encoded `SLMEID01` archive size (16 MiB).
pub const MAX_IDENTITY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of events accepted in a single `SLMEID01` archive.
pub const MAX_IDENTITY_EVENTS: usize = 1_000_000;

/// Machine-readable reason an observation cannot yield a pass or fail verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InconclusiveReason {
    Corrupt,
    Truncated,
    IncompatibleVersion,
    MissingObservation,
    OmittedData,
    SampledOnly,
    BrokenCausalEdge,
    AmbiguousIdentity,
    FidelityDowngrade,
}

impl InconclusiveReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Corrupt => "E_INCONCLUSIVE_CORRUPT",
            Self::Truncated => "E_INCONCLUSIVE_TRUNCATED",
            Self::IncompatibleVersion => "E_INCONCLUSIVE_INCOMPATIBLE_VERSION",
            Self::MissingObservation => "E_INCONCLUSIVE_MISSING_OBSERVATION",
            Self::OmittedData => "E_INCONCLUSIVE_OMITTED_DATA",
            Self::SampledOnly => "E_INCONCLUSIVE_SAMPLED_ONLY",
            Self::BrokenCausalEdge => "E_INCONCLUSIVE_BROKEN_CAUSAL_EDGE",
            Self::AmbiguousIdentity => "E_INCONCLUSIVE_AMBIGUOUS_IDENTITY",
            Self::FidelityDowngrade => "E_INCONCLUSIVE_FIDELITY_DOWNGRADE",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Corrupt => "corrupt",
            Self::Truncated => "truncated",
            Self::IncompatibleVersion => "incompatible_version",
            Self::MissingObservation => "missing_observation",
            Self::OmittedData => "omitted_data",
            Self::SampledOnly => "sampled_only",
            Self::BrokenCausalEdge => "broken_causal_edge",
            Self::AmbiguousIdentity => "ambiguous_identity",
            Self::FidelityDowngrade => "fidelity_downgrade",
        }
    }
}

/// Typed inconclusive error returned when decoding or validating identity traces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityError {
    pub reason: InconclusiveReason,
    pub detail: String,
}

impl IdentityError {
    pub fn new(reason: InconclusiveReason, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
        }
    }

    pub const fn code(&self) -> &'static str {
        self.reason.code()
    }
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.reason.code(), self.detail)
    }
}

impl std::error::Error for IdentityError {}

/// Execution backend that produced an observation trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExecutionEngine {
    Vm,
    Jit,
    Native,
    Wasm,
    Gpu,
    External,
}

impl ExecutionEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Jit => "jit",
            Self::Native => "native",
            Self::Wasm => "wasm",
            Self::Gpu => "gpu",
            Self::External => "external",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "vm" => Some(Self::Vm),
            "jit" => Some(Self::Jit),
            "native" => Some(Self::Native),
            "wasm" => Some(Self::Wasm),
            "gpu" => Some(Self::Gpu),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

/// Closed reason why data was omitted from an execution trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OmissionReason {
    Redacted,
    RingOverflow,
    ByteLimit,
    Uninstrumented,
    OptimizedOut,
    Truncated,
    OutOfScope,
    IncompatibleVersion,
    Corrupt,
    UnsupportedEffect,
}

impl OmissionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Redacted => "redacted",
            Self::RingOverflow => "ring_overflow",
            Self::ByteLimit => "byte_limit",
            Self::Uninstrumented => "uninstrumented",
            Self::OptimizedOut => "optimized_out",
            Self::Truncated => "truncated",
            Self::OutOfScope => "out_of_scope",
            Self::IncompatibleVersion => "incompatible_version",
            Self::Corrupt => "corrupt",
            Self::UnsupportedEffect => "unsupported_effect",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "redacted" => Some(Self::Redacted),
            "ring_overflow" => Some(Self::RingOverflow),
            "byte_limit" => Some(Self::ByteLimit),
            "uninstrumented" => Some(Self::Uninstrumented),
            "optimized_out" => Some(Self::OptimizedOut),
            "truncated" => Some(Self::Truncated),
            "out_of_scope" => Some(Self::OutOfScope),
            "incompatible_version" => Some(Self::IncompatibleVersion),
            "corrupt" => Some(Self::Corrupt),
            "unsupported_effect" => Some(Self::UnsupportedEffect),
            _ => None,
        }
    }
}

/// Provenance class strictly separating external observations, deterministic
/// computations, sampled metrics, and omitted data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DataClass {
    ObservedExternal,
    Computed,
    SampledMetric,
    Omitted(OmissionReason),
}

impl DataClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObservedExternal => "observed_external",
            Self::Computed => "computed",
            Self::SampledMetric => "sampled_metric",
            Self::Omitted(_) => "omitted",
        }
    }

    fn to_json(self) -> Json {
        match self {
            Self::ObservedExternal | Self::Computed | Self::SampledMetric => {
                Json::obj([("class", Json::s(self.as_str()))])
            }
            Self::Omitted(reason) => Json::obj([
                ("class", Json::s("omitted")),
                ("reason", Json::s(reason.as_str())),
            ]),
        }
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "data_class")?;
        check_allowed_keys(obj, &["class", "reason"], "data_class")?;
        match req_str(obj, "class", "data_class")? {
            "observed_external" if !obj.contains_key("reason") => Ok(Self::ObservedExternal),
            "computed" if !obj.contains_key("reason") => Ok(Self::Computed),
            "sampled_metric" if !obj.contains_key("reason") => Ok(Self::SampledMetric),
            "omitted" => {
                let raw = req_str(obj, "reason", "data_class")?;
                let reason = OmissionReason::parse(raw).ok_or_else(|| {
                    IdentityError::new(
                        InconclusiveReason::Corrupt,
                        format!("unknown omission reason `{raw}`"),
                    )
                })?;
                Ok(Self::Omitted(reason))
            }
            other => Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("invalid data_class `{other}`"),
            )),
        }
    }
}

/// Precision guarantee carried by an event or observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Precision {
    BitExact,
    LogicalOrderOnly,
    MonotonicClock { resolution_ns: u64 },
    LocalFastMath,
    Sampled { sample_rate_ppm: u32 },
    Coarse,
    Unavailable,
}

impl Precision {
    pub fn validate(self) -> Result<(), IdentityError> {
        match self {
            Self::MonotonicClock { resolution_ns: 0 } => Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                "monotonic_clock precision requires resolution_ns >= 1",
            )),
            Self::Sampled { sample_rate_ppm }
                if sample_rate_ppm == 0 || sample_rate_ppm > 1_000_000 =>
            {
                Err(IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("sampled precision rate {sample_rate_ppm} ppm outside 1..=1000000"),
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BitExact => "bit_exact",
            Self::LogicalOrderOnly => "logical_order_only",
            Self::MonotonicClock { .. } => "monotonic_clock",
            Self::LocalFastMath => "local_fast_math",
            Self::Sampled { .. } => "sampled",
            Self::Coarse => "coarse",
            Self::Unavailable => "unavailable",
        }
    }

    fn to_json(self) -> Json {
        match self {
            Self::MonotonicClock { resolution_ns } => Json::obj([
                ("kind", Json::s("monotonic_clock")),
                ("resolution_ns", Json::Uint(resolution_ns)),
            ]),
            Self::Sampled { sample_rate_ppm } => Json::obj([
                ("kind", Json::s("sampled")),
                ("sample_rate_ppm", Json::Uint(u64::from(sample_rate_ppm))),
            ]),
            other => Json::obj([("kind", Json::s(other.as_str()))]),
        }
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "precision")?;
        check_allowed_keys(obj, &["kind", "resolution_ns", "sample_rate_ppm"], "precision")?;
        let p = match req_str(obj, "kind", "precision")? {
            "bit_exact" => Self::BitExact,
            "logical_order_only" => Self::LogicalOrderOnly,
            "monotonic_clock" => Self::MonotonicClock {
                resolution_ns: req_u64(obj, "resolution_ns", "precision")?,
            },
            "local_fast_math" => Self::LocalFastMath,
            "sampled" => Self::Sampled {
                sample_rate_ppm: u32::try_from(req_u64(obj, "sample_rate_ppm", "precision")?)
                    .map_err(|_| {
                        IdentityError::new(
                            InconclusiveReason::Corrupt,
                            "sample_rate_ppm exceeds u32",
                        )
                    })?,
            },
            "coarse" => Self::Coarse,
            "unavailable" => Self::Unavailable,
            other => {
                return Err(IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("unknown precision kind `{other}`"),
                ));
            }
        };
        p.validate()?;
        Ok(p)
    }
}

/// Typed logical resource family (never raw pointers or OS file descriptors).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceFamily {
    NetConn,
    DbConn,
    DbStmt,
    DbTx,
    Channel,
    Lock,
    Atomic,
    File,
    TaskScope,
    DeviceBuffer,
}

impl ResourceFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NetConn => "NetConn",
            Self::DbConn => "DbConn",
            Self::DbStmt => "DbStmt",
            Self::DbTx => "DbTx",
            Self::Channel => "Channel",
            Self::Lock => "Lock",
            Self::Atomic => "Atomic",
            Self::File => "File",
            Self::TaskScope => "TaskScope",
            Self::DeviceBuffer => "DeviceBuffer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "NetConn" => Some(Self::NetConn),
            "DbConn" => Some(Self::DbConn),
            "DbStmt" => Some(Self::DbStmt),
            "DbTx" => Some(Self::DbTx),
            "Channel" => Some(Self::Channel),
            "Lock" => Some(Self::Lock),
            "Atomic" => Some(Self::Atomic),
            "File" => Some(Self::File),
            "TaskScope" => Some(Self::TaskScope),
            "DeviceBuffer" => Some(Self::DeviceBuffer),
            _ => None,
        }
    }
}

/// Versioned logical resource identity backed by `(generation, slot)` handles.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceIdentity {
    pub version: u16,
    pub family: ResourceFamily,
    pub handle: LogicalHandle,
    pub logical_name: String,
}

impl ResourceIdentity {
    pub fn new(
        family: ResourceFamily,
        handle: LogicalHandle,
        logical_name: impl Into<String>,
    ) -> Result<Self, IdentityError> {
        let name = logical_name.into();
        validate_resource_name(&name)?;
        Ok(Self {
            version: EXEC_IDENTITY_VERSION,
            family,
            handle,
            logical_name: name,
        })
    }

    pub fn canonical_id(&self) -> String {
        if self.logical_name.is_empty() {
            format!("v{}:{}:{}", self.version, self.family.as_str(), self.handle.label())
        } else {
            format!(
                "v{}:{}:{}:{}",
                self.version,
                self.family.as_str(),
                self.handle.label(),
                self.logical_name
            )
        }
    }

    pub fn digest(&self) -> String {
        let mut h = Hasher::new("slime.resource.v1");
        h.field_u16(self.version);
        h.field_str(self.family.as_str());
        h.field_u64(self.handle.pack());
        h.field_str(&self.logical_name);
        h.finish_hex()
    }

    fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "resource")?;
        validate_resource_name(&self.logical_name)
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("family", Json::s(self.family.as_str())),
            ("gen", Json::Uint(u64::from(self.handle.generation))),
            ("slot", Json::Uint(u64::from(self.handle.slot))),
            ("logical_name", Json::s(&self.logical_name)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "resource")?;
        check_allowed_keys(obj, &["version", "family", "gen", "slot", "logical_name"], "resource")?;
        let version = req_version(obj, "resource")?;
        let fam_raw = req_str(obj, "family", "resource")?;
        let family = ResourceFamily::parse(fam_raw).ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("unknown resource family `{fam_raw}`"),
            )
        })?;
        let generation = u32::try_from(req_u64(obj, "gen", "resource")?)
            .map_err(|_| IdentityError::new(InconclusiveReason::Corrupt, "resource gen overflow"))?;
        let slot = u32::try_from(req_u64(obj, "slot", "resource")?)
            .map_err(|_| IdentityError::new(InconclusiveReason::Corrupt, "resource slot overflow"))?;
        let handle = LogicalHandle::new(generation, slot).ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("invalid logical handle gen={generation} slot={slot}"),
            )
        })?;
        let res = Self {
            version,
            family,
            handle,
            logical_name: req_str(obj, "logical_name", "resource")?.to_owned(),
        };
        res.validate()?;
        Ok(res)
    }
}

/// Versioned hierarchical logical task identity (independent of OS thread IDs).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskIdentity {
    pub version: u16,
    pub root_id: u64,
    pub spawn_path: Vec<u32>,
    pub logical_ordinal: u64,
}

impl TaskIdentity {
    pub fn root(root_id: u64) -> Self {
        Self {
            version: EXEC_IDENTITY_VERSION,
            root_id,
            spawn_path: Vec::new(),
            logical_ordinal: 0,
        }
    }

    pub fn child(&self, spawn_index: u32, logical_ordinal: u64) -> Self {
        let mut spawn_path = self.spawn_path.clone();
        spawn_path.push(spawn_index);
        Self {
            version: EXEC_IDENTITY_VERSION,
            root_id: self.root_id,
            spawn_path,
            logical_ordinal,
        }
    }

    pub fn from_flat_id(task_id: u32) -> Self {
        if task_id == 0 {
            Self::root(0)
        } else {
            Self {
                version: EXEC_IDENTITY_VERSION,
                root_id: 0,
                spawn_path: vec![task_id],
                logical_ordinal: u64::from(task_id),
            }
        }
    }

    pub fn canonical_id(&self) -> String {
        let mut out = format!("v{}:t{}", self.version, self.root_id);
        for seg in &self.spawn_path {
            out.push('/');
            out.push_str(&seg.to_string());
        }
        out
    }

    pub fn digest(&self) -> String {
        let mut h = Hasher::new("slime.task.v1");
        h.field_u16(self.version);
        h.field_u64(self.root_id);
        h.field_u64(self.spawn_path.len() as u64);
        for &seg in &self.spawn_path {
            h.field_u32(seg);
        }
        h.field_u64(self.logical_ordinal);
        h.finish_hex()
    }

    fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "task")
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("root_id", Json::Uint(self.root_id)),
            (
                "spawn_path",
                Json::Arr(self.spawn_path.iter().map(|&n| Json::Uint(u64::from(n))).collect()),
            ),
            ("logical_ordinal", Json::Uint(self.logical_ordinal)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "task")?;
        check_allowed_keys(obj, &["version", "root_id", "spawn_path", "logical_ordinal"], "task")?;
        let version = req_version(obj, "task")?;
        let path_arr = obj
            .get("spawn_path")
            .and_then(Json::as_arr)
            .ok_or_else(|| IdentityError::new(InconclusiveReason::Corrupt, "task missing spawn_path"))?;
        let mut spawn_path = Vec::with_capacity(path_arr.len());
        for item in path_arr {
            let n = item
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    IdentityError::new(InconclusiveReason::Corrupt, "task spawn_path entry invalid")
                })?;
            spawn_path.push(n);
        }
        let task = Self {
            version,
            root_id: req_u64(obj, "root_id", "task")?,
            spawn_path,
            logical_ordinal: req_u64(obj, "logical_ordinal", "task")?,
        };
        task.validate()?;
        Ok(task)
    }
}

/// Versioned span identity separating the edit/rename-invariant semantic key from
/// human display coordinates (no absolute local paths enter the identity).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpanIdentity {
    pub version: u16,
    pub module: String,
    pub func: String,
    pub op_kind: String,
    pub op_target: String,
    pub occurrence: u32,
    pub file_label: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

impl SpanIdentity {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        module: impl Into<String>,
        func: impl Into<String>,
        op_kind: impl Into<String>,
        op_target: impl Into<String>,
        occurrence: u32,
        file_label: &str,
        line: u32,
        col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Self {
        Self {
            version: EXEC_IDENTITY_VERSION,
            module: module.into(),
            func: func.into(),
            op_kind: op_kind.into(),
            op_target: op_target.into(),
            occurrence,
            file_label: basename(file_label).to_owned(),
            line,
            col,
            end_line,
            end_col,
        }
    }

    /// Semantic digest invariant to unrelated local renames, comments, whitespace,
    /// line/col/byte shifts, and compiler local/register numbering.
    pub fn semantic_digest(&self) -> String {
        let mut h = Hasher::new("slime.span.v1");
        h.field_u16(self.version);
        h.field_str(&self.module);
        h.field_str(&self.func);
        h.field_str(&self.op_kind);
        h.field_str(&self.op_target);
        h.field_u32(self.occurrence);
        h.finish_hex()
    }

    pub fn locator_label(&self) -> String {
        if self.file_label.is_empty() {
            format!("{}:{}", self.line, self.col)
        } else {
            format!("{}:{}:{}", self.file_label, self.line, self.col)
        }
    }

    fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "span")?;
        if self.file_label.contains('/') || self.file_label.contains('\\') {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("span file_label `{}` must be a normalized basename", self.file_label),
            ));
        }
        if self.end_line < self.line || (self.end_line == self.line && self.end_col < self.col) {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!(
                    "inverted span range {}:{}..{}:{}",
                    self.line, self.col, self.end_line, self.end_col
                ),
            ));
        }
        Ok(())
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("module", Json::s(&self.module)),
            ("func", Json::s(&self.func)),
            ("op_kind", Json::s(&self.op_kind)),
            ("op_target", Json::s(&self.op_target)),
            ("occurrence", Json::Uint(u64::from(self.occurrence))),
            ("file_label", Json::s(&self.file_label)),
            ("line", Json::Uint(u64::from(self.line))),
            ("col", Json::Uint(u64::from(self.col))),
            ("end_line", Json::Uint(u64::from(self.end_line))),
            ("end_col", Json::Uint(u64::from(self.end_col))),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "span")?;
        check_allowed_keys(
            obj,
            &[
                "version",
                "module",
                "func",
                "op_kind",
                "op_target",
                "occurrence",
                "file_label",
                "line",
                "col",
                "end_line",
                "end_col",
            ],
            "span",
        )?;
        let s = Self {
            version: req_version(obj, "span")?,
            module: req_str(obj, "module", "span")?.to_owned(),
            func: req_str(obj, "func", "span")?.to_owned(),
            op_kind: req_str(obj, "op_kind", "span")?.to_owned(),
            op_target: req_str(obj, "op_target", "span")?.to_owned(),
            occurrence: req_u32(obj, "occurrence", "span")?,
            file_label: req_str(obj, "file_label", "span")?.to_owned(),
            line: req_u32(obj, "line", "span")?,
            col: req_u32(obj, "col", "span")?,
            end_line: req_u32(obj, "end_line", "span")?,
            end_col: req_u32(obj, "end_col", "span")?,
        };
        s.validate()?;
        Ok(s)
    }
}

/// Kind of logical operation (keeps `RunEventKind` aligned verbatim with `contracts/v007_ops.toml`
/// while distinguishing non-atomic local stores from `AtomicStore`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperationKind {
    RunEvent(RunEventKind),
    LocalStore,
}

impl From<RunEventKind> for OperationKind {
    fn from(k: RunEventKind) -> Self {
        Self::RunEvent(k)
    }
}

impl OperationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RunEvent(k) => k.as_str(),
            Self::LocalStore => "local_store",
        }
    }

    fn from_str_tag(s: &str) -> Option<Self> {
        if s == "local_store" {
            return Some(Self::LocalStore);
        }
        [
            RunEventKind::CapCall,
            RunEventKind::FsMetaRef,
            RunEventKind::Cancel,
            RunEventKind::RequestStart,
            RunEventKind::TxPrestate,
            RunEventKind::TxCommitIntent,
            RunEventKind::TxOutcome,
            RunEventKind::ResponseSent,
            RunEventKind::ClientDisconnect,
            RunEventKind::RecordGap,
            RunEventKind::HandleOpen,
            RunEventKind::HandleClose,
            RunEventKind::ChanSend,
            RunEventKind::ChanRecv,
            RunEventKind::LockAcquire,
            RunEventKind::LockRelease,
            RunEventKind::AtomicLoad,
            RunEventKind::AtomicStore,
            RunEventKind::ChanClose,
            RunEventKind::ChanTrySend,
            RunEventKind::ChanWait,
            RunEventKind::ChanWake,
            RunEventKind::ChanTimeout,
            RunEventKind::ChanCancel,
            RunEventKind::TaskPark,
            RunEventKind::TaskResume,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
        .map(Self::RunEvent)
    }
}

/// Versioned logical operation identity across VM, JIT, and optimized native builds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OperationIdentity {
    pub version: u16,
    pub kind: OperationKind,
    pub target: String,
    pub func: String,
    pub occurrence: u32,
    /// `true` for observable logical operations that must survive optimization;
    /// `false` for optimizer-elidable internal steps.
    pub opt_invariant: bool,
}

impl OperationIdentity {
    pub fn new(
        kind: impl Into<OperationKind>,
        target: impl Into<String>,
        func: impl Into<String>,
        occurrence: u32,
        opt_invariant: bool,
    ) -> Self {
        Self {
            version: EXEC_IDENTITY_VERSION,
            kind: kind.into(),
            target: target.into(),
            func: func.into(),
            occurrence,
            opt_invariant,
        }
    }

    pub fn digest(&self) -> String {
        let mut h = Hasher::new("slime.op.v1");
        h.field_u16(self.version);
        h.field_str(self.kind.as_str());
        h.field_str(&self.target);
        h.field_str(&self.func);
        h.field_u32(self.occurrence);
        h.finish_hex()
    }

    fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "operation")
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("kind", Json::s(self.kind.as_str())),
            ("target", Json::s(&self.target)),
            ("func", Json::s(&self.func)),
            ("occurrence", Json::Uint(u64::from(self.occurrence))),
            ("opt_invariant", Json::Bool(self.opt_invariant)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "operation")?;
        check_allowed_keys(
            obj,
            &["version", "kind", "target", "func", "occurrence", "opt_invariant"],
            "operation",
        )?;
        let version = req_version(obj, "operation")?;
        let raw_kind = req_str(obj, "kind", "operation")?;
        let kind = OperationKind::from_str_tag(raw_kind).ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("unknown OperationKind `{raw_kind}`"),
            )
        })?;
        let op = Self {
            version,
            kind,
            target: req_str(obj, "target", "operation")?.to_owned(),
            func: req_str(obj, "func", "operation")?.to_owned(),
            occurrence: req_u32(obj, "occurrence", "operation")?,
            opt_invariant: req_bool(obj, "opt_invariant", "operation")?,
        };
        op.validate()?;
        Ok(op)
    }
}

/// Versioned event identity separating run-scoped `instance_id` from cross-engine `logical_key`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EventIdentity {
    pub version: u16,
    pub run_id: String,
    pub task: TaskIdentity,
    pub op: OperationIdentity,
    pub logical_seq: u64,
}

impl EventIdentity {
    pub fn new(run_id: impl Into<String>, task: TaskIdentity, op: OperationIdentity, logical_seq: u64) -> Self {
        Self {
            version: EXEC_IDENTITY_VERSION,
            run_id: run_id.into(),
            task,
            op,
            logical_seq,
        }
    }

    /// Stable cross-engine key (excludes `run_id` and raw `logical_seq` so
    /// optimization elision and unrelated edits cannot shift logical identity).
    pub fn logical_key(&self) -> String {
        let mut h = Hasher::new("slime.event.v1");
        h.field_u16(self.version);
        h.field_str(&self.task.canonical_id());
        h.field_str(&self.op.digest());
        h.finish_hex()
    }

    /// Unique identifier scoped to one concrete run event instance.
    pub fn instance_id(&self) -> String {
        let mut h = Hasher::new("slime.event.instance.v1");
        h.field_str(&self.run_id);
        h.field_u64(self.logical_seq);
        h.field_str(&self.logical_key());
        h.finish_hex()
    }

    fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "event")?;
        if self.run_id.is_empty() {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                "event run_id must be non-empty",
            ));
        }
        self.task.validate()?;
        self.op.validate()?;
        Ok(())
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("run_id", Json::s(&self.run_id)),
            ("task", self.task.to_json()),
            ("op", self.op.to_json()),
            ("logical_seq", Json::Uint(self.logical_seq)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "event_id")?;
        check_allowed_keys(obj, &["version", "run_id", "task", "op", "logical_seq"], "event_id")?;
        let id = Self {
            version: req_version(obj, "event_id")?,
            run_id: req_str(obj, "run_id", "event_id")?.to_owned(),
            task: TaskIdentity::from_json(req_val(obj, "task", "event_id")?)?,
            op: OperationIdentity::from_json(req_val(obj, "op", "event_id")?)?,
            logical_seq: req_u64(obj, "logical_seq", "event_id")?,
        };
        id.validate()?;
        Ok(id)
    }
}

/// Complete versioned execution event carrying identity, span, resource, provenance, and precision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityEvent {
    pub id: EventIdentity,
    pub span: SpanIdentity,
    pub resource: Option<ResourceIdentity>,
    pub data_class: DataClass,
    pub precision: Precision,
    pub payload_digest: Option<String>,
    pub value_encoding: Option<String>,
}

impl IdentityEvent {
    pub fn logical_key(&self) -> String {
        self.id.logical_key()
    }

    pub fn family(&self) -> &str {
        self.id.op.kind.as_str()
    }

    fn validate(&self) -> Result<(), IdentityError> {
        self.id.validate()?;
        self.span.validate()?;
        if let Some(res) = &self.resource {
            res.validate()?;
        }
        self.precision.validate()?;
        match self.data_class {
            DataClass::Omitted(_) => {
                if self.payload_digest.is_some() || self.value_encoding.is_some() {
                    return Err(IdentityError::new(
                        InconclusiveReason::Corrupt,
                        "omitted event must not carry payload_digest or value_encoding",
                    ));
                }
                if self.precision != Precision::Unavailable {
                    return Err(IdentityError::new(
                        InconclusiveReason::Corrupt,
                        "omitted event must carry unavailable precision",
                    ));
                }
            }
            DataClass::SampledMetric => {
                if !matches!(self.precision, Precision::Sampled { .. }) {
                    return Err(IdentityError::new(
                        InconclusiveReason::Corrupt,
                        "sampled_metric event must carry sampled precision",
                    ));
                }
            }
            DataClass::ObservedExternal | DataClass::Computed => {}
        }
        Ok(())
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("id", self.id.to_json()),
            ("span", self.span.to_json()),
            (
                "resource",
                self.resource.as_ref().map_or(Json::Null, ResourceIdentity::to_json),
            ),
            ("data_class", self.data_class.to_json()),
            ("precision", self.precision.to_json()),
            (
                "payload_digest",
                self.payload_digest.as_deref().map_or(Json::Null, Json::s),
            ),
            (
                "value_encoding",
                self.value_encoding.as_deref().map_or(Json::Null, Json::s),
            ),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "event")?;
        check_allowed_keys(
            obj,
            &[
                "id",
                "span",
                "resource",
                "data_class",
                "precision",
                "payload_digest",
                "value_encoding",
            ],
            "event",
        )?;
        let resource = match req_val(obj, "resource", "event")? {
            Json::Null => None,
            v => Some(ResourceIdentity::from_json(v)?),
        };
        let ev = Self {
            id: EventIdentity::from_json(req_val(obj, "id", "event")?)?,
            span: SpanIdentity::from_json(req_val(obj, "span", "event")?)?,
            resource,
            data_class: DataClass::from_json(req_val(obj, "data_class", "event")?)?,
            precision: Precision::from_json(req_val(obj, "precision", "event")?)?,
            payload_digest: opt_str(obj, "payload_digest", "event")?.map(str::to_owned),
            value_encoding: opt_str(obj, "value_encoding", "event")?.map(str::to_owned),
        };
        ev.validate()?;
        Ok(ev)
    }
}

/// Directed happens-before edge kind linking two logical events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CausalEdgeKind {
    ProgramOrder,
    SpawnChild,
    JoinChild,
    ChannelSendRecv,
    LockHandoff,
    WakeWaiter,
    RequestToTx,
    TxIntentToOutcome,
    TxToResponse,
    WriteToRead,
    CancelPropagate,
}

impl CausalEdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProgramOrder => "program_order",
            Self::SpawnChild => "spawn_child",
            Self::JoinChild => "join_child",
            Self::ChannelSendRecv => "channel_send_recv",
            Self::LockHandoff => "lock_handoff",
            Self::WakeWaiter => "wake_waiter",
            Self::RequestToTx => "request_to_tx",
            Self::TxIntentToOutcome => "tx_intent_to_outcome",
            Self::TxToResponse => "tx_to_response",
            Self::WriteToRead => "write_to_read",
            Self::CancelPropagate => "cancel_propagate",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "program_order" => Some(Self::ProgramOrder),
            "spawn_child" => Some(Self::SpawnChild),
            "join_child" => Some(Self::JoinChild),
            "channel_send_recv" => Some(Self::ChannelSendRecv),
            "lock_handoff" => Some(Self::LockHandoff),
            "wake_waiter" => Some(Self::WakeWaiter),
            "request_to_tx" => Some(Self::RequestToTx),
            "tx_intent_to_outcome" => Some(Self::TxIntentToOutcome),
            "tx_to_response" => Some(Self::TxToResponse),
            "write_to_read" => Some(Self::WriteToRead),
            "cancel_propagate" => Some(Self::CancelPropagate),
            _ => None,
        }
    }
}

/// Directed causal edge between two events' `logical_key`s.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CausalEdge {
    pub from: String,
    pub to: String,
    pub kind: CausalEdgeKind,
    pub resource: Option<ResourceIdentity>,
}

impl CausalEdge {
    fn to_json(&self) -> Json {
        Json::obj([
            ("from", Json::s(&self.from)),
            ("to", Json::s(&self.to)),
            ("kind", Json::s(self.kind.as_str())),
            (
                "resource",
                self.resource.as_ref().map_or(Json::Null, ResourceIdentity::to_json),
            ),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "causal_edge")?;
        check_allowed_keys(obj, &["from", "to", "kind", "resource"], "causal_edge")?;
        let kind_raw = req_str(obj, "kind", "causal_edge")?;
        let kind = CausalEdgeKind::parse(kind_raw).ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::BrokenCausalEdge,
                format!("unknown causal edge kind `{kind_raw}`"),
            )
        })?;
        let resource = match req_val(obj, "resource", "causal_edge")? {
            Json::Null => None,
            v => Some(ResourceIdentity::from_json(v)?),
        };
        Ok(Self {
            from: req_str(obj, "from", "causal_edge")?.to_owned(),
            to: req_str(obj, "to", "causal_edge")?.to_owned(),
            kind,
            resource,
        })
    }
}

/// Explicit record of what an execution trace captured, sampled, redacted, dropped, or omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageManifest {
    pub version: u16,
    pub engine: ExecutionEngine,
    pub opt_level: String,
    pub build_id: String,
    pub fidelity: ReplayFidelity,
    pub covered_families: BTreeSet<String>,
    pub omitted_families: BTreeMap<String, OmissionReason>,
    pub sampled_families: BTreeSet<String>,
    pub dropped_events: u64,
    pub truncated: bool,
    pub redacted_fields: Vec<String>,
    pub event_count: u64,
    pub complete: bool,
}

impl CoverageManifest {
    pub fn is_truly_complete(&self) -> bool {
        self.version == EXEC_IDENTITY_VERSION
            && self.complete
            && !self.truncated
            && self.dropped_events == 0
            && self.omitted_families.is_empty()
            && self.sampled_families.is_empty()
            && self.redacted_fields.is_empty()
            && self.fidelity == ReplayFidelity::Exact
    }

    fn to_json(&self) -> Json {
        let mut omitted = BTreeMap::new();
        for (k, v) in &self.omitted_families {
            omitted.insert(k.clone(), Json::s(v.as_str()));
        }
        Json::obj([
            ("version", Json::Uint(u64::from(self.version))),
            ("engine", Json::s(self.engine.as_str())),
            ("opt_level", Json::s(&self.opt_level)),
            ("build_id", Json::s(&self.build_id)),
            ("fidelity", Json::s(self.fidelity.as_str())),
            (
                "covered_families",
                Json::Arr(self.covered_families.iter().map(Json::s).collect()),
            ),
            ("omitted_families", Json::Obj(omitted)),
            (
                "sampled_families",
                Json::Arr(self.sampled_families.iter().map(Json::s).collect()),
            ),
            ("dropped_events", Json::Uint(self.dropped_events)),
            ("truncated", Json::Bool(self.truncated)),
            (
                "redacted_fields",
                Json::Arr(self.redacted_fields.iter().map(Json::s).collect()),
            ),
            ("event_count", Json::Uint(self.event_count)),
            ("complete", Json::Bool(self.complete)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, IdentityError> {
        let obj = expect_obj(j, "manifest")?;
        check_allowed_keys(
            obj,
            &[
                "version",
                "engine",
                "opt_level",
                "build_id",
                "fidelity",
                "covered_families",
                "omitted_families",
                "sampled_families",
                "dropped_events",
                "truncated",
                "redacted_fields",
                "event_count",
                "complete",
            ],
            "manifest",
        )?;
        let version = req_version(obj, "manifest")?;
        let eng_raw = req_str(obj, "engine", "manifest")?;
        let engine = ExecutionEngine::parse(eng_raw).ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("unknown execution engine `{eng_raw}`"),
            )
        })?;
        let fidelity = match req_str(obj, "fidelity", "manifest")? {
            "exact" => ReplayFidelity::Exact,
            "local_fast_math" => ReplayFidelity::LocalFastMath,
            "boundary_tainted" => ReplayFidelity::BoundaryTainted,
            other => {
                return Err(IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("unknown fidelity `{other}`"),
                ));
            }
        };
        let covered_families = req_sorted_unique_set(obj, "covered_families", "manifest")?;
        let sampled_families = req_sorted_unique_set(obj, "sampled_families", "manifest")?;
        let omitted_obj = expect_obj(req_val(obj, "omitted_families", "manifest")?, "omitted_families")?;
        let mut omitted_families = BTreeMap::new();
        for (k, v) in omitted_obj {
            let raw = v.as_str().ok_or_else(|| {
                IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("omitted_families `{k}` must be a string"),
                )
            })?;
            let reason = OmissionReason::parse(raw).ok_or_else(|| {
                IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("unknown omission reason `{raw}` for `{k}`"),
                )
            })?;
            omitted_families.insert(k.clone(), reason);
        }
        let redacted_arr = req_val(obj, "redacted_fields", "manifest")?
            .as_arr()
            .ok_or_else(|| {
                IdentityError::new(InconclusiveReason::Corrupt, "redacted_fields must be array")
            })?;
        let mut redacted_fields = Vec::with_capacity(redacted_arr.len());
        for v in redacted_arr {
            redacted_fields.push(
                v.as_str()
                    .ok_or_else(|| {
                        IdentityError::new(
                            InconclusiveReason::Corrupt,
                            "redacted_fields entry must be string",
                        )
                    })?
                    .to_owned(),
            );
        }
        Ok(Self {
            version,
            engine,
            opt_level: req_str(obj, "opt_level", "manifest")?.to_owned(),
            build_id: req_str(obj, "build_id", "manifest")?.to_owned(),
            fidelity,
            covered_families,
            omitted_families,
            sampled_families,
            dropped_events: req_u64(obj, "dropped_events", "manifest")?,
            truncated: req_bool(obj, "truncated", "manifest")?,
            redacted_fields,
            event_count: req_u64(obj, "event_count", "manifest")?,
            complete: req_bool(obj, "complete", "manifest")?,
        })
    }
}

/// Self-contained versioned execution identity trace (`SLMEID01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityTrace {
    pub version: u16,
    pub manifest: CoverageManifest,
    pub events: Vec<IdentityEvent>,
    pub causal_edges: Vec<CausalEdge>,
}

/// Pair of matching logical events linked across two execution traces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedEventPair {
    pub logical_key: String,
    pub baseline_span: SpanIdentity,
    pub candidate_span: SpanIdentity,
    pub data_class: DataClass,
}

/// Explicit three-valued outcome when comparing or linking two execution traces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservationVerdict {
    Match {
        linked_events: Vec<LinkedEventPair>,
    },
    Mismatch {
        reason: String,
        event_key: Option<String>,
        expected: String,
        actual: String,
    },
    Inconclusive {
        code: &'static str,
        reason: InconclusiveReason,
        detail: String,
    },
}

impl ObservationVerdict {
    fn inconclusive(reason: InconclusiveReason, detail: impl Into<String>) -> Self {
        Self::Inconclusive {
            code: reason.code(),
            reason,
            detail: detail.into(),
        }
    }
}

/// Causal blame attribution resolved from logical identities (never raw byte offsets).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameAttribution {
    pub event_key: String,
    pub span: SpanIdentity,
    pub op: OperationIdentity,
    pub task: TaskIdentity,
    pub resource: Option<ResourceIdentity>,
    pub data_class: DataClass,
    pub precision: Precision,
    pub causal_chain: Vec<String>,
}

impl IdentityTrace {
    /// Validate structural integrity, version compatibility, duplicate keys, and causal DAG.
    pub fn validate(&self) -> Result<(), IdentityError> {
        check_version(self.version, "trace")?;
        check_version(self.manifest.version, "manifest")?;
        if self.events.len() > MAX_IDENTITY_EVENTS {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("event count {} exceeds MAX_IDENTITY_EVENTS", self.events.len()),
            ));
        }
        if self.manifest.event_count != self.events.len() as u64 {
            return Err(IdentityError::new(
                InconclusiveReason::Truncated,
                format!(
                    "manifest event_count {} does not match decoded {} events",
                    self.manifest.event_count,
                    self.events.len()
                ),
            ));
        }
        check_sorted_unique_strings(&self.manifest.redacted_fields, "manifest.redacted_fields")?;
        let mut keys = BTreeSet::new();
        for ev in &self.events {
            ev.validate()?;
            if self.manifest.complete {
                let fam = ev.family();
                if !self.manifest.covered_families.contains(fam)
                    || self.manifest.omitted_families.contains_key(fam)
                    || self.manifest.sampled_families.contains(fam)
                {
                    return Err(IdentityError::new(
                        InconclusiveReason::Corrupt,
                        format!("complete manifest does not cleanly cover event family `{fam}`"),
                    ));
                }
            }
            let key = ev.logical_key();
            if !keys.insert(key.clone()) {
                return Err(IdentityError::new(
                    InconclusiveReason::AmbiguousIdentity,
                    format!("duplicate logical event key `{key}`"),
                ));
            }
        }
        validate_causal_graph(&keys, &self.causal_edges)
    }

    /// Convert a `SLMRUN01` archive into a versioned [`IdentityTrace`].
    pub fn from_slimerun(
        archive: &SlimerunArchive,
        engine: ExecutionEngine,
        opt_level: &str,
        run_id: &str,
    ) -> Result<Self, IdentityError> {
        if archive.header.version != SLMRUN_VERSION {
            return Err(IdentityError::new(
                InconclusiveReason::IncompatibleVersion,
                format!(
                    "unsupported SLMRUN01 version {} (expected {SLMRUN_VERSION})",
                    archive.header.version
                ),
            ));
        }
        if archive.header.portable && archive.header.fidelity != ReplayFidelity::Exact {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!(
                    "SLMRUN01 marks portable=true with non-exact fidelity `{}`",
                    archive.header.fidelity.as_str()
                ),
            ));
        }
        let precision = match archive.header.fidelity {
            ReplayFidelity::Exact => Precision::BitExact,
            ReplayFidelity::LocalFastMath => Precision::LocalFastMath,
            ReplayFidelity::BoundaryTainted => Precision::Unavailable,
        };
        let mut covered = BTreeSet::new();
        let mut omitted = BTreeMap::new();
        let mut op_counts: BTreeMap<(String, String, &'static str, u32), u32> = BTreeMap::new();
        let mut last_send_by_target: BTreeMap<u32, VecDeque<String>> = BTreeMap::new();
        let mut last_lock_release: BTreeMap<u32, String> = BTreeMap::new();
        let mut last_task_event: BTreeMap<u32, String> = BTreeMap::new();
        let mut seen_seqs = BTreeSet::new();
        let mut events = Vec::with_capacity(archive.events.len());
        let mut edges = Vec::new();
        let mut has_gap = false;

        for ev in &archive.events {
            if ev.seq == 0 || !seen_seqs.insert(ev.seq) {
                has_gap = true;
                omitted.insert("seq_integrity".to_owned(), OmissionReason::Corrupt);
            }
            let fam = ev.kind.as_str().to_owned();
            if ev.kind == RunEventKind::RecordGap {
                has_gap = true;
                omitted.insert(fam.clone(), OmissionReason::Truncated);
            } else {
                covered.insert(fam.clone());
            }
            let target = ev.target_id.to_string();
            let occ = {
                let c = op_counts
                    .entry((fam.clone(), target.clone(), "<runtime>", ev.task_id))
                    .or_insert(0);
                let cur = *c;
                *c += 1;
                cur
            };
            let task = TaskIdentity::from_flat_id(ev.task_id);
            let op = OperationIdentity::new(ev.kind, target.clone(), "<runtime>", occ, true);
            let id = EventIdentity::new(run_id, task, op, ev.seq);
            let span = SpanIdentity::new("slimerun", "<runtime>", ev.kind.as_str(), target, occ, "", 0, 0, 0, 0);
            let resource = resource_for_slimerun(ev.kind, ev.target_id);
            let (data_class, ev_precision, payload_digest, value_encoding) =
                if ev.kind == RunEventKind::RecordGap {
                    (DataClass::Omitted(OmissionReason::Truncated), Precision::Unavailable, None, None)
                } else {
                    let mut h = Hasher::new("slime.slimerun.payload.v1");
                    h.field_u64(ev.arg_hash);
                    h.field_u64(ev.value);
                    (
                        classify_run_event(ev.kind),
                        precision,
                        Some(h.finish_hex()),
                        Some(format!("u64:{}:{}", ev.arg_hash, ev.value)),
                    )
                };
            let key = id.logical_key();
            if let Some(prev) = last_task_event.insert(ev.task_id, key.clone()) {
                edges.push(CausalEdge {
                    from: prev,
                    to: key.clone(),
                    kind: CausalEdgeKind::ProgramOrder,
                    resource: None,
                });
            }
            match ev.kind {
                RunEventKind::ChanSend | RunEventKind::ChanTrySend => {
                    last_send_by_target.entry(ev.target_id).or_default().push_back(key.clone());
                }
                RunEventKind::ChanRecv => {
                    if let Some(send_key) = last_send_by_target.entry(ev.target_id).or_default().pop_front() {
                        edges.push(CausalEdge {
                            from: send_key,
                            to: key.clone(),
                            kind: CausalEdgeKind::ChannelSendRecv,
                            resource: resource.clone(),
                        });
                    }
                }
                RunEventKind::LockRelease => {
                    last_lock_release.insert(ev.target_id, key.clone());
                }
                RunEventKind::LockAcquire => {
                    if let Some(rel_key) = last_lock_release.get(&ev.target_id) {
                        edges.push(CausalEdge {
                            from: rel_key.clone(),
                            to: key.clone(),
                            kind: CausalEdgeKind::LockHandoff,
                            resource: resource.clone(),
                        });
                    }
                }
                _ => {}
            }
            events.push(IdentityEvent {
                id,
                span,
                resource,
                data_class,
                precision: ev_precision,
                payload_digest,
                value_encoding,
            });
        }
        if let Some(&max_seq) = seen_seqs.last() {
            if max_seq != seen_seqs.len() as u64 {
                has_gap = true;
                omitted.insert("seq_gap".to_owned(), OmissionReason::Truncated);
            }
        }

        Ok(Self {
            version: EXEC_IDENTITY_VERSION,
            manifest: CoverageManifest {
                version: EXEC_IDENTITY_VERSION,
                engine,
                opt_level: opt_level.to_owned(),
                build_id: hex_bytes(&archive.header.build_sha256),
                fidelity: archive.header.fidelity,
                covered_families: covered,
                omitted_families: omitted,
                sampled_families: BTreeSet::new(),
                dropped_events: 0,
                truncated: has_gap,
                redacted_fields: Vec::new(),
                event_count: events.len() as u64,
                complete: !has_gap && archive.header.fidelity == ReplayFidelity::Exact,
            },
            events,
            causal_edges: edges,
        })
    }

    /// Convert a `SLMRUN02` [`RequestArchive`] into a versioned [`IdentityTrace`].
    pub fn from_request_archive(
        archive: &RequestArchive,
        engine: ExecutionEngine,
        opt_level: &str,
        run_id: &str,
    ) -> Result<Self, IdentityError> {
        if archive.header.format_version != crate::request_run::SLMRUN02_VERSION {
            return Err(IdentityError::new(
                InconclusiveReason::IncompatibleVersion,
                format!(
                    "unsupported SLMRUN02 version {}",
                    archive.header.format_version
                ),
            ));
        }
        let rec = archive.reconcile();
        let mut covered = BTreeSet::new();
        let mut omitted = BTreeMap::new();
        let mut op_counts: BTreeMap<(String, String, String, u32), u32> = BTreeMap::new();
        let mut req_start_key: BTreeMap<String, String> = BTreeMap::new();
        let mut tx_intent_key: BTreeMap<(String, LogicalHandle), String> = BTreeMap::new();
        let mut last_tx_outcome_key: BTreeMap<String, String> = BTreeMap::new();
        let mut events = Vec::with_capacity(archive.events.len());
        let mut edges = Vec::new();

        for ev in &archive.events {
            let fam = ev.kind.as_str().to_owned();
            if ev.kind == RunEventKind::RecordGap {
                omitted.insert(fam.clone(), OmissionReason::Truncated);
            } else {
                covered.insert(fam.clone());
            }
            let target = ev
                .payload
                .get("handle_kind")
                .and_then(Json::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if ev.request_id.is_empty() {
                        fam.clone()
                    } else {
                        ev.request_id.clone()
                    }
                });
            let func = ev
                .span
                .as_ref()
                .map_or("<request>", |s| s.func.as_str());
            let occ = {
                let c = op_counts
                    .entry((fam.clone(), target.clone(), func.to_owned(), ev.task_id))
                    .or_insert(0);
                let cur = *c;
                *c += 1;
                cur
            };
            let task = TaskIdentity::from_flat_id(ev.task_id);
            let op = OperationIdentity::new(ev.kind, target.clone(), func, occ, true);
            let id = EventIdentity::new(run_id, task, op, ev.seq);
            let (file_label, line, col) = ev
                .span
                .as_ref()
                .map_or(("", 0, 0), |s| (s.file.as_str(), s.line, s.col));
            let span = SpanIdentity::new(
                &archive.header.schema_id,
                func,
                ev.kind.as_str(),
                target,
                occ,
                file_label,
                line,
                col,
                line,
                col,
            );
            let resource = ev.handle.and_then(|h| {
                let fam_str = ev.payload.get("handle_kind").and_then(Json::as_str)?;
                let rf = ResourceFamily::parse(fam_str)?;
                ResourceIdentity::new(rf, h, "").ok()
            });
            let (data_class, precision, payload_digest, value_encoding) =
                if ev.kind == RunEventKind::RecordGap {
                    (DataClass::Omitted(OmissionReason::Truncated), Precision::Unavailable, None, None)
                } else if json_contains_redacted(&ev.payload) {
                    omitted.insert(fam.clone(), OmissionReason::Redacted);
                    (DataClass::Omitted(OmissionReason::Redacted), Precision::Unavailable, None, None)
                } else {
                    let compact = ev.payload.to_compact();
                    let p = if ev.monotonic_ns.is_some() {
                        Precision::MonotonicClock { resolution_ns: 1 }
                    } else {
                        Precision::LogicalOrderOnly
                    };
                    (
                        classify_run_event(ev.kind),
                        p,
                        Some(sha256_hex(compact.as_bytes())),
                        Some(compact),
                    )
                };
            let key = id.logical_key();
            match ev.kind {
                RunEventKind::RequestStart => {
                    req_start_key.insert(ev.request_id.clone(), key.clone());
                }
                RunEventKind::TxCommitIntent => {
                    if let Some(start) = req_start_key.get(&ev.request_id) {
                        edges.push(CausalEdge {
                            from: start.clone(),
                            to: key.clone(),
                            kind: CausalEdgeKind::RequestToTx,
                            resource: resource.clone(),
                        });
                    }
                    if let Some(h) = ev.handle {
                        tx_intent_key.insert((ev.request_id.clone(), h), key.clone());
                    }
                }
                RunEventKind::TxOutcome => {
                    if let Some(h) = ev.handle {
                        if let Some(intent) = tx_intent_key.remove(&(ev.request_id.clone(), h)) {
                            edges.push(CausalEdge {
                                from: intent,
                                to: key.clone(),
                                kind: CausalEdgeKind::TxIntentToOutcome,
                                resource: resource.clone(),
                            });
                        }
                    }
                    last_tx_outcome_key.insert(ev.request_id.clone(), key.clone());
                }
                RunEventKind::ResponseSent => {
                    if let Some(tx) = last_tx_outcome_key.get(&ev.request_id) {
                        edges.push(CausalEdge {
                            from: tx.clone(),
                            to: key.clone(),
                            kind: CausalEdgeKind::TxToResponse,
                            resource: resource.clone(),
                        });
                    }
                }
                _ => {}
            }
            events.push(IdentityEvent {
                id,
                span,
                resource,
                data_class,
                precision,
                payload_digest,
                value_encoding,
            });
        }
        if archive.header.dropped_events > 0 {
            omitted.insert("dropped".to_owned(), OmissionReason::RingOverflow);
        }
        if archive.header.dropped_bytes > 0 {
            omitted.insert("dropped_bytes".to_owned(), OmissionReason::ByteLimit);
        }
        if !archive.header.redacted_fields.is_empty() {
            omitted.insert("redacted_fields".to_owned(), OmissionReason::Redacted);
        }
        let mut redacted_fields = archive.header.redacted_fields.clone();
        redacted_fields.sort();
        redacted_fields.dedup();
        let fidelity = match archive.header.fidelity.as_str() {
            "exact" => ReplayFidelity::Exact,
            "local_fast_math" => ReplayFidelity::LocalFastMath,
            "boundary_tainted" => ReplayFidelity::BoundaryTainted,
            other => {
                return Err(IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("unknown SLMRUN02 fidelity `{other}`"),
                ));
            }
        };
        Ok(Self {
            version: EXEC_IDENTITY_VERSION,
            manifest: CoverageManifest {
                version: EXEC_IDENTITY_VERSION,
                engine,
                opt_level: opt_level.to_owned(),
                build_id: archive.header.package_sha256.clone(),
                fidelity,
                covered_families: covered,
                omitted_families: omitted,
                sampled_families: BTreeSet::new(),
                dropped_events: archive.header.dropped_events,
                truncated: archive.truncated_tail,
                redacted_fields,
                event_count: events.len() as u64,
                complete: rec.complete && fidelity == ReplayFidelity::Exact,
            },
            events,
            causal_edges: edges,
        })
    }

    /// Build a versioned [`IdentityTrace`] from VM scalar store & provider observations.
    /// Semantic identities exclude unrelated local names and UTF-8 byte offsets so
    /// renaming an unrelated local never changes blame attribution.
    pub fn from_vm_observations(
        observations: &[Observation],
        module: &Module,
        file_label: impl Fn(u32) -> String,
        opt_level: &str,
        run_id: &str,
        truncated: bool,
        redacted: bool,
    ) -> Self {
        let mut covered = BTreeSet::new();
        let mut omitted = BTreeMap::new();
        let mut op_counts: BTreeMap<(String, String, String, u32), u32> = BTreeMap::new();
        let mut last_store_by_target: BTreeMap<String, String> = BTreeMap::new();
        let mut last_task_event: BTreeMap<u32, String> = BTreeMap::new();
        let mut events = Vec::with_capacity(observations.len());
        let mut edges = Vec::new();

        for (seq, obs) in (1u64..).zip(observations.iter()) {
            let (task_id, kind, func, target, data_class, precision, value_encoding, file, line, col) =
                match obs {
                    Observation::Store {
                        task_id,
                        object,
                        function,
                        span,
                        after,
                        ..
                    } => {
                        let fn_name = module
                            .functions
                            .get(function.index())
                            .map_or("<fn>", |f| f.name.as_str());
                        let enc = after.encode();
                        (
                            *task_id,
                            OperationKind::LocalStore,
                            fn_name.to_owned(),
                            object.name.clone(),
                            DataClass::Computed,
                            Precision::BitExact,
                            enc,
                            file_label(span.file),
                            0,
                            0,
                        )
                    }
                    Observation::Provider {
                        task_id,
                        cap,
                        method,
                        arguments,
                        outcome,
                    } => {
                        let tgt = format!("{cap}.{method}");
                        let enc = format!("{arguments}->{outcome}");
                        let dc = if outcome == "<unavailable>" {
                            DataClass::Omitted(OmissionReason::Redacted)
                        } else if arguments == "<unavailable>" {
                            DataClass::Omitted(OmissionReason::Uninstrumented)
                        } else {
                            DataClass::ObservedExternal
                        };
                        let prec = if matches!(dc, DataClass::Omitted(_)) {
                            Precision::Unavailable
                        } else {
                            Precision::BitExact
                        };
                        (
                            *task_id,
                            OperationKind::RunEvent(RunEventKind::CapCall),
                            "<capability>".to_owned(),
                            tgt,
                            dc,
                            prec,
                            enc,
                            String::new(),
                            0,
                            0,
                        )
                    }
                };
            let fam = kind.as_str().to_owned();
            if let DataClass::Omitted(reason) = data_class {
                omitted.insert(fam.clone(), reason);
            } else {
                covered.insert(fam.clone());
            }
            let occ = {
                let c = op_counts
                    .entry((fam, target.clone(), func.clone(), task_id))
                    .or_insert(0);
                let cur = *c;
                *c += 1;
                cur
            };
            let task = TaskIdentity::from_flat_id(task_id);
            let opt_invariant = matches!(data_class, DataClass::ObservedExternal)
                || (matches!(data_class, DataClass::Computed) && !target.is_empty());
            let op = OperationIdentity::new(kind, target.clone(), func.clone(), occ, opt_invariant);
            let id = EventIdentity::new(run_id, task, op, seq);
            let span = SpanIdentity::new("vm", func, kind.as_str(), target.clone(), occ, &file, line, col, line, col);
            let key = id.logical_key();
            if let Some(prev) = last_task_event.insert(task_id, key.clone()) {
                edges.push(CausalEdge {
                    from: prev,
                    to: key.clone(),
                    kind: CausalEdgeKind::ProgramOrder,
                    resource: None,
                });
            }
            if matches!(kind, OperationKind::LocalStore) {
                if let Some(prev) = last_store_by_target.insert(target, key.clone()) {
                    edges.push(CausalEdge {
                        from: prev,
                        to: key.clone(),
                        kind: CausalEdgeKind::WriteToRead,
                        resource: None,
                    });
                }
            }
            let (payload_digest, val_enc) = if matches!(data_class, DataClass::Omitted(_)) {
                (None, None)
            } else {
                (Some(sha256_hex(value_encoding.as_bytes())), Some(value_encoding))
            };
            events.push(IdentityEvent {
                id,
                span,
                resource: None,
                data_class,
                precision,
                payload_digest,
                value_encoding: val_enc,
            });
        }
        if truncated {
            omitted.insert("vm_trace".to_owned(), OmissionReason::Truncated);
        }
        if redacted {
            omitted.insert("secrets".to_owned(), OmissionReason::Redacted);
        }
        Self {
            version: EXEC_IDENTITY_VERSION,
            manifest: CoverageManifest {
                version: EXEC_IDENTITY_VERSION,
                engine: ExecutionEngine::Vm,
                opt_level: opt_level.to_owned(),
                build_id: "vm".to_owned(),
                fidelity: ReplayFidelity::Exact,
                covered_families: covered,
                omitted_families: omitted,
                sampled_families: BTreeSet::new(),
                dropped_events: 0,
                truncated,
                redacted_fields: if redacted { vec!["secrets".to_owned()] } else { Vec::new() },
                event_count: events.len() as u64,
                complete: !truncated && !redacted,
            },
            events,
            causal_edges: edges,
        }
    }
}

/// Link logical events across two execution traces (e.g. VM vs JIT, VM vs optimized native).
///
/// Optimizer-elidable steps (`opt_invariant == false`) may be absent on either side;
/// every required family must be completely covered with compatible precision and non-omitted
/// provenance, otherwise returns [`ObservationVerdict::Inconclusive`].
pub fn link_execution_traces(
    baseline: &IdentityTrace,
    candidate: &IdentityTrace,
    required_families: &[&str],
) -> ObservationVerdict {
    if let Err(e) = baseline.validate() {
        return ObservationVerdict::inconclusive(e.reason, format!("baseline invalid: {}", e.detail));
    }
    if let Err(e) = candidate.validate() {
        return ObservationVerdict::inconclusive(e.reason, format!("candidate invalid: {}", e.detail));
    }
    if !baseline.manifest.is_truly_complete() {
        return ObservationVerdict::inconclusive(
            incomplete_reason(&baseline.manifest),
            format!("baseline coverage manifest incomplete ({})", baseline.manifest.engine.as_str()),
        );
    }
    if !candidate.manifest.is_truly_complete() {
        return ObservationVerdict::inconclusive(
            incomplete_reason(&candidate.manifest),
            format!("candidate coverage manifest incomplete ({})", candidate.manifest.engine.as_str()),
        );
    }
    for &fam in required_families {
        for (label, m) in [("baseline", &baseline.manifest), ("candidate", &candidate.manifest)] {
            if let Some(reason) = m.omitted_families.get(fam) {
                return ObservationVerdict::inconclusive(
                    InconclusiveReason::OmittedData,
                    format!("{label} omitted required family `{fam}` ({})", reason.as_str()),
                );
            }
            if m.sampled_families.contains(fam) {
                return ObservationVerdict::inconclusive(
                    InconclusiveReason::SampledOnly,
                    format!("{label} only sampled required family `{fam}`"),
                );
            }
            if !m.covered_families.contains(fam) {
                return ObservationVerdict::inconclusive(
                    InconclusiveReason::MissingObservation,
                    format!("{label} missing coverage for required family `{fam}`"),
                );
            }
        }
    }

    let base_map: BTreeMap<String, &IdentityEvent> = baseline
        .events
        .iter()
        .filter(|e| e.id.op.opt_invariant)
        .map(|e| (e.logical_key(), e))
        .collect();
    let cand_map: BTreeMap<String, &IdentityEvent> = candidate
        .events
        .iter()
        .filter(|e| e.id.op.opt_invariant)
        .map(|e| (e.logical_key(), e))
        .collect();

    // Reject omitted, sampled-only, or unavailable evidence inside opt-invariant events.
    for (label, map) in [("baseline", &base_map), ("candidate", &cand_map)] {
        for (key, ev) in map {
            match ev.data_class {
                DataClass::Omitted(r) => {
                    return ObservationVerdict::inconclusive(
                        InconclusiveReason::OmittedData,
                        format!("{label} event `{key}` omitted ({})", r.as_str()),
                    );
                }
                DataClass::SampledMetric => {
                    return ObservationVerdict::inconclusive(
                        InconclusiveReason::SampledOnly,
                        format!("{label} event `{key}` is sampled_metric, not exact"),
                    );
                }
                _ => {}
            }
            if matches!(ev.precision, Precision::Unavailable) {
                return ObservationVerdict::inconclusive(
                    InconclusiveReason::MissingObservation,
                    format!("{label} event `{key}` has unavailable precision"),
                );
            }
            if matches!(ev.precision, Precision::Sampled { .. }) {
                return ObservationVerdict::inconclusive(
                    InconclusiveReason::SampledOnly,
                    format!("{label} event `{key}` has sampled precision"),
                );
            }
        }
    }

    let mut linked = Vec::new();
    for (key, b_ev) in &base_map {
        let Some(c_ev) = cand_map.get(key) else {
            return ObservationVerdict::Mismatch {
                reason: format!(
                    "candidate missing observable event `{}` ({})",
                    b_ev.id.op.target,
                    b_ev.family()
                ),
                event_key: Some(key.clone()),
                expected: b_ev.span.semantic_digest(),
                actual: "<missing>".to_owned(),
            };
        };
        if b_ev.precision != c_ev.precision {
            return ObservationVerdict::inconclusive(
                InconclusiveReason::FidelityDowngrade,
                format!(
                    "precision mismatch on `{key}`: {} vs {}",
                    b_ev.precision.as_str(),
                    c_ev.precision.as_str()
                ),
            );
        }
        if b_ev.data_class != c_ev.data_class {
            return ObservationVerdict::Mismatch {
                reason: "data provenance class mismatch".to_owned(),
                event_key: Some(key.clone()),
                expected: b_ev.data_class.as_str().to_owned(),
                actual: c_ev.data_class.as_str().to_owned(),
            };
        }
        if b_ev.resource != c_ev.resource {
            return ObservationVerdict::Mismatch {
                reason: "logical resource identity mismatch".to_owned(),
                event_key: Some(key.clone()),
                expected: b_ev.resource.as_ref().map_or_else(|| "none".into(), ResourceIdentity::canonical_id),
                actual: c_ev.resource.as_ref().map_or_else(|| "none".into(), ResourceIdentity::canonical_id),
            };
        }
        if b_ev.span.semantic_digest() != c_ev.span.semantic_digest() {
            return ObservationVerdict::Mismatch {
                reason: "semantic span identity mismatch".to_owned(),
                event_key: Some(key.clone()),
                expected: b_ev.span.semantic_digest(),
                actual: c_ev.span.semantic_digest(),
            };
        }
        if b_ev.payload_digest != c_ev.payload_digest || b_ev.value_encoding != c_ev.value_encoding {
            return ObservationVerdict::Mismatch {
                reason: "observed value/payload mismatch".to_owned(),
                event_key: Some(key.clone()),
                expected: b_ev.value_encoding.clone().or_else(|| b_ev.payload_digest.clone()).unwrap_or_default(),
                actual: c_ev.value_encoding.clone().or_else(|| c_ev.payload_digest.clone()).unwrap_or_default(),
            };
        }
        linked.push(LinkedEventPair {
            logical_key: key.clone(),
            baseline_span: b_ev.span.clone(),
            candidate_span: c_ev.span.clone(),
            data_class: b_ev.data_class,
        });
    }
    for (key, c_ev) in &cand_map {
        if !base_map.contains_key(key) {
            return ObservationVerdict::Mismatch {
                reason: format!(
                    "candidate emitted extra observable event `{}` ({})",
                    c_ev.id.op.target,
                    c_ev.family()
                ),
                event_key: Some(key.clone()),
                expected: "<none>".to_owned(),
                actual: c_ev.span.semantic_digest(),
            };
        }
    }

    // Verify causal edges (including resource identity) connecting opt-invariant events agree.
    let base_edges: BTreeSet<(&str, &str, CausalEdgeKind, Option<&ResourceIdentity>)> = baseline
        .causal_edges
        .iter()
        .filter(|e| base_map.contains_key(&e.from) && base_map.contains_key(&e.to))
        .map(|e| (e.from.as_str(), e.to.as_str(), e.kind, e.resource.as_ref()))
        .collect();
    let cand_edges: BTreeSet<(&str, &str, CausalEdgeKind, Option<&ResourceIdentity>)> = candidate
        .causal_edges
        .iter()
        .filter(|e| cand_map.contains_key(&e.from) && cand_map.contains_key(&e.to))
        .map(|e| (e.from.as_str(), e.to.as_str(), e.kind, e.resource.as_ref()))
        .collect();
    if base_edges != cand_edges {
        return ObservationVerdict::Mismatch {
            reason: "causal edge graph differs between linked traces".to_owned(),
            event_key: None,
            expected: format!("{} edges", base_edges.len()),
            actual: format!("{} edges", cand_edges.len()),
        };
    }

    ObservationVerdict::Match { linked_events: linked }
}

/// Resolve the latest logical write/operation responsible for `target` without
/// depending on unrelated local variable names, line numbers, or UTF-8 byte offsets.
pub fn resolve_blame(
    trace: &IdentityTrace,
    target: &str,
) -> Result<Option<BlameAttribution>, IdentityError> {
    trace.validate()?;
    if !trace.manifest.is_truly_complete() {
        return Err(IdentityError::new(
            incomplete_reason(&trace.manifest),
            "cannot assign blame from an incomplete coverage manifest",
        ));
    }
    let matches: Vec<&IdentityEvent> = trace
        .events
        .iter()
        .filter(|ev| {
            ev.id.op.target == target
                || ev
                    .resource
                    .as_ref()
                    .is_some_and(|r| r.logical_name == target)
        })
        .collect();
    if matches.is_empty() {
        return Ok(None);
    }
    for ev in &matches {
        check_blame_event(ev, &format!("target `{target}`"))?;
    }
    let max_seq = matches.iter().map(|ev| ev.id.logical_seq).max().unwrap_or(0);
    let winners: Vec<&IdentityEvent> = matches
        .into_iter()
        .filter(|ev| ev.id.logical_seq == max_seq)
        .collect();
    if winners.len() > 1 {
        return Err(IdentityError::new(
            InconclusiveReason::AmbiguousIdentity,
            format!("multiple events share seq {max_seq} for target `{target}`"),
        ));
    }
    let culprit = winners[0];
    let root_key = culprit.logical_key();
    let by_key: BTreeMap<String, &IdentityEvent> = trace
        .events
        .iter()
        .map(|ev| (ev.logical_key(), ev))
        .collect();
    let mut incoming: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &trace.causal_edges {
        incoming.entry(edge.to.as_str()).or_default().push(edge.from.as_str());
    }
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut chain = Vec::new();
    queue.push_back(root_key.as_str());
    visited.insert(root_key.as_str());
    while let Some(node) = queue.pop_front() {
        if let Some(ev) = by_key.get(node) {
            check_blame_event(ev, &format!("causal ancestor `{node}` of `{target}`"))?;
        }
        chain.push(node.to_owned());
        if let Some(preds) = incoming.get(node) {
            let mut sorted = preds.clone();
            sorted.sort_unstable();
            for pred in sorted {
                if visited.insert(pred) {
                    queue.push_back(pred);
                }
            }
        }
    }
    Ok(Some(BlameAttribution {
        event_key: root_key,
        span: culprit.span.clone(),
        op: culprit.id.op.clone(),
        task: culprit.id.task.clone(),
        resource: culprit.resource.clone(),
        data_class: culprit.data_class,
        precision: culprit.precision,
        causal_chain: chain,
    }))
}

/// Serialize an [`IdentityTrace`] into deterministic canonical JSON.
pub fn encode_identity_trace_json(trace: &IdentityTrace) -> Result<String, IdentityError> {
    trace.validate()?;
    let j = Json::obj([
        ("format", Json::s("SLMEID01")),
        ("version", Json::Uint(u64::from(trace.version))),
        ("manifest", trace.manifest.to_json()),
        (
            "events",
            Json::Arr(trace.events.iter().map(IdentityEvent::to_json).collect()),
        ),
        (
            "causal_edges",
            Json::Arr(trace.causal_edges.iter().map(CausalEdge::to_json).collect()),
        ),
    ]);
    Ok(j.to_compact())
}

/// Decode and strictly validate an [`IdentityTrace`] from canonical JSON.
pub fn decode_identity_trace_json(src: &str) -> Result<IdentityTrace, IdentityError> {
    if src.len() > MAX_IDENTITY_BYTES {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "SLMEID01 JSON exceeds MAX_IDENTITY_BYTES",
        ));
    }
    let j = mini_json::parse(src).map_err(|e| IdentityError::new(InconclusiveReason::Corrupt, e))?;
    let obj = expect_obj(&j, "trace")?;
    check_allowed_keys(obj, &["format", "version", "manifest", "events", "causal_edges"], "trace")?;
    let fmt = req_str(obj, "format", "trace")?;
    if fmt != "SLMEID01" {
        return Err(IdentityError::new(
            InconclusiveReason::IncompatibleVersion,
            format!("unexpected format `{fmt}` (expected SLMEID01)"),
        ));
    }
    let version = req_version(obj, "trace")?;
    let manifest = CoverageManifest::from_json(req_val(obj, "manifest", "trace")?)?;
    let ev_arr = req_val(obj, "events", "trace")?.as_arr().ok_or_else(|| {
        IdentityError::new(InconclusiveReason::Corrupt, "events must be an array")
    })?;
    if ev_arr.len() > MAX_IDENTITY_EVENTS {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "events length exceeds MAX_IDENTITY_EVENTS",
        ));
    }
    let mut events = Vec::with_capacity(ev_arr.len());
    for item in ev_arr {
        events.push(IdentityEvent::from_json(item)?);
    }
    let edge_arr = req_val(obj, "causal_edges", "trace")?.as_arr().ok_or_else(|| {
        IdentityError::new(InconclusiveReason::Corrupt, "causal_edges must be an array")
    })?;
    let mut causal_edges = Vec::with_capacity(edge_arr.len());
    for item in edge_arr {
        causal_edges.push(CausalEdge::from_json(item)?);
    }
    let trace = IdentityTrace {
        version,
        manifest,
        events,
        causal_edges,
    };
    trace.validate()?;
    let canonical = encode_identity_trace_json(&trace)?;
    if src != canonical {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "SLMEID01 JSON is not in canonical compact sorted-key form",
        ));
    }
    Ok(trace)
}

/// Encode an [`IdentityTrace`] into a checksummed `SLMEID01` binary frame:
/// `[8B magic][2B version LE][2B flags LE][4B len LE][canonical JSON][8B fnv1a64 LE]`.
pub fn encode_identity_trace_bin(trace: &IdentityTrace) -> Result<Vec<u8>, IdentityError> {
    let payload = encode_identity_trace_json(trace)?;
    let bytes = payload.as_bytes();
    let total = 16 + bytes.len() + 8;
    if total > MAX_IDENTITY_BYTES {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("encoded SLMEID01 ({total} B) exceeds MAX_IDENTITY_BYTES"),
        ));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(EXEC_IDENTITY_MAGIC);
    out.extend_from_slice(&EXEC_IDENTITY_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    let csum = fnv1a64(&out[8..]);
    out.extend_from_slice(&csum.to_le_bytes());
    Ok(out)
}

/// Strictly decode and verify a checksummed `SLMEID01` binary frame.
pub fn decode_identity_trace_bin(raw: &[u8]) -> Result<IdentityTrace, IdentityError> {
    if raw.len() > MAX_IDENTITY_BYTES {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "SLMEID01 frame exceeds MAX_IDENTITY_BYTES",
        ));
    }
    if raw.len() < 24 {
        return Err(IdentityError::new(
            InconclusiveReason::Truncated,
            "SLMEID01 frame shorter than 24-byte envelope",
        ));
    }
    if &raw[..8] != EXEC_IDENTITY_MAGIC {
        return Err(IdentityError::new(
            InconclusiveReason::IncompatibleVersion,
            "invalid SLMEID01 magic header",
        ));
    }
    let version = u16::from_le_bytes([raw[8], raw[9]]);
    check_version(version, "SLMEID01 frame")?;
    let flags = u16::from_le_bytes([raw[10], raw[11]]);
    if flags != 0 {
        return Err(IdentityError::new(
            InconclusiveReason::IncompatibleVersion,
            format!("unsupported SLMEID01 flags 0x{flags:04x}"),
        ));
    }
    let len = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as usize;
    let expected_total = 16usize.checked_add(len).and_then(|n| n.checked_add(8)).ok_or_else(|| {
        IdentityError::new(InconclusiveReason::Corrupt, "SLMEID01 payload length overflow")
    })?;
    if raw.len() < expected_total {
        return Err(IdentityError::new(
            InconclusiveReason::Truncated,
            format!("SLMEID01 frame truncated: need {expected_total} bytes, got {}", raw.len()),
        ));
    }
    if raw.len() > expected_total {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "trailing bytes after SLMEID01 frame",
        ));
    }
    let body_end = 16 + len;
    let want = u64::from_le_bytes([
        raw[body_end],
        raw[body_end + 1],
        raw[body_end + 2],
        raw[body_end + 3],
        raw[body_end + 4],
        raw[body_end + 5],
        raw[body_end + 6],
        raw[body_end + 7],
    ]);
    if fnv1a64(&raw[8..body_end]) != want {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            "SLMEID01 checksum mismatch",
        ));
    }
    let text = std::str::from_utf8(&raw[16..body_end]).map_err(|_| {
        IdentityError::new(InconclusiveReason::Corrupt, "SLMEID01 payload is not valid UTF-8")
    })?;
    decode_identity_trace_json(text)
}

/// Deterministic helper for tests/adapters constructing a scalar encoding string.
pub fn scalar_value_encoding(scalar: Scalar) -> String {
    scalar.encode()
}

fn incomplete_reason(m: &CoverageManifest) -> InconclusiveReason {
    if m.truncated || m.dropped_events > 0 {
        InconclusiveReason::Truncated
    } else if !m.omitted_families.is_empty() || !m.redacted_fields.is_empty() {
        InconclusiveReason::OmittedData
    } else if !m.sampled_families.is_empty() {
        InconclusiveReason::SampledOnly
    } else if m.fidelity != ReplayFidelity::Exact {
        InconclusiveReason::FidelityDowngrade
    } else {
        InconclusiveReason::MissingObservation
    }
}

fn validate_resource_name(name: &str) -> Result<(), IdentityError> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("ptr:") || lower.starts_with("fd:") || lower.starts_with("addr:") {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("resource logical_name `{name}` must not encode raw ptr/fd/addr"),
        ));
    }
    let bytes = name.as_bytes();
    let is_win_abs = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if name.starts_with('/') || name.starts_with('\\') || is_win_abs {
        return Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("resource logical_name `{name}` must not encode an absolute path"),
        ));
    }
    Ok(())
}

fn classify_run_event(kind: RunEventKind) -> DataClass {
    match kind {
        RunEventKind::CapCall
        | RunEventKind::FsMetaRef
        | RunEventKind::RequestStart
        | RunEventKind::TxPrestate
        | RunEventKind::TxOutcome
        | RunEventKind::ResponseSent
        | RunEventKind::ClientDisconnect
        | RunEventKind::HandleOpen
        | RunEventKind::HandleClose => DataClass::ObservedExternal,
        RunEventKind::RecordGap => DataClass::Omitted(OmissionReason::Truncated),
        RunEventKind::Cancel
        | RunEventKind::TxCommitIntent
        | RunEventKind::ChanSend
        | RunEventKind::ChanRecv
        | RunEventKind::LockAcquire
        | RunEventKind::LockRelease
        | RunEventKind::AtomicLoad
        | RunEventKind::AtomicStore
        | RunEventKind::ChanClose
        | RunEventKind::ChanTrySend
        | RunEventKind::ChanWait
        | RunEventKind::ChanWake
        | RunEventKind::ChanTimeout
        | RunEventKind::ChanCancel
        | RunEventKind::TaskPark
        | RunEventKind::TaskResume => DataClass::Computed,
    }
}

fn json_contains_redacted(val: &Json) -> bool {
    match val {
        Json::Str(s) => s == crate::policy::REDACTED_MARKER,
        Json::Arr(items) => items.iter().any(json_contains_redacted),
        Json::Obj(map) => map.values().any(json_contains_redacted),
        _ => false,
    }
}

fn check_blame_event(ev: &IdentityEvent, ctx: &str) -> Result<(), IdentityError> {
    if matches!(ev.data_class, DataClass::Omitted(_)) {
        return Err(IdentityError::new(
            InconclusiveReason::OmittedData,
            format!("{ctx} has omitted observation"),
        ));
    }
    if matches!(ev.data_class, DataClass::SampledMetric) {
        return Err(IdentityError::new(
            InconclusiveReason::SampledOnly,
            format!("cannot assign exact blame from sampled metric on {ctx}"),
        ));
    }
    if matches!(ev.precision, Precision::Unavailable) {
        return Err(IdentityError::new(
            InconclusiveReason::MissingObservation,
            format!("{ctx} has unavailable precision"),
        ));
    }
    if matches!(ev.precision, Precision::Sampled { .. }) {
        return Err(IdentityError::new(
            InconclusiveReason::SampledOnly,
            format!("{ctx} has sampled precision"),
        ));
    }
    Ok(())
}

fn check_sorted_unique_strings(items: &[String], ctx: &str) -> Result<(), IdentityError> {
    for pair in items.windows(2) {
        if pair[1] <= pair[0] {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("{ctx} is not strictly sorted unique"),
            ));
        }
    }
    Ok(())
}

fn resource_for_slimerun(kind: RunEventKind, target_id: u32) -> Option<ResourceIdentity> {
    let family = match kind {
        RunEventKind::ChanSend
        | RunEventKind::ChanRecv
        | RunEventKind::ChanClose
        | RunEventKind::ChanTrySend
        | RunEventKind::ChanWait
        | RunEventKind::ChanWake
        | RunEventKind::ChanTimeout
        | RunEventKind::ChanCancel => ResourceFamily::Channel,
        RunEventKind::LockAcquire | RunEventKind::LockRelease => ResourceFamily::Lock,
        RunEventKind::AtomicLoad | RunEventKind::AtomicStore => ResourceFamily::Atomic,
        _ => return None,
    };
    // Bijective mapping across 0..=u32::MAX (no collision at u32::MAX - 1 vs u32::MAX).
    let (generation, slot) = if target_id == u32::MAX {
        (2, 1)
    } else {
        (1, target_id + 1)
    };
    let handle = LogicalHandle::new(generation, slot)?;
    ResourceIdentity::new(family, handle, "").ok()
}

fn validate_causal_graph(keys: &BTreeSet<String>, edges: &[CausalEdge]) -> Result<(), IdentityError> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut indeg: BTreeMap<&str, usize> = keys.iter().map(|k| (k.as_str(), 0)).collect();
    let mut seen = BTreeSet::new();
    for edge in edges {
        if !seen.insert(edge) {
            return Err(IdentityError::new(
                InconclusiveReason::BrokenCausalEdge,
                format!("duplicate causal edge `{}` -> `{}` ({})", edge.from, edge.to, edge.kind.as_str()),
            ));
        }
        if edge.from == edge.to {
            return Err(IdentityError::new(
                InconclusiveReason::BrokenCausalEdge,
                format!("self-loop causal edge on `{}`", edge.from),
            ));
        }
        if !keys.contains(&edge.from) || !keys.contains(&edge.to) {
            return Err(IdentityError::new(
                InconclusiveReason::BrokenCausalEdge,
                format!("dangling causal edge `{}` -> `{}`", edge.from, edge.to),
            ));
        }
        if let Some(res) = &edge.resource {
            res.validate()?;
        }
        adj.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
        *indeg.entry(edge.to.as_str()).or_insert(0) += 1;
    }
    let mut queue: VecDeque<&str> = indeg
        .iter()
        .filter_map(|(&k, &d)| (d == 0).then_some(k))
        .collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        if let Some(vs) = adj.get(u) {
            for &v in vs {
                if let Some(d) = indeg.get_mut(v) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push_back(v);
                    }
                }
            }
        }
    }
    if visited != keys.len() {
        return Err(IdentityError::new(
            InconclusiveReason::BrokenCausalEdge,
            "causal graph contains a cycle",
        ));
    }
    Ok(())
}

fn check_version(version: u16, ctx: &str) -> Result<(), IdentityError> {
    if version != EXEC_IDENTITY_VERSION {
        return Err(IdentityError::new(
            InconclusiveReason::IncompatibleVersion,
            format!("incompatible {ctx} version {version} (expected {EXEC_IDENTITY_VERSION})"),
        ));
    }
    Ok(())
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

fn expect_obj<'a>(j: &'a Json, ctx: &str) -> Result<&'a BTreeMap<String, Json>, IdentityError> {
    j.as_obj()
        .ok_or_else(|| IdentityError::new(InconclusiveReason::Corrupt, format!("{ctx} must be an object")))
}

fn check_allowed_keys(
    obj: &BTreeMap<String, Json>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), IdentityError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("unknown field `{key}` in {ctx}"),
            ));
        }
    }
    Ok(())
}

fn req_val<'a>(obj: &'a BTreeMap<String, Json>, key: &str, ctx: &str) -> Result<&'a Json, IdentityError> {
    obj.get(key).ok_or_else(|| {
        IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx} missing required field `{key}`"),
        )
    })
}

fn req_str<'a>(obj: &'a BTreeMap<String, Json>, key: &str, ctx: &str) -> Result<&'a str, IdentityError> {
    req_val(obj, key, ctx)?.as_str().ok_or_else(|| {
        IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx}.{key} must be a string"),
        )
    })
}

fn opt_str<'a>(
    obj: &'a BTreeMap<String, Json>,
    key: &str,
    ctx: &str,
) -> Result<Option<&'a str>, IdentityError> {
    match req_val(obj, key, ctx)? {
        Json::Null => Ok(None),
        Json::Str(s) => Ok(Some(s.as_str())),
        _ => Err(IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx}.{key} must be string or null"),
        )),
    }
}

fn req_bool(obj: &BTreeMap<String, Json>, key: &str, ctx: &str) -> Result<bool, IdentityError> {
    req_val(obj, key, ctx)?.as_bool().ok_or_else(|| {
        IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx}.{key} must be a bool"),
        )
    })
}

fn req_u64(obj: &BTreeMap<String, Json>, key: &str, ctx: &str) -> Result<u64, IdentityError> {
    req_val(obj, key, ctx)?.as_u64().ok_or_else(|| {
        IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx}.{key} must be an unsigned integer"),
        )
    })
}

fn req_u32(obj: &BTreeMap<String, Json>, key: &str, ctx: &str) -> Result<u32, IdentityError> {
    u32::try_from(req_u64(obj, key, ctx)?).map_err(|_| {
        IdentityError::new(
            InconclusiveReason::Corrupt,
            format!("{ctx}.{key} exceeds u32"),
        )
    })
}

fn req_version(obj: &BTreeMap<String, Json>, ctx: &str) -> Result<u16, IdentityError> {
    let v = u16::try_from(req_u64(obj, "version", ctx)?).map_err(|_| {
        IdentityError::new(
            InconclusiveReason::IncompatibleVersion,
            format!("{ctx} version out of range"),
        )
    })?;
    check_version(v, ctx)?;
    Ok(v)
}

fn req_sorted_unique_set(
    obj: &BTreeMap<String, Json>,
    key: &str,
    ctx: &str,
) -> Result<BTreeSet<String>, IdentityError> {
    let arr = req_val(obj, key, ctx)?.as_arr().ok_or_else(|| {
        IdentityError::new(InconclusiveReason::Corrupt, format!("{ctx}.{key} must be array"))
    })?;
    let mut set = BTreeSet::new();
    let mut prev: Option<&str> = None;
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            IdentityError::new(
                InconclusiveReason::Corrupt,
                format!("{ctx}.{key} entry must be string"),
            )
        })?;
        if let Some(p) = prev {
            if s <= p {
                return Err(IdentityError::new(
                    InconclusiveReason::Corrupt,
                    format!("{ctx}.{key} is not strictly sorted unique"),
                ));
            }
        }
        prev = Some(s);
        set.insert(s.to_owned());
    }
    Ok(set)
}

/// Compact pure-Rust FIPS 180-4 SHA-256 helper (zero external dependencies).
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            let j = i * 4;
            *word = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_bytes(&sha256(bytes))
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

struct Hasher(Vec<u8>);

impl Hasher {
    fn new(domain: &str) -> Self {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(domain.as_bytes());
        buf.push(0);
        Self(buf)
    }

    fn field_u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn field_u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn field_u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn field_str(&mut self, s: &str) {
        self.field_u64(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }

    fn finish_hex(self) -> String {
        sha256_hex(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
