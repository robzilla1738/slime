//! Offline decision replay bundle (`SLMOFF01`), capture host, and deny-by-default
//! replay host for `T03`.
//!
//! Hard invariants enforced at capture, decode, and replay:
//! - Only external boundary effects (`ProviderResult`, `Time`, `Random`,
//!   `ExternalReceipt`) may be recorded; internal/pure computation namespaces
//!   are rejected so recorded internal answers can never be injected.
//! - `DenyByDefaultReplayHost` owns zero live OS/FS/Net/DB/Clock/Random handles
//!   and guarantees `live_writes == 0` and `live_reads == 0`.
//! - Any changed request (capability, method, task ID, or bit-exact arguments),
//!   unrecorded call, skipped effect, or causal violation fails closed.
//! - Missing native interleavings or bounded/fairness-pruned searches can never
//!   be marked or decoded as `exhaustive`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value};

use crate::error::ReplayError;
use crate::identity::sha256;

/// Binary magic identifying portable `SLMOFF01` offline decision bundles.
pub const OFFLINE_BUNDLE_MAGIC: &[u8; 8] = b"SLMOFF01";
/// Current `SLMOFF01` format version.
pub const OFFLINE_BUNDLE_VERSION: u16 = 1;
/// Hard cap on serialized bundle size (16 MiB).
pub const MAX_OFFLINE_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
/// Hard cap on recorded external effects per bundle.
pub const MAX_OFFLINE_EFFECTS: usize = 65_536;
/// Hard cap on checkpoints per bundle.
pub const MAX_OFFLINE_CHECKPOINTS: usize = 4_096;
/// Hard cap on any single encoded string (64 KiB).
pub const MAX_OFFLINE_STRING_LEN: usize = 65_536;
/// Hard cap on any single byte payload or world snapshot (1 MiB).
pub const MAX_OFFLINE_BYTES_LEN: usize = 1024 * 1024;
/// Hard cap on recursive `ReplayValue` nesting depth.
pub const MAX_OFFLINE_VALUE_DEPTH: usize = 32;
/// Hard cap on elements in any single `ReplayValue` sequence.
pub const MAX_OFFLINE_SEQ_ITEMS: usize = 4_096;

/// External effect boundary classification.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectClass {
    /// External read/query result returned by a capability provider.
    ProviderResult = 0,
    /// Wall/monotonic clock reading or timer wakeup outcome.
    Time = 1,
    /// Non-deterministic entropy / RNG outcome.
    Random = 2,
    /// Receipt for an external side effect (commit, upload chunk, wake, console write).
    ExternalReceipt = 3,
}

