//! Program versions, live state snapshots, schemas, requests, and explicit migrations.

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

pub use slime_app::{AppSnapshot, FieldSpec, FieldType, StateSchema, StateValue};
use slime_replay::mini_json::Json;
use slime_replay::request_proof::{CandidateRun, ProofContract};
use slime_replay::request_run::{RequestArchive, SpanRef, StagedWrite, TablePrestate};
use slime_replay::slimerun::ReplayFidelity;
use slime_replay::snapshot::{
    encode_snapshot_bin, CowPageHeap, HeapSnapshot, ProgramSnapshot, RuntimeCounters,
    SnapshotHeader, TargetArch, FLAG_PORTABLE,
};

use crate::error::LiveError;
use crate::hash::{fnv1a64, sha256};

/// Deterministic FNV-1a 64-bit structural hash of a [`StateSchema`] (ignoring `generation`).
///
/// Field names, field types, and field order all participate so any structural change
/// requires an explicit user-written [`MigrationFn`].
pub fn schema_structural_hash(schema: &StateSchema) -> u64 {
    let mut bytes = Vec::with_capacity(schema.fields.len() * 16 + 8);
    bytes.extend_from_slice(&(schema.fields.len() as u64).to_le_bytes());
    for f in &schema.fields {
        bytes.extend_from_slice(&(f.name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(f.name.as_bytes());
        let tag = match f.ty {
            FieldType::Bool => 1u8,
            FieldType::I64 => 2u8,
            FieldType::F64 => 3u8,
            FieldType::Bytes => 4u8,
            FieldType::VecF32 => 5u8,
        };
        bytes.push(tag);
    }
    fnv1a64(&bytes)
}

/// Deterministic SHA-256 structural digest of a [`StateSchema`] for `SLMSNP01` headers.
pub fn schema_structural_sha256(schema: &StateSchema) -> [u8; 32] {
    let mut bytes = Vec::with_capacity(schema.fields.len() * 16 + 8);
    bytes.extend_from_slice(&(schema.fields.len() as u64).to_le_bytes());
    for f in &schema.fields {
        bytes.extend_from_slice(&(f.name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(f.name.as_bytes());
        let tag = match f.ty {
            FieldType::Bool => 1u8,
            FieldType::I64 => 2u8,
            FieldType::F64 => 3u8,
            FieldType::Bytes => 4u8,
            FieldType::VecF32 => 5u8,
        };
        bytes.push(tag);
    }
    sha256(&bytes)
}

/// Returns `true` iff two schemas have identical field names, types, and ordering (ignoring generation).
pub fn schema_structurally_equal(a: &StateSchema, b: &StateSchema) -> bool {
    a.fields.len() == b.fields.len()
        && a.fields
            .iter()
            .zip(&b.fields)
            .all(|(fa, fb)| fa.name == fb.name && fa.ty == fb.ty)
}

/// Validates that `values` matches every field name/type slot in `schema`.
pub fn validate_state_against_schema(
    values: &[StateValue],
    schema: &StateSchema,
) -> Result<(), LiveError> {
    if values.len() != schema.fields.len() {
        return Err(LiveError::MigrationInvalidState(format!(
            "state field count {} does not match schema field count {}",
            values.len(),
            schema.fields.len()
        )));
    }
    for (spec, val) in schema.fields.iter().zip(values) {
        if val.field_type() != spec.ty {
            return Err(LiveError::MigrationInvalidState(format!(
                "field `{}` has type {:?}, expected {:?}",
                spec.name,
                val.field_type(),
                spec.ty
            )));
        }
    }
    Ok(())
}

/// Converts a panic payload from `catch_unwind` into an owned message.
pub(crate) fn panic_payload_string(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Runs a closure inside `catch_unwind`, mapping panics to `Err(String)`.
pub(crate) fn catch_panic_result<T, F>(f: F) -> Result<T, Result<String, String>>
where
    F: FnOnce() -> Result<T, String>,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Ok(e)),
        Err(p) => Err(Err(panic_payload_string(p))),
    }
}

/// Version metadata uniquely identifying a candidate or active build.
#[derive(Clone, Debug, PartialEq)]
pub struct VersionMeta {
    /// Human-readable version label.
    pub version_id: String,
    /// Strictly monotonically increasing deployment generation.
    pub generation: u64,
    /// Content digest of the compiled artifact or program definition.
    pub content_sha256: [u8; 32],
    /// State schema expected by this version.
    pub schema: StateSchema,
    /// Capability epoch pinned by this version.
    pub capability_epoch: u64,
}

/// Incoming request routed through [`crate::LiveUpdater::serve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRequest {
    /// Caller-assigned idempotent request identifier.
    pub request_id: String,
    /// Logical HTTP/RPC method (e.g. `GET`, `POST`).
    pub method: String,
    /// Logical route or handler path.
    pub path: String,
    /// Canonical JSON or text payload.
    pub payload: String,
    /// Optional monotonic deadline in nanoseconds.
    pub deadline_ns: u64,
    /// Whether the request mutates durable state.
    pub is_write: bool,
}

impl LiveRequest {
    /// Parses `payload` as canonical JSON if present and non-empty.
    pub fn payload_json(&self) -> Option<Json> {
        if self.payload.is_empty() {
            None
        } else {
            slime_replay::mini_json::parse(&self.payload).ok()
        }
    }
}

/// Response returned by a [`LiveProgram`] handler.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveResponse {
    /// Response status code (e.g. HTTP 200, 400).
    pub status: i64,
    /// Response body text or JSON.
    pub body: String,
    /// Durable writes staged and committed by this request.
    pub writes: Vec<StagedWrite>,
    /// Optional source span metadata.
    pub span: Option<SpanRef>,
    /// Optional logical caller trace.
    pub callers: Vec<String>,
    /// Whether the request's transaction committed durably.
    pub committed: bool,
}