impl EffectClass {
    fn from_u8(v: u8) -> Result<Self, ReplayError> {
        match v {
            0 => Ok(Self::ProviderResult),
            1 => Ok(Self::Time),
            2 => Ok(Self::Random),
            3 => Ok(Self::ExternalReceipt),
            other => Err(invalid(format!("unknown EffectClass tag {other}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProviderResult => "provider_result",
            Self::Time => "time",
            Self::Random => "random",
            Self::ExternalReceipt => "external_receipt",
        }
    }
}

/// Lossless, host-independent, bit-exact value encoding for external arguments
/// and outcomes (never carries raw pointers, fds, or host memory addresses).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayValue {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(u32),
    F64(u64),
    Vec2([u32; 2]),
    Vec3([u32; 3]),
    Vec4([u32; 4]),
    Mat4([u32; 16]),
    Bytes(Vec<u8>),
    String(String),
    Tuple(Vec<ReplayValue>),
    Array(Vec<ReplayValue>),
    Struct {
        id: u32,
        fields: Vec<ReplayValue>,
    },
    Enum {
        id: u32,
        variant: u32,
        payload: Vec<ReplayValue>,
    },
    Handle {
        table_id: u32,
        slot: u32,
        gen: u32,
    },
}

impl ReplayValue {
    /// Converts a VM value into a portable `ReplayValue`, rejecting live references,
    /// function pointers, slices, and opaque collection instances.
    pub fn from_vm(val: &Value) -> Result<Self, ReplayError> {
        Self::from_vm_bounded(val, 0)
    }

    fn from_vm_bounded(val: &Value, depth: usize) -> Result<Self, ReplayError> {
        if depth > MAX_OFFLINE_VALUE_DEPTH {
            return Err(invalid("ReplayValue nesting depth exceeded"));
        }
        Ok(match val {
            Value::Unit => Self::Unit,
            Value::Bool(b) => Self::Bool(*b),
            Value::I32(n) => Self::I32(*n),
            Value::I64(n) => Self::I64(*n),
            Value::U32(n) => Self::U32(*n),
            Value::U64(n) => Self::U64(*n),
            Value::F32(f) => Self::F32(f.to_bits()),
            Value::F64(f) => Self::F64(f.to_bits()),
            Value::Vec2(v) => Self::Vec2([v[0].to_bits(), v[1].to_bits()]),
            Value::Vec3(v) => Self::Vec3([v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]),
            Value::Vec4(v) => Self::Vec4([
                v[0].to_bits(),
                v[1].to_bits(),
                v[2].to_bits(),
                v[3].to_bits(),
            ]),
            Value::Mat4(v) => {
                let mut out = [0u32; 16];
                for (dst, src) in out.iter_mut().zip(v.iter()) {
                    *dst = src.to_bits();
                }
                Self::Mat4(out)
            }
            Value::Tuple(items) => {
                if items.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("tuple length exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_vm_bounded(item, depth + 1)?);
                }
                Self::Tuple(out)
            }
            Value::Array(items) => {
                if items.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("array length exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_vm_bounded(item, depth + 1)?);
                }
                Self::Array(out)
            }
            Value::Struct { id, fields } => {
                if fields.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("struct field count exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                let mut out = Vec::with_capacity(fields.len());
                for field in fields {
                    out.push(Self::from_vm_bounded(field, depth + 1)?);
                }
                Self::Struct {
                    id: id.0,
                    fields: out,
                }
            }
            Value::Enum {
                id,
                variant,
                payload,
            } => {
                if payload.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("enum payload exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                let mut out = Vec::with_capacity(payload.len());
                for item in payload {
                    out.push(Self::from_vm_bounded(item, depth + 1)?);
                }
                Self::Enum {
                    id: id.0,
                    variant: *variant,
                    payload: out,
                }
            }
            Value::Handle(h) => {
                if h.gen == 0 {
                    return Err(invalid("logical handle generation must be >= 1"));
                }
                Self::Handle {
                    table_id: h.table_id,
                    slot: h.slot,
                    gen: h.gen,
                }
            }
            Value::Ref(_)
            | Value::Func(_)
            | Value::Slice { .. }
            | Value::Table(_)
            | Value::Columns(_)
            | Value::ColumnsView { .. } => {
                return Err(invalid(
                    "cannot capture non-portable VM reference, closure, slice, or collection in offline bundle",
                ));
            }
        })
    }

    /// Reconstructs a VM `Value`, preserving exact IEEE 754 bit patterns.
    pub fn to_vm(&self) -> Value {
        match self {
            Self::Unit => Value::Unit,
            Self::Bool(b) => Value::Bool(*b),
            Self::I32(n) => Value::I32(*n),
            Self::I64(n) => Value::I64(*n),
            Self::U32(n) => Value::U32(*n),
            Self::U64(n) => Value::U64(*n),
            Self::F32(bits) => Value::F32(f32::from_bits(*bits)),
            Self::F64(bits) => Value::F64(f64::from_bits(*bits)),
            Self::Vec2(v) => Value::Vec2([f32::from_bits(v[0]), f32::from_bits(v[1])]),
            Self::Vec3(v) => Value::Vec3([
                f32::from_bits(v[0]),
                f32::from_bits(v[1]),
                f32::from_bits(v[2]),
            ]),
            Self::Vec4(v) => Value::Vec4([
                f32::from_bits(v[0]),
                f32::from_bits(v[1]),
                f32::from_bits(v[2]),
                f32::from_bits(v[3]),
            ]),
            Self::Mat4(v) => {
                let mut out = [0.0f32; 16];
                for (dst, src) in out.iter_mut().zip(v.iter()) {
                    *dst = f32::from_bits(*src);
                }
                Value::Mat4(out)
            }
            Self::Bytes(bytes) => {
                Value::Array(bytes.iter().map(|&b| Value::U32(u32::from(b))).collect())
            }
            Self::String(s) => {
                Value::Array(s.as_bytes().iter().map(|&b| Value::U32(u32::from(b))).collect())
            }
            Self::Tuple(items) => Value::Tuple(items.iter().map(Self::to_vm).collect()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_vm).collect()),
            Self::Struct { id, fields } => Value::Struct {
                id: slime_mir::StructId(*id),
                fields: fields.iter().map(Self::to_vm).collect(),
            },
            Self::Enum {
                id,
                variant,
                payload,
            } => Value::Enum {
                id: slime_mir::EnumId(*id),
                variant: *variant,
                payload: payload.iter().map(Self::to_vm).collect(),
            },
            Self::Handle {
                table_id,
                slot,
                gen,
            } => Value::Handle(slime_vm::value::HandleValue {
                table_id: *table_id,
                slot: *slot,
                gen: *gen,
            }),
        }
    }

    pub fn validate(&self, depth: usize) -> Result<(), ReplayError> {
        if depth > MAX_OFFLINE_VALUE_DEPTH {
            return Err(invalid("ReplayValue nesting depth exceeded"));
        }
        match self {
            Self::Bytes(b) if b.len() > MAX_OFFLINE_BYTES_LEN => {
                Err(invalid("ReplayValue::Bytes exceeds MAX_OFFLINE_BYTES_LEN"))
            }
            Self::String(s) if s.len() > MAX_OFFLINE_STRING_LEN => {
                Err(invalid("ReplayValue::String exceeds MAX_OFFLINE_STRING_LEN"))
            }
            Self::Tuple(v) | Self::Array(v) => {
                if v.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("ReplayValue sequence exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                for item in v {
                    item.validate(depth + 1)?;
                }
                Ok(())
            }
            Self::Struct { fields, .. } => {
                if fields.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("ReplayValue::Struct exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                for field in fields {
                    field.validate(depth + 1)?;
                }
                Ok(())
            }
            Self::Enum { payload, .. } => {
                if payload.len() > MAX_OFFLINE_SEQ_ITEMS {
                    return Err(invalid("ReplayValue::Enum exceeds MAX_OFFLINE_SEQ_ITEMS"));
                }
                for item in payload {
                    item.validate(depth + 1)?;
                }
                Ok(())
            }
            Self::Handle { gen: 0, .. } => {
                Err(invalid("ReplayValue::Handle generation must be >= 1"))
            }
            _ => Ok(()),
        }
    }

    fn encode_into(&self, w: &mut Writer) -> Result<(), ReplayError> {
        match self {
            Self::Unit => w.u8(0),
            Self::Bool(b) => {
                w.u8(1);
                w.u8(u8::from(*b));
            }
            Self::I32(n) => {
                w.u8(2);
                w.i32(*n);
            }
            Self::I64(n) => {
                w.u8(3);
                w.i64(*n);
            }
            Self::U32(n) => {
                w.u8(4);
                w.u32(*n);
            }
            Self::U64(n) => {
                w.u8(5);
                w.u64(*n);
            }
            Self::F32(bits) => {
                w.u8(6);
                w.u32(*bits);
            }
            Self::F64(bits) => {
                w.u8(7);
                w.u64(*bits);
            }
            Self::Vec2(v) => {
                w.u8(8);
                for x in v {
                    w.u32(*x);
                }
            }
            Self::Vec3(v) => {
                w.u8(9);
                for x in v {
                    w.u32(*x);
                }
            }
            Self::Vec4(v) => {
                w.u8(10);
                for x in v {
                    w.u32(*x);
                }
            }
            Self::Mat4(v) => {
                w.u8(11);
                for x in v {
                    w.u32(*x);
                }
            }
            Self::Bytes(b) => {
                w.u8(12);
                w.bytes(b, MAX_OFFLINE_BYTES_LEN)?;
            }
            Self::String(s) => {
                w.u8(13);
                w.str(s)?;
            }
            Self::Tuple(items) => {
                w.u8(14);
                w.values(items)?;
            }
            Self::Array(items) => {
                w.u8(15);
                w.values(items)?;
            }
            Self::Struct { id, fields } => {
                w.u8(16);
                w.u32(*id);
                w.values(fields)?;
            }
            Self::Enum {
                id,
                variant,
                payload,
            } => {
                w.u8(17);
                w.u32(*id);
                w.u32(*variant);
                w.values(payload)?;
            }
            Self::Handle {
                table_id,
                slot,
                gen,
            } => {
                w.u8(18);
                w.u32(*table_id);
                w.u32(*slot);
                w.u32(*gen);
            }
        }
        Ok(())
    }

    fn decode_from(r: &mut Reader<'_>, depth: usize) -> Result<Self, ReplayError> {
        if depth > MAX_OFFLINE_VALUE_DEPTH {
            return Err(invalid("ReplayValue nesting depth exceeded"));
        }
        Ok(match r.u8()? {
            0 => Self::Unit,
            1 => Self::Bool(r.bool()?),
            2 => Self::I32(r.i32()?),
            3 => Self::I64(r.i64()?),
            4 => Self::U32(r.u32()?),
            5 => Self::U64(r.u64()?),
            6 => Self::F32(r.u32()?),
            7 => Self::F64(r.u64()?),
            8 => Self::Vec2([r.u32()?, r.u32()?]),
            9 => Self::Vec3([r.u32()?, r.u32()?, r.u32()?]),
            10 => Self::Vec4([r.u32()?, r.u32()?, r.u32()?, r.u32()?]),
            11 => {
                let mut out = [0u32; 16];
                for dst in &mut out {
                    *dst = r.u32()?;
                }
                Self::Mat4(out)
            }
            12 => Self::Bytes(r.bytes(MAX_OFFLINE_BYTES_LEN)?),
            13 => Self::String(r.str()?),
            14 => Self::Tuple(r.values(depth + 1)?),
            15 => Self::Array(r.values(depth + 1)?),
            16 => Self::Struct {
                id: r.u32()?,
                fields: r.values(depth + 1)?,
            },
            17 => Self::Enum {
                id: r.u32()?,
                variant: r.u32()?,
                payload: r.values(depth + 1)?,
            },
            18 => {
                let table_id = r.u32()?;
                let slot = r.u32()?;
                let gen = r.u32()?;
                if gen == 0 {
                    return Err(invalid("ReplayValue::Handle generation must be >= 1"));
                }
                Self::Handle {
                    table_id,
                    slot,
                    gen,
                }
            }
            other => return Err(invalid(format!("unknown ReplayValue tag {other}"))),
        })
    }
}

/// Canonical SHA-256 digest of a slice of arguments (safe to log without leaking values).
///
/// Uses an infallible, iterative canonical encoding with length prefixes so oversized
/// strings, byte slices, sequences, or deeply nested values never silently drop or collide.
pub fn args_sha256(args: &[ReplayValue]) -> [u8; 32] {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(args.len() as u64).to_le_bytes());
    for arg in args {
        encode_value_for_hash(arg, &mut buf);
    }
    sha256(&buf)
}

fn encode_value_for_hash(root: &ReplayValue, out: &mut Vec<u8>) {
    let mut stack = vec![root];
    while let Some(val) = stack.pop() {
        match val {
            ReplayValue::Unit => out.push(0),
            ReplayValue::Bool(b) => {
                out.push(1);
                out.push(u8::from(*b));
            }
            ReplayValue::I32(n) => {
                out.push(2);
                out.extend_from_slice(&n.to_le_bytes());
            }
            ReplayValue::I64(n) => {
                out.push(3);
                out.extend_from_slice(&n.to_le_bytes());
            }
            ReplayValue::U32(n) => {
                out.push(4);
                out.extend_from_slice(&n.to_le_bytes());
            }
            ReplayValue::U64(n) => {
                out.push(5);
                out.extend_from_slice(&n.to_le_bytes());
            }
            ReplayValue::F32(bits) => {
                out.push(6);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            ReplayValue::F64(bits) => {
                out.push(7);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            ReplayValue::Vec2(v) => {
                out.push(8);
                for x in v {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            ReplayValue::Vec3(v) => {
                out.push(9);
                for x in v {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            ReplayValue::Vec4(v) => {
                out.push(10);
                for x in v {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            ReplayValue::Mat4(v) => {
                out.push(11);
                for x in v {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            ReplayValue::Bytes(b) => {
                out.push(12);
                out.extend_from_slice(&(b.len() as u64).to_le_bytes());
                out.extend_from_slice(b);
            }
            ReplayValue::String(s) => {
                out.push(13);
                out.extend_from_slice(&(s.len() as u64).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            ReplayValue::Tuple(items) => {
                out.push(14);
                out.extend_from_slice(&(items.len() as u64).to_le_bytes());
                for item in items.iter().rev() {
                    stack.push(item);
                }
            }
            ReplayValue::Array(items) => {
                out.push(15);
                out.extend_from_slice(&(items.len() as u64).to_le_bytes());
                for item in items.iter().rev() {
                    stack.push(item);
                }
            }
            ReplayValue::Struct { id, fields } => {
                out.push(16);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&(fields.len() as u64).to_le_bytes());
                for field in fields.iter().rev() {
                    stack.push(field);
                }
            }
            ReplayValue::Enum {
                id,
                variant,
                payload,
            } => {
                out.push(17);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&variant.to_le_bytes());
                out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
                for item in payload.iter().rev() {
                    stack.push(item);
                }
            }
            ReplayValue::Handle {
                table_id,
                slot,
                gen,
            } => {
                out.push(18);
                out.extend_from_slice(&table_id.to_le_bytes());
                out.extend_from_slice(&slot.to_le_bytes());
                out.extend_from_slice(&gen.to_le_bytes());
            }
        }
    }
}

/// Returns `true` for internal/pure namespaces whose recorded outputs must never
/// be captured or injected into recomputed code.
pub fn is_forbidden_internal_cap(cap: &str) -> bool {
    let trimmed = cap.trim().to_ascii_lowercase();
    let is_sep = |c: char| matches!(c, ':' | '/' | '.' | '_' | '-') || c.is_ascii_whitespace();
    let root = trimmed.split(is_sep).next().unwrap_or("");
    matches!(
        root,
        "internal" | "pure" | "compute" | "eval" | "vm" | "local" | "mockinternal" | "replay"
    ) || trimmed
        .strip_prefix("mock_internal")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(is_sep))
}

/// One recorded external boundary event inside an [`OfflineDecisionBundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedEffect {
    pub seq: u64,
    pub task_id: u32,
    pub cap: String,
    pub method: String,
    pub class: EffectClass,
    pub args: Vec<ReplayValue>,
    pub outcome: Result<ReplayValue, TrapCode>,
    pub receipt_id: Option<String>,
    /// Prior `seq`s that causally precede this effect (must all be `< seq`).
    pub causal_deps: Vec<u64>,
    pub resource_key: Option<String>,
    pub is_write: bool,
    pub checkpoint_ref: Option<u32>,
}

/// Exploration model used when producing or checking a bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleModel {
    SerialDefault,
    VmSiblingOrder,
    BoundedPor,
    FairRoundRobin,
    /// Native OS thread interleavings. `exhaustive` is structurally forbidden to be `true`.
    NativeInterleaving {
        observed_runs: u64,
        exhaustive: bool,
    },
}

impl ScheduleModel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SerialDefault => "serial_default",
            Self::VmSiblingOrder => "vm_sibling_order",
            Self::BoundedPor => "bounded_por",
            Self::FairRoundRobin => "fair_round_robin",
            Self::NativeInterleaving { .. } => "native_interleaving",
        }
    }
}

/// Fairness policy constraining scheduling exploration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FairnessPolicy {
    RoundRobin { max_consecutive: u32 },
    WeaklyFair { max_wait_steps: u32 },
    Unbounded,
}

impl Default for FairnessPolicy {
    fn default() -> Self {
        Self::RoundRobin { max_consecutive: 4 }
    }
}

impl FairnessPolicy {
    pub fn validate(self) -> Result<(), ReplayError> {
        match self {
            Self::RoundRobin { max_consecutive: 0 } => {
                Err(invalid("RoundRobin max_consecutive must be >= 1"))
            }
            Self::WeaklyFair { max_wait_steps: 0 } => {
                Err(invalid("WeaklyFair max_wait_steps must be >= 1"))
            }
            _ => Ok(()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RoundRobin { .. } => "round_robin",
            Self::WeaklyFair { .. } => "weakly_fair",
            Self::Unbounded => "unbounded",
        }
    }
}

/// Visible resource bound governing schedule exploration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchBound {
    pub max_executions: usize,
    pub max_depth: usize,
    pub max_steps_per_exec: usize,
    pub explored: usize,
    pub pruned_independent: usize,
    pub unfair_skipped: usize,
    pub hit_bound: bool,
    pub bound_reason: Option<String>,
}

impl SearchBound {
    pub fn new(max_executions: usize, max_depth: usize, max_steps_per_exec: usize) -> Self {
        Self {
            max_executions,
            max_depth,
            max_steps_per_exec,
            explored: 0,
            pruned_independent: 0,
            unfair_skipped: 0,
            hit_bound: false,
            bound_reason: None,
        }
    }

    pub fn single_run() -> Self {
        Self {
            max_executions: 1,
            max_depth: 1024,
            max_steps_per_exec: 65_536,
            explored: 1,
            pruned_independent: 0,
            unfair_skipped: 0,
            hit_bound: false,
            bound_reason: None,
        }
    }

    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.max_executions > 0 && self.explored > self.max_executions {
            return Err(invalid("explored count exceeds configured max_executions"));
        }
        if self.hit_bound && self.bound_reason.as_deref().is_none_or(str::is_empty) {
            return Err(invalid("hit_bound=true requires a non-empty bound_reason"));
        }
        Ok(())
    }
}

/// Recorded scheduling choices, model, fairness policy, and visible search bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleRecord {
    pub choices: Vec<(usize, usize)>,
    pub model: ScheduleModel,
    pub fairness: FairnessPolicy,
    pub native_interleavings_missing: bool,
    pub bound: SearchBound,
    pub exhaustive: bool,
}

impl Default for ScheduleRecord {
    fn default() -> Self {
        Self {
            choices: Vec::new(),
            model: ScheduleModel::SerialDefault,
            fairness: FairnessPolicy::default(),
            native_interleavings_missing: true,
            bound: SearchBound::single_run(),
            exhaustive: false,
        }
    }
}

impl ScheduleRecord {
    pub fn validate(&self) -> Result<(), ReplayError> {
        self.fairness.validate()?;
        self.bound.validate()?;
        for &(ready, offset) in &self.choices {
            if ready == 0 || offset >= ready {
                return Err(invalid(format!(
                    "invalid schedule choice ({ready}, {offset})"
                )));
            }
        }
        if matches!(
            self.model,
            ScheduleModel::NativeInterleaving {
                exhaustive: true,
                ..
            }
        ) {
            return Err(invalid(
                "native interleavings cannot be marked as exhaustively checked",
            ));
        }
        if self.exhaustive
            && (self.native_interleavings_missing
                || self.bound.hit_bound
                || self.bound.unfair_skipped > 0)
        {
            return Err(invalid(
                "missing native interleavings, hit search bound, or fairness pruning cannot be marked exhaustive",
            ));
        }
        Ok(())
    }

    pub fn coverage_claim(&self) -> &'static str {
        if self.exhaustive {
            "model_exhaustive"
        } else if self.native_interleavings_missing {
            "bounded_non_exhaustive_missing_native_interleavings"
        } else if self.bound.hit_bound {
            "bounded_truncated"
        } else {
            "bounded_fair_subset"
        }
    }
}

/// Checkpoint referencing a causal event cut and optional `WorldSnapshot` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointEntry {
    pub id: u32,
    pub at_seq: u64,
    pub world_bytes: Option<Vec<u8>>,
    pub state_digest: [u8; 32],
    pub consumed_effects: usize,
    pub schedule_cursor: usize,
}

/// Honest completeness status of a captured bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Completeness {
    Complete,
    Truncated { reason: String },
    Redacted { fields: Vec<String> },
    NativeInterleavingsUnobserved { reason: String },
}

impl Completeness {
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Truncated { .. } => "truncated",
            Self::Redacted { .. } => "redacted",
            Self::NativeInterleavingsUnobserved { .. } => "native_interleavings_unobserved",
        }
    }
}

/// Portable, self-contained offline decision replay bundle (`SLMOFF01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineDecisionBundle {
    pub version: u16,
    pub scenario: String,
    pub source_host: String,
    pub program_sha256: [u8; 32],
    pub initial_world_bytes: Option<Vec<u8>>,
    pub entry_fn: String,
    pub entry_args: Vec<ReplayValue>,
    pub seed: u64,
    pub effects: Vec<RecordedEffect>,
    pub schedule: ScheduleRecord,
    pub checkpoints: Vec<CheckpointEntry>,
    /// Recorded failing decision sequence number (checked post-execution, never injected).
    pub failing_seq: Option<u64>,
    /// Recorded failure summary (oracle expectation only, never injected).
    pub expected_failure: Option<String>,
    pub completeness: Completeness,
}

impl OfflineDecisionBundle {
    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.version != OFFLINE_BUNDLE_VERSION {
            return Err(invalid(format!(
                "unsupported SLMOFF01 version {}",
                self.version
            )));
        }
        check_str(&self.scenario, "scenario")?;
        check_str(&self.source_host, "source_host")?;
        check_str(&self.entry_fn, "entry_fn")?;
        if self.entry_fn.is_empty() {
            return Err(invalid("entry_fn must not be empty"));
        }
        if let Some(wb) = &self.initial_world_bytes {
            if wb.len() > MAX_OFFLINE_BYTES_LEN {
                return Err(invalid("initial_world_bytes exceeds MAX_OFFLINE_BYTES_LEN"));
            }
        }
        for arg in &self.entry_args {
            arg.validate(0)?;
        }
        if self.effects.len() > MAX_OFFLINE_EFFECTS {
            return Err(invalid("effects count exceeds MAX_OFFLINE_EFFECTS"));
        }
        if self.checkpoints.len() > MAX_OFFLINE_CHECKPOINTS {
            return Err(invalid("checkpoints count exceeds MAX_OFFLINE_CHECKPOINTS"));
        }
        let mut seen_seq = BTreeSet::new();
        let mut prev_seq = 0u64;
        for ev in &self.effects {
            if ev.seq == 0 || ev.seq <= prev_seq {
                return Err(invalid(format!(
                    "effect seq must be strictly increasing positive integer (got {} after {prev_seq})",
                    ev.seq
                )));
            }
            if ev.cap.is_empty() || ev.method.is_empty() {
                return Err(invalid("effect cap and method must be non-empty"));
            }
            check_str(&ev.cap, "effect.cap")?;
            check_str(&ev.method, "effect.method")?;
            if is_forbidden_internal_cap(&ev.cap) {
                return Err(invalid(format!(
                    "forbidden internal namespace `{}` in recorded external effect",
                    ev.cap
                )));
            }
            if ev.cap == "Clock" && ev.class != EffectClass::Time {
                return Err(invalid("Clock capability must use EffectClass::Time"));
            }
            if ev.cap == "Random" && ev.class != EffectClass::Random {
                return Err(invalid("Random capability must use EffectClass::Random"));
            }
            for arg in &ev.args {
                arg.validate(0)?;
            }
            if let Ok(val) = &ev.outcome {
                val.validate(0)?;
            }
            if let Some(rcpt) = &ev.receipt_id {
                if rcpt.is_empty() {
                    return Err(invalid("receipt_id must not be empty when present"));
                }
                check_str(rcpt, "receipt_id")?;
            }
            if let Some(rk) = &ev.resource_key {
                if rk.is_empty() {
                    return Err(invalid("resource_key must not be empty when present"));
                }
                check_str(rk, "resource_key")?;
            }
            for &dep in &ev.causal_deps {
                if dep >= ev.seq || !seen_seq.contains(&dep) {
                    return Err(invalid(format!(
                        "effect seq {} has invalid causal dep {dep}",
                        ev.seq
                    )));
                }
            }
            seen_seq.insert(ev.seq);
            prev_seq = ev.seq;
        }
        self.schedule.validate()?;
        if self.schedule.exhaustive && !self.completeness.is_complete() {
            return Err(invalid(format!(
                "bundle with completeness `{}` cannot be marked exhaustive",
                self.completeness.label()
            )));
        }
        let mut prev_cp_id: Option<u32> = None;
        let mut prev_cp_seq = 0u64;
        for cp in &self.checkpoints {
            if prev_cp_id.is_some_and(|id| cp.id <= id) {
                return Err(invalid("checkpoint ids must be strictly increasing"));
            }
            if cp.at_seq < prev_cp_seq {
                return Err(invalid("checkpoint at_seq must be non-decreasing"));
            }
            if cp.consumed_effects > self.effects.len() {
                return Err(invalid("checkpoint consumed_effects exceeds effects.len()"));
            }
            if cp.schedule_cursor > self.schedule.choices.len() {
                return Err(invalid("checkpoint schedule_cursor exceeds choices.len()"));
            }
            let expected_seq = if cp.consumed_effects == 0 {
                0
            } else {
                self.effects[cp.consumed_effects - 1].seq
            };
            if cp.at_seq != expected_seq {
                return Err(invalid(format!(
                    "checkpoint {} at_seq {} does not match consumed effect seq {expected_seq}",
                    cp.id, cp.at_seq
                )));
            }
            if let Some(wb) = &cp.world_bytes {
                if wb.len() > MAX_OFFLINE_BYTES_LEN {
                    return Err(invalid("checkpoint world_bytes exceeds MAX_OFFLINE_BYTES_LEN"));
                }
            }
            prev_cp_id = Some(cp.id);
            prev_cp_seq = cp.at_seq;
        }
        if let Some(fseq) = self.failing_seq {
            if !seen_seq.contains(&fseq) {
                return Err(invalid(format!(
                    "failing_seq {fseq} does not reference a recorded effect"
                )));
            }
        }
        if let Some(msg) = &self.expected_failure {
            check_str(msg, "expected_failure")?;
        }
        match &self.completeness {
            Completeness::Complete => {}
            Completeness::Truncated { reason }
            | Completeness::NativeInterleavingsUnobserved { reason } => {
                check_str(reason, "completeness.reason")?;
            }
            Completeness::Redacted { fields } => {
                for f in fields {
                    check_str(f, "completeness.fields")?;
                }
            }
        }
        Ok(())
    }
}