impl LiveResponse {
    /// Convenience constructor for a successful read/write response with no staged DB writes.
    pub fn ok(status: i64, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            writes: Vec::new(),
            span: None,
            callers: Vec::new(),
            committed: true,
        }
    }
}

/// Outcome returned by [`LiveProgram::handle`].
#[derive(Clone, Debug, PartialEq)]
pub enum RequestOutcome {
    /// Request succeeded and committed (may advance state sequence).
    Ok(LiveResponse),
    /// Business-level rejection (e.g. 4xx validation error); does NOT trigger rollback.
    AppRejected(LiveResponse),
    /// Program trap, corruption, or invariant fault; triggers rollback when active in probation
    /// (or when [`crate::LiveConfig::rollback_on_trap_when_active`] is enabled).
    Trap(String),
}

/// Mutable state owned exclusively by one live version slot.
///
/// Uses W04's 2-level 4 KiB [`CowPageHeap`] so cutover snapshots are O(dirty pages + chunks)
/// and immutable `Arc` blobs in [`StateValue`] migrate in O(1).
pub struct LiveState {
    /// Active schema matching `values`.
    pub schema: StateSchema,
    /// Typed schema fields (`Arc` blobs share backing memory across O(1) snapshots).
    pub values: Vec<StateValue>,
    /// W04 2-level 4 KiB Copy-on-Write dirty-page heap.
    pub heap: CowPageHeap,
    /// Monotonic committed request sequence number.
    pub seq: u64,
    /// Capability epoch currently bound to this state.
    pub capability_epoch: u64,
    /// Optional portable `SLMSNP01` VM snapshot when backed by [`crate::VmLiveProgram`].
    pub vm_snapshot: Option<ProgramSnapshot>,
}

impl LiveState {
    /// Constructs a new [`LiveState`] initialized to `schema`'s explicit defaults and a zeroed CoW heap.
    pub fn new(schema: StateSchema, heap_bytes: usize, capability_epoch: u64) -> Result<Self, LiveError> {
        let values = schema.fields.iter().map(|f| f.default.clone()).collect();
        let heap = CowPageHeap::zeroed(heap_bytes)
            .map_err(|e| LiveError::SnapshotFailed(e.to_string()))?;
        Ok(Self {
            schema,
            values,
            heap,
            seq: 0,
            capability_epoch,
            vm_snapshot: None,
        })
    }

    /// Takes an O(dirty pages + n_chunks) CoW checkpoint clone without copying clean 4 KiB pages.
    pub fn cow_checkpoint(&mut self) -> Self {
        let heap = self.heap.take_cow_checkpoint();
        Self {
            schema: self.schema.clone(),
            values: self.values.clone(),
            heap,
            seq: self.seq,
            capability_epoch: self.capability_epoch,
            vm_snapshot: self.vm_snapshot.clone(),
        }
    }