/// Encodes an [`OfflineDecisionBundle`] into canonical checksummed `SLMOFF01` bytes.
pub fn encode_bundle_bin(bundle: &OfflineDecisionBundle) -> Result<Vec<u8>, ReplayError> {
    bundle.validate()?;
    let mut w = Writer::default();
    w.raw(OFFLINE_BUNDLE_MAGIC);
    w.u16(OFFLINE_BUNDLE_VERSION);
    w.u16(0); // reserved flags
    w.str(&bundle.scenario)?;
    w.str(&bundle.source_host)?;
    w.raw(&bundle.program_sha256);
    w.opt_bytes(bundle.initial_world_bytes.as_deref(), MAX_OFFLINE_BYTES_LEN)?;
    w.str(&bundle.entry_fn)?;
    w.values(&bundle.entry_args)?;
    w.u64(bundle.seed);

    w.u32(bundle.effects.len() as u32);
    for ev in &bundle.effects {
        w.u64(ev.seq);
        w.u32(ev.task_id);
        w.str(&ev.cap)?;
        w.str(&ev.method)?;
        w.u8(ev.class as u8);
        w.values(&ev.args)?;
        match &ev.outcome {
            Ok(v) => {
                w.u8(0);
                v.encode_into(&mut w)?;
            }
            Err(code) => {
                w.u8(1);
                w.u8(trap_to_u8(*code));
            }
        }
        w.opt_str(ev.receipt_id.as_deref())?;
        w.u32(ev.causal_deps.len() as u32);
        for &dep in &ev.causal_deps {
            w.u64(dep);
        }
        w.opt_str(ev.resource_key.as_deref())?;
        w.u8(u8::from(ev.is_write));
        w.opt_u32(ev.checkpoint_ref);
    }

    let s = &bundle.schedule;
    w.u32(s.choices.len() as u32);
    for &(ready, offset) in &s.choices {
        w.u64(ready as u64);
        w.u64(offset as u64);
    }
    match s.model {
        ScheduleModel::SerialDefault => w.u8(0),
        ScheduleModel::VmSiblingOrder => w.u8(1),
        ScheduleModel::BoundedPor => w.u8(2),
        ScheduleModel::FairRoundRobin => w.u8(3),
        ScheduleModel::NativeInterleaving {
            observed_runs,
            exhaustive,
        } => {
            w.u8(4);
            w.u64(observed_runs);
            w.u8(u8::from(exhaustive));
        }
    }
    match s.fairness {
        FairnessPolicy::RoundRobin { max_consecutive } => {
            w.u8(0);
            w.u32(max_consecutive);
        }
        FairnessPolicy::WeaklyFair { max_wait_steps } => {
            w.u8(1);
            w.u32(max_wait_steps);
        }
        FairnessPolicy::Unbounded => w.u8(2),
    }
    w.u8(u8::from(s.native_interleavings_missing));
    w.u64(s.bound.max_executions as u64);
    w.u64(s.bound.max_depth as u64);
    w.u64(s.bound.max_steps_per_exec as u64);
    w.u64(s.bound.explored as u64);
    w.u64(s.bound.pruned_independent as u64);
    w.u64(s.bound.unfair_skipped as u64);
    w.u8(u8::from(s.bound.hit_bound));
    w.opt_str(s.bound.bound_reason.as_deref())?;
    w.u8(u8::from(s.exhaustive));

    w.u32(bundle.checkpoints.len() as u32);
    for cp in &bundle.checkpoints {
        w.u32(cp.id);
        w.u64(cp.at_seq);
        w.opt_bytes(cp.world_bytes.as_deref(), MAX_OFFLINE_BYTES_LEN)?;
        w.raw(&cp.state_digest);
        w.u64(cp.consumed_effects as u64);
        w.u64(cp.schedule_cursor as u64);
    }

    w.opt_u64(bundle.failing_seq);
    w.opt_str(bundle.expected_failure.as_deref())?;
    match &bundle.completeness {
        Completeness::Complete => w.u8(0),
        Completeness::Truncated { reason } => {
            w.u8(1);
            w.str(reason)?;
        }
        Completeness::Redacted { fields } => {
            w.u8(2);
            w.u32(fields.len() as u32);
            for f in fields {
                w.str(f)?;
            }
        }
        Completeness::NativeInterleavingsUnobserved { reason } => {
            w.u8(3);
            w.str(reason)?;
        }
    }

    if w.buf.len() + 32 > MAX_OFFLINE_BUNDLE_BYTES {
        return Err(invalid("SLMOFF01 bundle exceeds MAX_OFFLINE_BUNDLE_BYTES"));
    }
    let digest = sha256(&w.buf);
    w.raw(&digest);
    Ok(w.buf)
}

/// Decodes and strictly validates a `SLMOFF01` binary bundle.
pub fn decode_bundle_bin(bytes: &[u8]) -> Result<OfflineDecisionBundle, ReplayError> {
    if bytes.len() > MAX_OFFLINE_BUNDLE_BYTES {
        return Err(invalid("SLMOFF01 bundle exceeds MAX_OFFLINE_BUNDLE_BYTES"));
    }
    if bytes.len() < 8 + 2 + 2 + 32 {
        return Err(invalid("truncated SLMOFF01 bundle"));
    }
    let (body, trailer) = bytes.split_at(bytes.len() - 32);
    let expected = sha256(body);
    if trailer != expected {
        return Err(invalid("SLMOFF01 SHA-256 checksum mismatch"));
    }
    let mut r = Reader { buf: body, pos: 0 };
    if r.take(8)? != OFFLINE_BUNDLE_MAGIC {
        return Err(invalid("invalid SLMOFF01 magic"));
    }
    let version = r.u16()?;
    if version != OFFLINE_BUNDLE_VERSION {
        return Err(invalid(format!("unsupported SLMOFF01 version {version}")));
    }
    let flags = r.u16()?;
    if flags != 0 {
        return Err(invalid(format!("unsupported SLMOFF01 flags {flags:#x}")));
    }

    let scenario = r.str()?;
    let source_host = r.str()?;
    let program_sha256: [u8; 32] = r
        .take(32)?
        .try_into()
        .map_err(|_| invalid("program_sha256 size"))?;
    let initial_world_bytes = r.opt_bytes(MAX_OFFLINE_BYTES_LEN)?;
    let entry_fn = r.str()?;
    let entry_args = r.values(0)?;
    let seed = r.u64()?;

    let eff_len = r.u32()? as usize;
    if eff_len > MAX_OFFLINE_EFFECTS {
        return Err(invalid("effects count exceeds MAX_OFFLINE_EFFECTS"));
    }
    let mut effects = Vec::with_capacity(eff_len.min(256));
    for _ in 0..eff_len {
        let seq = r.u64()?;
        let task_id = r.u32()?;
        let cap = r.str()?;
        let method = r.str()?;
        let class = EffectClass::from_u8(r.u8()?)?;
        let args = r.values(0)?;
        let outcome = match r.u8()? {
            0 => Ok(ReplayValue::decode_from(&mut r, 0)?),
            1 => Err(trap_from_u8(r.u8()?)?),
            t => return Err(invalid(format!("invalid outcome tag {t}"))),
        };
        let receipt_id = r.opt_str()?;
        let dep_len = r.u32()? as usize;
        if dep_len > MAX_OFFLINE_EFFECTS {
            return Err(invalid("causal_deps count exceeds limit"));
        }
        let mut causal_deps = Vec::with_capacity(dep_len.min(64));
        for _ in 0..dep_len {
            causal_deps.push(r.u64()?);
        }
        let resource_key = r.opt_str()?;
        let is_write = r.bool()?;
        let checkpoint_ref = r.opt_u32()?;
        effects.push(RecordedEffect {
            seq,
            task_id,
            cap,
            method,
            class,
            args,
            outcome,
            receipt_id,
            causal_deps,
            resource_key,
            is_write,
            checkpoint_ref,
        });
    }

    let choice_len = r.u32()? as usize;
    if choice_len > MAX_OFFLINE_EFFECTS {
        return Err(invalid("schedule choices count exceeds limit"));
    }
    let mut choices = Vec::with_capacity(choice_len.min(256));
    for _ in 0..choice_len {
        let ready = usize::try_from(r.u64()?).map_err(|_| invalid("choice ready overflow"))?;
        let offset = usize::try_from(r.u64()?).map_err(|_| invalid("choice offset overflow"))?;
        choices.push((ready, offset));
    }
    let model = match r.u8()? {
        0 => ScheduleModel::SerialDefault,
        1 => ScheduleModel::VmSiblingOrder,
        2 => ScheduleModel::BoundedPor,
        3 => ScheduleModel::FairRoundRobin,
        4 => ScheduleModel::NativeInterleaving {
            observed_runs: r.u64()?,
            exhaustive: r.bool()?,
        },
        other => return Err(invalid(format!("unknown ScheduleModel tag {other}"))),
    };
    let fairness = match r.u8()? {
        0 => FairnessPolicy::RoundRobin {
            max_consecutive: r.u32()?,
        },
        1 => FairnessPolicy::WeaklyFair {
            max_wait_steps: r.u32()?,
        },
        2 => FairnessPolicy::Unbounded,
        other => return Err(invalid(format!("unknown FairnessPolicy tag {other}"))),
    };
    let native_interleavings_missing = r.bool()?;
    let bound = SearchBound {
        max_executions: usize::try_from(r.u64()?).map_err(|_| invalid("max_executions overflow"))?,
        max_depth: usize::try_from(r.u64()?).map_err(|_| invalid("max_depth overflow"))?,
        max_steps_per_exec: usize::try_from(r.u64()?)
            .map_err(|_| invalid("max_steps_per_exec overflow"))?,
        explored: usize::try_from(r.u64()?).map_err(|_| invalid("explored overflow"))?,
        pruned_independent: usize::try_from(r.u64()?)
            .map_err(|_| invalid("pruned_independent overflow"))?,
        unfair_skipped: usize::try_from(r.u64()?).map_err(|_| invalid("unfair_skipped overflow"))?,
        hit_bound: r.bool()?,
        bound_reason: r.opt_str()?,
    };
    let exhaustive = r.bool()?;

    let cp_len = r.u32()? as usize;
    if cp_len > MAX_OFFLINE_CHECKPOINTS {
        return Err(invalid("checkpoints count exceeds MAX_OFFLINE_CHECKPOINTS"));
    }
    let mut checkpoints = Vec::with_capacity(cp_len.min(64));
    for _ in 0..cp_len {
        let id = r.u32()?;
        let at_seq = r.u64()?;
        let world_bytes = r.opt_bytes(MAX_OFFLINE_BYTES_LEN)?;
        let state_digest: [u8; 32] = r
            .take(32)?
            .try_into()
            .map_err(|_| invalid("state_digest size"))?;
        let consumed_effects =
            usize::try_from(r.u64()?).map_err(|_| invalid("consumed_effects overflow"))?;
        let schedule_cursor =
            usize::try_from(r.u64()?).map_err(|_| invalid("schedule_cursor overflow"))?;
        checkpoints.push(CheckpointEntry {
            id,
            at_seq,
            world_bytes,
            state_digest,
            consumed_effects,
            schedule_cursor,
        });
    }

    let failing_seq = r.opt_u64()?;
    let expected_failure = r.opt_str()?;
    let completeness = match r.u8()? {
        0 => Completeness::Complete,
        1 => Completeness::Truncated { reason: r.str()? },
        2 => {
            let n = r.u32()? as usize;
            if n > MAX_OFFLINE_SEQ_ITEMS {
                return Err(invalid("redacted fields count exceeds limit"));
            }
            let mut fields = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                fields.push(r.str()?);
            }
            Completeness::Redacted { fields }
        }
        3 => Completeness::NativeInterleavingsUnobserved { reason: r.str()? },
        other => return Err(invalid(format!("unknown Completeness tag {other}"))),
    };

    if r.pos != r.buf.len() {
        return Err(invalid("trailing bytes in SLMOFF01 bundle"));
    }

    let bundle = OfflineDecisionBundle {
        version,
        scenario,
        source_host,
        program_sha256,
        initial_world_bytes,
        entry_fn,
        entry_args,
        seed,
        effects,
        schedule: ScheduleRecord {
            choices,
            model,
            fairness,
            native_interleavings_missing,
            bound,
            exhaustive,
        },
        checkpoints,
        failing_seq,
        expected_failure,
        completeness,
    };
    bundle.validate()?;
    Ok(bundle)
}