    /// Returns the index of field `name` in `self.schema`.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.schema.fields.iter().position(|f| f.name == name)
    }

    /// Looks up a field value by name.
    pub fn get_field(&self, name: &str) -> Option<&StateValue> {
        self.field_index(name).and_then(|idx| self.values.get(idx))
    }

    /// Replaces a field value by name after verifying its type matches the schema.
    pub fn set_field(&mut self, name: &str, value: StateValue) -> Result<(), LiveError> {
        let idx = self.field_index(name).ok_or_else(|| {
            LiveError::MigrationInvalidState(format!("unknown field `{name}` in schema"))
        })?;
        let expected = self.schema.fields[idx].ty;
        if value.field_type() != expected {
            return Err(LiveError::MigrationInvalidState(format!(
                "field `{name}` expects {expected:?}, got {:?}",
                value.field_type()
            )));
        }
        self.values[idx] = value;
        Ok(())
    }

    /// Encodes the current state (VM snapshot if present, or portable CoW heap snapshot) as `SLMSNP01`.
    pub fn encode_slmsnp01(
        &mut self,
        snapshot_id: u64,
        program_sha256: [u8; 32],
    ) -> Result<Vec<u8>, LiveError> {
        if let Some(ref vm_snap) = self.vm_snapshot {
            return encode_snapshot_bin(vm_snap)
                .map_err(|e| LiveError::SnapshotFailed(e.to_string()));
        }
        let header = SnapshotHeader {
            version: slime_replay::snapshot::SNAPSHOT_VERSION,
            flags: FLAG_PORTABLE,
            program_sha256,
            schema_sha256: schema_structural_sha256(&self.schema),
            source_target: format!("{}-{}", TargetArch::host().as_str(), std::env::consts::OS),
            source_arch: TargetArch::host(),
            snapshot_id,
            parent_snapshot_id: 0,
            tick: self.seq,
            virtual_now_ns: 0,
            step_count: self.seq,
            seed: 0,
            fidelity: ReplayFidelity::Exact,
            capability_epoch: self.capability_epoch,
        };
        let heap: HeapSnapshot = self.heap.snapshot_full(Vec::new(), true);
        let snap = ProgramSnapshot {
            header,
            counters: RuntimeCounters {
                tick: self.seq,
                steps: self.seq,
                ..RuntimeCounters::default()
            },
            heap,
            tables: Vec::new(),
            globals: Vec::new(),
            frames: Vec::new(),
            temp_cells: Default::default(),
            heap_cells: Default::default(),
            shared_cells: Default::default(),
            borrowed_fat_refs: Default::default(),
            fat_cell_vtables: Default::default(),
            atomics: Default::default(),
            chans: Default::default(),
            typed_handles: Default::default(),
            locks: Default::default(),
            task_scopes: Default::default(),
            scheduler: None,
            gpu_buffers: Vec::new(),
            effects: Vec::new(),
            stdout: String::new(),
        };
        snap.validate()
            .map_err(|e| LiveError::SnapshotFailed(e.to_string()))?;
        encode_snapshot_bin(&snap).map_err(|e| LiveError::SnapshotFailed(e.to_string()))
    }
}

/// Explicit user-written converter transforming a snapshot of old state into the new schema.
pub type MigrationFn =
    Arc<dyn Fn(&LiveState, &StateSchema) -> Result<LiveState, String> + Send + Sync>;

/// Versioned executable program hosted by [`crate::LiveUpdater`].
pub trait LiveProgram: Send + Sync {
    /// Returns the immutable metadata for this version.
    fn meta(&self) -> &VersionMeta;

    /// Verifies candidate initialization against the migrated state before cutover.
    fn init_check(&self, state: &LiveState) -> Result<(), String> {
        let _ = state;
        Ok(())
    }

    /// Checks program-specific state invariants after migration or live execution.
    fn validate_invariant(&self, state: &LiveState) -> Result<(), String> {
        let _ = state;
        Ok(())
    }

    /// Handles a single live request against this version's isolated state.
    fn handle(&self, state: &mut LiveState, req: &LiveRequest) -> RequestOutcome;

    /// Optional starting relational prestate captured right before handling `req` for `SLMRUN02` proof replay.
    fn prestate_before_request(&self, _state: &LiveState, _req: &LiveRequest) -> Vec<TablePrestate> {
        Vec::new()
    }

    /// Replays a recorded `SLMRUN02` archive offline against reconstructed prestate.
    ///
    /// Implementations must NEVER perform live OS/FS/network I/O and must NEVER feed
    /// expected responses or expected writes back into candidate execution.
    fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String>;
}

/// Recorded `SLMRUN02` archive paired with an optional independent [`ProofContract`].
#[derive(Clone, Debug)]
pub struct RecordedCase {
    /// Display name for diagnostics.
    pub name: String,
    /// Complete recorded `SLMRUN02` archive.
    pub archive: RequestArchive,
    /// Optional contract checked alongside `archive`.
    pub contract: Option<ProofContract>,
}

/// Complete update request submitted to [`crate::LiveUpdater::update`].
pub struct UpdatePlan {
    /// Active generation that this update expects to replace (prevents stale concurrent swaps).
    pub expected_base_gen: u64,
    /// Candidate program version to prove, initialize, and swap in.
    pub candidate: Arc<dyn LiveProgram>,
    /// Explicit converter required whenever the candidate schema differs structurally.
    pub migration: Option<MigrationFn>,
    /// Optional reverse converter enabling lossless explicit rollback after journal overflow.
    pub reverse_migration: Option<MigrationFn>,
    /// Optional proof contract enforced across every proved recording.
    pub contract: Option<ProofContract>,
    /// Optional canary request executed immediately after swap while the old version stays warm.
    pub post_swap_probe: Option<LiveRequest>,
    /// Additional offline recording cases to prove alongside the live rolling buffer.
    pub extra_recordings: Vec<RecordedCase>,
}

impl UpdatePlan {
    /// Constructs a minimal update plan targeting `expected_base_gen`.
    pub fn new(expected_base_gen: u64, candidate: Arc<dyn LiveProgram>) -> Self {
        Self {
            expected_base_gen,
            candidate,
            migration: None,
            reverse_migration: None,
            contract: None,
            post_swap_probe: None,
            extra_recordings: Vec::new(),
        }
    }
}