/// Optional annotation attached to the next capability call captured by [`RecordingHost`].
#[derive(Clone, Debug, Default)]
pub struct EffectAnnotation {
    pub class: Option<EffectClass>,
    pub receipt_id: Option<String>,
    pub resource_key: Option<String>,
    pub is_write: Option<bool>,
    pub extra_causal_deps: Vec<u64>,
    pub checkpoint_ref: Option<u32>,
}

/// Live-run wrapper that captures provider results, time, randomness, scheduling
/// choices, causal dependencies, checkpoints, and external effect receipts.
pub struct RecordingHost<'a, P: CapabilityProvider> {
    inner: &'a mut P,
    next_seq: u64,
    effects: Vec<RecordedEffect>,
    last_task_seq: BTreeMap<u32, u64>,
    checkpoints: Vec<CheckpointEntry>,
    next_annotation: Option<EffectAnnotation>,
    capture_error: Option<String>,
    redacted_fields: Vec<String>,
    truncated_reason: Option<String>,
    max_effects: usize,
}

impl<'a, P: CapabilityProvider> RecordingHost<'a, P> {
    pub fn new(inner: &'a mut P) -> Self {
        Self {
            inner,
            next_seq: 1,
            effects: Vec::new(),
            last_task_seq: BTreeMap::new(),
            checkpoints: Vec::new(),
            next_annotation: None,
            capture_error: None,
            redacted_fields: Vec::new(),
            truncated_reason: None,
            max_effects: MAX_OFFLINE_EFFECTS,
        }
    }

    pub fn with_max_effects(mut self, max_effects: usize) -> Self {
        self.max_effects = max_effects.min(MAX_OFFLINE_EFFECTS);
        self
    }

    pub fn annotate_next(&mut self, ann: EffectAnnotation) {
        self.next_annotation = Some(ann);
    }

    pub fn record_redacted_field(&mut self, field: impl Into<String>) {
        self.redacted_fields.push(field.into());
    }

    pub fn last_seq(&self) -> Option<u64> {
        self.effects.last().map(|e| e.seq)
    }

    pub fn effects(&self) -> &[RecordedEffect] {
        &self.effects
    }

    pub fn capture_error(&self) -> Option<&str> {
        self.capture_error.as_deref()
    }

    /// Saves a causal checkpoint referencing the current captured prefix.
    pub fn record_checkpoint(
        &mut self,
        id: u32,
        world_bytes: Option<Vec<u8>>,
        state_digest: [u8; 32],
        schedule_cursor: usize,
    ) {
        let at_seq = self.last_seq().unwrap_or(0);
        self.checkpoints.push(CheckpointEntry {
            id,
            at_seq,
            world_bytes,
            state_digest,
            consumed_effects: self.effects.len(),
            schedule_cursor,
        });
    }

    /// Consumes captured effects and builds a validated [`OfflineDecisionBundle`].
    #[allow(clippy::too_many_arguments)]
    pub fn into_bundle(
        self,
        scenario: impl Into<String>,
        source_host: impl Into<String>,
        program_sha256: [u8; 32],
        initial_world_bytes: Option<Vec<u8>>,
        entry_fn: impl Into<String>,
        entry_args: Vec<ReplayValue>,
        seed: u64,
        schedule: ScheduleRecord,
        failing_seq: Option<u64>,
        expected_failure: Option<String>,
    ) -> Result<OfflineDecisionBundle, ReplayError> {
        if let Some(err) = self.capture_error {
            return Err(invalid(format!("recording failed: {err}")));
        }
        let completeness = if let Some(reason) = self.truncated_reason {
            Completeness::Truncated { reason }
        } else if !self.redacted_fields.is_empty() {
            Completeness::Redacted {
                fields: self.redacted_fields,
            }
        } else if schedule.native_interleavings_missing {
            Completeness::NativeInterleavingsUnobserved {
                reason: "captured from single/cooperative execution without observing native thread interleavings".to_owned(),
            }
        } else {
            Completeness::Complete
        };
        let bundle = OfflineDecisionBundle {
            version: OFFLINE_BUNDLE_VERSION,
            scenario: scenario.into(),
            source_host: source_host.into(),
            program_sha256,
            initial_world_bytes,
            entry_fn: entry_fn.into(),
            entry_args,
            seed,
            effects: self.effects,
            schedule,
            checkpoints: self.checkpoints,
            failing_seq,
            expected_failure,
            completeness,
        };
        bundle.validate()?;
        Ok(bundle)
    }

    fn classify_effect(cap: &str, method: &str) -> (EffectClass, bool) {
        if cap == "Clock" {
            return (EffectClass::Time, false);
        }
        if cap == "Random" {
            return (EffectClass::Random, false);
        }
        let lower_m = method.to_ascii_lowercase();
        let is_receipt = matches!(cap, "Console" | "Upload" | "Wake")
            && !matches!(lower_m.as_str(), "status" | "get" | "read" | "inspect")
            || matches!(
                lower_m.as_str(),
                "commit"
                    | "rollback"
                    | "write"
                    | "write_file"
                    | "send"
                    | "put_chunk"
                    | "finalize"
                    | "start_upload"
                    | "notify"
                    | "signal"
                    | "stage_write"
            );
        if is_receipt {
            (EffectClass::ExternalReceipt, true)
        } else {
            (EffectClass::ProviderResult, false)
        }
    }
}

impl<P: CapabilityProvider> CapabilityProvider for RecordingHost<'_, P> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, TrapCode> {
        let ann = self.next_annotation.take().unwrap_or_default();
        if is_forbidden_internal_cap(cap) {
            self.capture_error = Some(format!(
                "refused to capture internal namespace `{cap}.{method}`"
            ));
            return Err(TrapCode::MissingCapability);
        }
        if self.effects.len() >= self.max_effects {
            self.truncated_reason = Some(format!(
                "effect buffer reached limit ({})",
                self.max_effects
            ));
            return Err(TrapCode::OutOfMemory);
        }
        let seq = self.next_seq;
        for &dep in &ann.extra_causal_deps {
            if dep == 0 || dep >= seq {
                self.capture_error = Some(format!(
                    "invalid extra_causal_dep {dep} for effect seq {seq} in {cap}.{method}"
                ));
                return Err(TrapCode::Panic);
            }
        }
        let encoded_args = match args
            .iter()
            .map(ReplayValue::from_vm)
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(v) => v,
            Err(e) => {
                self.capture_error = Some(format!("failed to encode args for {cap}.{method}: {e}"));
                return Err(TrapCode::Panic);
            }
        };
        let result = self.inner.call_in_task(task_id, cap, method, args);
        let outcome = match &result {
            Ok(val) => match ReplayValue::from_vm(val) {
                Ok(v) => Ok(v),
                Err(e) => {
                    self.capture_error = Some(format!(
                        "failed to encode result for {cap}.{method}: {e}"
                    ));
                    return Err(TrapCode::Panic);
                }
            },
            Err(code) => Err(*code),
        };
        let (default_class, default_write) = Self::classify_effect(cap, method);
        let class = ann.class.unwrap_or(default_class);
        let is_write = ann.is_write.unwrap_or(default_write);
        self.next_seq += 1;
        let receipt_id = ann.receipt_id.or_else(|| {
            (class == EffectClass::ExternalReceipt)
                .then(|| format!("rcpt:{cap}.{method}:{seq}"))
        });
        let mut deps = Vec::new();
        if let Some(&prev) = self.last_task_seq.get(&task_id) {
            deps.push(prev);
        }
        for dep in ann.extra_causal_deps {
            if !deps.contains(&dep) {
                deps.push(dep);
            }
        }
        deps.sort_unstable();
        self.last_task_seq.insert(task_id, seq);
        self.effects.push(RecordedEffect {
            seq,
            task_id,
            cap: cap.to_owned(),
            method: method.to_owned(),
            class,
            args: encoded_args,
            outcome,
            receipt_id,
            causal_deps: deps,
            resource_key: ann.resource_key,
            is_write,
            checkpoint_ref: ann.checkpoint_ref,
        });
        result
    }
}

/// Matching mode enforced by [`DenyByDefaultReplayHost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayMatchMode {
    /// Effects must occur in exact recorded global sequence order.
    StrictOrder,
    /// Effects follow per-task program order and explicit `causal_deps`, allowing
    /// alternative interleavings of independent tasks against the same inputs.
    PerTaskCausal,
}

/// Divergence flagged by [`DenyByDefaultReplayHost`] (never silently falls back to live I/O).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayDivergence {
    ChangedRequest {
        expected_seq: u64,
        expected_task_id: u32,
        got_task_id: u32,
        expected_cap: String,
        expected_method: String,
        got_cap: String,
        got_method: String,
        reason: String,
        expected_args_sha256: [u8; 32],
        got_args_sha256: [u8; 32],
        changed_arg_index: Option<usize>,
    },
    UnrecordedEffect {
        task_id: u32,
        cap: String,
        method: String,
        args_sha256: [u8; 32],
    },
    SkippedEffect {
        seq: u64,
        task_id: u32,
        cap: String,
        method: String,
    },
    CausalOrderViolation {
        seq: u64,
        missing_dep: u64,
        cap: String,
        method: String,
    },
    ForbiddenInternalInjection {
        cap: String,
        method: String,
    },
    NonPortableArgument {
        task_id: u32,
        cap: String,
        method: String,
        reason: String,
    },
}

/// Post-execution summary produced by [`DenyByDefaultReplayHost::finish`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayHostReport {
    pub live_writes: u64,
    pub live_reads: u64,
    pub denied_calls: u64,
    pub effects_replayed: usize,
    pub receipts_replayed: usize,
    pub receipt_ids_replayed: Vec<String>,
    pub last_replayed_seq: Option<u64>,
    pub divergences: Vec<ReplayDivergence>,
    pub incomplete_reason: Option<String>,
    pub native_interleavings_missing: bool,
    pub exhaustive: bool,
    pub coverage_claim: &'static str,
}

impl ReplayHostReport {
    pub fn has_divergences(&self) -> bool {
        !self.divergences.is_empty()
    }
}

/// Deny-by-default offline replay host implementing `slime_vm::CapabilityProvider`.
///
/// Structurally holds zero OS handles, zero filesystem access, zero network sockets,
/// zero DB connections, zero wall clock, and zero OS RNG.
pub struct DenyByDefaultReplayHost<'a> {
    bundle: &'a OfflineDecisionBundle,
    mode: ReplayMatchMode,
    strict_cursor: usize,
    per_task_queues: BTreeMap<u32, VecDeque<usize>>,
    consumed: BTreeSet<u64>,
    divergences: Vec<ReplayDivergence>,
    denied_calls: u64,
    effects_replayed: usize,
    receipts_replayed: usize,
    receipt_ids_replayed: Vec<String>,
    last_replayed_seq: Option<u64>,
    sticky_failed: bool,
}

impl<'a> DenyByDefaultReplayHost<'a> {
    pub fn new(bundle: &'a OfflineDecisionBundle, mode: ReplayMatchMode) -> Result<Self, ReplayError> {
        bundle.validate()?;
        Ok(Self::build(bundle, mode, 0))
    }

    /// Resumes offline replay strictly after the causal prefix covered by `checkpoint_id`.
    /// Validates downward-closure so corrupted checkpoints are rejected before execution.
    pub fn from_checkpoint(
        bundle: &'a OfflineDecisionBundle,
        checkpoint_id: u32,
        mode: ReplayMatchMode,
    ) -> Result<(Self, &'a CheckpointEntry), ReplayError> {
        bundle.validate()?;
        let cp = bundle
            .checkpoints
            .iter()
            .find(|c| c.id == checkpoint_id)
            .ok_or_else(|| invalid(format!("checkpoint {checkpoint_id} not found")))?;
        let prefix_seqs: BTreeSet<u64> = bundle.effects[..cp.consumed_effects]
            .iter()
            .map(|e| e.seq)
            .collect();
        for ev in &bundle.effects[..cp.consumed_effects] {
            for &dep in &ev.causal_deps {
                if !prefix_seqs.contains(&dep) {
                    return Err(invalid(format!(
                        "checkpoint {checkpoint_id} violates causal closure: seq {} missing dep {dep}",
                        ev.seq
                    )));
                }
            }
        }
        Ok((Self::build(bundle, mode, cp.consumed_effects), cp))
    }

    fn build(bundle: &'a OfflineDecisionBundle, mode: ReplayMatchMode, start: usize) -> Self {
        let mut consumed = BTreeSet::new();
        for ev in &bundle.effects[..start] {
            consumed.insert(ev.seq);
        }
        let mut per_task_queues: BTreeMap<u32, VecDeque<usize>> = BTreeMap::new();
        for (idx, ev) in bundle.effects.iter().enumerate().skip(start) {
            per_task_queues.entry(ev.task_id).or_default().push_back(idx);
        }
        Self {
            bundle,
            mode,
            strict_cursor: start,
            per_task_queues,
            consumed,
            divergences: Vec::new(),
            denied_calls: 0,
            effects_replayed: 0,
            receipts_replayed: 0,
            receipt_ids_replayed: Vec::new(),
            last_replayed_seq: None,
            sticky_failed: false,
        }
    }

    /// Checks whether all recorded external effects were consumed without divergence.
    /// Call even after a VM trap so skipped or changed requests are never hidden.
    pub fn finish(&mut self) -> ReplayHostReport {
        for ev in &self.bundle.effects {
            if !self.consumed.contains(&ev.seq) {
                self.divergences.push(ReplayDivergence::SkippedEffect {
                    seq: ev.seq,
                    task_id: ev.task_id,
                    cap: ev.cap.clone(),
                    method: ev.method.clone(),
                });
            }
        }
        let incomplete_reason = match &self.bundle.completeness {
            Completeness::Complete => None,
            Completeness::Truncated { reason } => Some(format!("truncated: {reason}")),
            Completeness::Redacted { fields } => {
                Some(format!("redacted fields: {}", fields.join(", ")))
            }
            Completeness::NativeInterleavingsUnobserved { .. } => None,
        };
        ReplayHostReport {
            live_writes: 0,
            live_reads: 0,
            denied_calls: self.denied_calls,
            effects_replayed: self.effects_replayed,
            receipts_replayed: self.receipts_replayed,
            receipt_ids_replayed: self.receipt_ids_replayed.clone(),
            last_replayed_seq: self.last_replayed_seq,
            divergences: self.divergences.clone(),
            incomplete_reason,
            native_interleavings_missing: self.bundle.schedule.native_interleavings_missing,
            exhaustive: self.bundle.schedule.exhaustive && self.bundle.completeness.is_complete(),
            coverage_claim: self.bundle.schedule.coverage_claim(),
        }
    }

    fn deny(&mut self, div: ReplayDivergence) -> TrapCode {
        self.denied_calls += 1;
        self.sticky_failed = true;
        self.divergences.push(div);
        TrapCode::MissingCapability
    }

    fn compare_request(
        expected: &RecordedEffect,
        task_id: u32,
        cap: &str,
        method: &str,
        got_args: &[ReplayValue],
    ) -> Option<ReplayDivergence> {
        let exp_hash = args_sha256(&expected.args);
        let got_hash = args_sha256(got_args);
        let reason = if expected.task_id != task_id {
            Some("task_id changed".to_owned())
        } else if expected.cap != cap || expected.method != method {
            Some("capability or method changed".to_owned())
        } else if expected.args.len() != got_args.len() {
            Some(format!(
                "argument count changed ({} -> {})",
                expected.args.len(),
                got_args.len()
            ))
        } else if expected.args != got_args {
            let idx = expected
                .args
                .iter()
                .zip(got_args.iter())
                .position(|(a, b)| a != b);
            Some(match idx {
                Some(i) => format!("argument {i} changed"),
                None => "arguments changed".to_owned(),
            })
        } else {
            None
        }?;
        let changed_arg_index = expected
            .args
            .iter()
            .zip(got_args.iter())
            .position(|(a, b)| a != b);
        Some(ReplayDivergence::ChangedRequest {
            expected_seq: expected.seq,
            expected_task_id: expected.task_id,
            got_task_id: task_id,
            expected_cap: expected.cap.clone(),
            expected_method: expected.method.clone(),
            got_cap: cap.to_owned(),
            got_method: method.to_owned(),
            reason,
            expected_args_sha256: exp_hash,
            got_args_sha256: got_hash,
            changed_arg_index,
        })
    }
}

impl CapabilityProvider for DenyByDefaultReplayHost<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, TrapCode> {
        if is_forbidden_internal_cap(cap) {
            return Err(self.deny(ReplayDivergence::ForbiddenInternalInjection {
                cap: cap.to_owned(),
                method: method.to_owned(),
            }));
        }
        if self.sticky_failed {
            self.denied_calls += 1;
            return Err(TrapCode::MissingCapability);
        }
        let got_args = match args
            .iter()
            .map(ReplayValue::from_vm)
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(v) => v,
            Err(e) => {
                return Err(self.deny(ReplayDivergence::NonPortableArgument {
                    task_id,
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                    reason: e.to_string(),
                }));
            }
        };

        let next_idx = match self.mode {
            ReplayMatchMode::StrictOrder => {
                if self.strict_cursor < self.bundle.effects.len() {
                    Some(self.strict_cursor)
                } else {
                    None
                }
            }
            ReplayMatchMode::PerTaskCausal => self
                .per_task_queues
                .get(&task_id)
                .and_then(VecDeque::front)
                .copied(),
        };
        let Some(idx) = next_idx else {
            return Err(self.deny(ReplayDivergence::UnrecordedEffect {
                task_id,
                cap: cap.to_owned(),
                method: method.to_owned(),
                args_sha256: args_sha256(&got_args),
            }));
        };
        let expected = &self.bundle.effects[idx];
        if let Some(div) = Self::compare_request(expected, task_id, cap, method, &got_args) {
            return Err(self.deny(div));
        }
        for &dep in &expected.causal_deps {
            if !self.consumed.contains(&dep) {
                return Err(self.deny(ReplayDivergence::CausalOrderViolation {
                    seq: expected.seq,
                    missing_dep: dep,
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                }));
            }
        }

        match self.mode {
            ReplayMatchMode::StrictOrder => self.strict_cursor += 1,
            ReplayMatchMode::PerTaskCausal => {
                if let Some(q) = self.per_task_queues.get_mut(&task_id) {
                    q.pop_front();
                }
            }
        }
        self.consumed.insert(expected.seq);
        self.effects_replayed += 1;
        self.last_replayed_seq = Some(expected.seq);
        if expected.class == EffectClass::ExternalReceipt {
            self.receipts_replayed += 1;
            if let Some(rcpt) = &expected.receipt_id {
                self.receipt_ids_replayed.push(rcpt.clone());
            }
        }
        match &expected.outcome {
            Ok(val) => Ok(val.to_vm()),
            Err(code) => Err(*code),
        }
    }
}

fn invalid(reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidTape {
        reason: reason.into(),
    }
}

fn check_str(s: &str, label: &str) -> Result<(), ReplayError> {
    if s.len() > MAX_OFFLINE_STRING_LEN {
        return Err(invalid(format!("{label} exceeds MAX_OFFLINE_STRING_LEN")));
    }
    Ok(())
}

fn trap_to_u8(code: TrapCode) -> u8 {
    code as u8
}

fn trap_from_u8(v: u8) -> Result<TrapCode, ReplayError> {
    TrapCode::from_u32(u32::from(v))
        .ok_or_else(|| invalid(format!("unknown TrapCode byte {v}")))
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.raw(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.raw(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.raw(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.raw(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.raw(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) -> Result<(), ReplayError> {
        check_str(s, "string")?;
        self.u32(s.len() as u32);
        self.raw(s.as_bytes());
        Ok(())
    }
    fn opt_str(&mut self, s: Option<&str>) -> Result<(), ReplayError> {
        match s {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                self.str(v)?;
            }
        }
        Ok(())
    }
    fn bytes(&mut self, b: &[u8], limit: usize) -> Result<(), ReplayError> {
        if b.len() > limit {
            return Err(invalid("byte slice exceeds limit"));
        }
        self.u32(b.len() as u32);
        self.raw(b);
        Ok(())
    }
    fn opt_bytes(&mut self, b: Option<&[u8]>, limit: usize) -> Result<(), ReplayError> {
        match b {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                self.bytes(v, limit)?;
            }
        }
        Ok(())
    }
    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                self.u32(x);
            }
        }
    }
    fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                self.u64(x);
            }
        }
    }
    fn values(&mut self, values: &[ReplayValue]) -> Result<(), ReplayError> {
        if values.len() > MAX_OFFLINE_SEQ_ITEMS {
            return Err(invalid("value sequence exceeds MAX_OFFLINE_SEQ_ITEMS"));
        }
        self.u32(values.len() as u32);
        for v in values {
            v.encode_into(self)?;
        }
        Ok(())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| invalid("SLMOFF01 length overflow"))?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or_else(|| invalid("truncated SLMOFF01 payload"))?;
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, ReplayError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(invalid(format!("invalid SLMOFF01 bool byte {b}"))),
        }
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
    fn i32(&mut self) -> Result<i32, ReplayError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i64(&mut self) -> Result<i64, ReplayError> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn str(&mut self) -> Result<String, ReplayError> {
        let len = self.u32()? as usize;
        if len > MAX_OFFLINE_STRING_LEN {
            return Err(invalid("SLMOFF01 string exceeds MAX_OFFLINE_STRING_LEN"));
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| invalid("invalid UTF-8 in SLMOFF01 string"))
    }
    fn opt_str(&mut self) -> Result<Option<String>, ReplayError> {
        if self.bool()? {
            Ok(Some(self.str()?))
        } else {
            Ok(None)
        }
    }
    fn bytes(&mut self, limit: usize) -> Result<Vec<u8>, ReplayError> {
        let len = self.u32()? as usize;
        if len > limit {
            return Err(invalid("SLMOFF01 byte slice exceeds limit"));
        }
        Ok(self.take(len)?.to_vec())
    }
    fn opt_bytes(&mut self, limit: usize) -> Result<Option<Vec<u8>>, ReplayError> {
        if self.bool()? {
            Ok(Some(self.bytes(limit)?))
        } else {
            Ok(None)
        }
    }
    fn opt_u32(&mut self) -> Result<Option<u32>, ReplayError> {
        if self.bool()? {
            Ok(Some(self.u32()?))
        } else {
            Ok(None)
        }
    }
    fn opt_u64(&mut self) -> Result<Option<u64>, ReplayError> {
        if self.bool()? {
            Ok(Some(self.u64()?))
        } else {
            Ok(None)
        }
    }
    fn values(&mut self, depth: usize) -> Result<Vec<ReplayValue>, ReplayError> {
        let len = self.u32()? as usize;
        if len > MAX_OFFLINE_SEQ_ITEMS {
            return Err(invalid("SLMOFF01 value sequence exceeds MAX_OFFLINE_SEQ_ITEMS"));
        }
        let mut out = Vec::with_capacity(len.min(64));
        for _ in 0..len {
            out.push(ReplayValue::decode_from(self, depth)?);
        }
        Ok(out)
    }
}
