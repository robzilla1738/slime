//! `slime-vm` / `slime-mir` live-update adapter using W04 `SLMSNP01` snapshots
//! and strict `slime-replay::schema` transitions.

use std::sync::Arc;

use slime_mir::{Module, StructDef};
use slime_replay::request_proof::CandidateRun;
use slime_replay::request_run::RequestArchive;
use slime_replay::schema::{apply_schema_plan, validate_schema_transition};
use slime_replay::slimerun::ReplayFidelity;
use slime_replay::snapshot::{
    decode_snapshot_bin, encode_snapshot_bin, restore_vm, snapshot_vm, ProgramSnapshot,
    SnapshotHeader, TargetArch, FLAG_PORTABLE,
};
use slime_vm::{Value, Vm};

use crate::error::LiveError;
use crate::hash::sha256;
use crate::version::{
    catch_panic_result, schema_structural_sha256, LiveProgram, LiveRequest, LiveState,
    RequestOutcome, VersionMeta,
};

/// Explicit user-supplied MIR world value converter when a struct field changes type
/// or cannot be migrated by [`validate_schema_transition`].
pub type MirWorldConverter =
    Arc<dyn Fn(&Value, &StructDef, &StructDef) -> Result<Value, String> + Send + Sync>;

/// Looks up a named MIR struct definition inside `module`.
pub fn find_mir_struct<'a>(module: &'a Module, name: &str) -> Result<&'a StructDef, LiveError> {
    module
        .structs
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| LiveError::SchemaInvalid(format!("MIR struct `{name}` not found")))
}

/// Captures a live paused [`Vm`] into a validated `SLMSNP01` [`ProgramSnapshot`].
pub fn snapshot_vm_for_update(
    vm: &Vm<'_>,
    meta: &VersionMeta,
    snapshot_id: u64,
) -> Result<ProgramSnapshot, LiveError> {
    let header = SnapshotHeader {
        version: slime_replay::snapshot::SNAPSHOT_VERSION,
        flags: FLAG_PORTABLE,
        program_sha256: meta.content_sha256,
        schema_sha256: schema_structural_sha256(&meta.schema),
        source_target: format!("{}-{}", TargetArch::host().as_str(), std::env::consts::OS),
        source_arch: TargetArch::host(),
        snapshot_id,
        parent_snapshot_id: 0,
        tick: 0,
        virtual_now_ns: 0,
        step_count: 0,
        seed: 0,
        fidelity: ReplayFidelity::Exact,
        capability_epoch: meta.capability_epoch,
    };
    snapshot_vm(vm, header, false, 0, Vec::new())
        .map_err(|e| LiveError::SnapshotFailed(e.to_string()))
}

/// Round-trips a [`ProgramSnapshot`] through canonical `SLMSNP01` binary encoding.
pub fn roundtrip_slmsnp01(snap: &ProgramSnapshot) -> Result<ProgramSnapshot, LiveError> {
    let bytes = encode_snapshot_bin(snap).map_err(|e| LiveError::SnapshotFailed(e.to_string()))?;
    decode_snapshot_bin(&bytes).map_err(|e| LiveError::SnapshotFailed(e.to_string()))
}

/// Restores a live [`Vm`] from a validated `SLMSNP01` [`ProgramSnapshot`].
pub fn restore_vm_for_update<'m>(
    module: &'m Module,
    snap: &ProgramSnapshot,
) -> Result<Vm<'m>, LiveError> {
    let (vm, _, _) =
        restore_vm(module, snap).map_err(|e| LiveError::SnapshotFailed(e.to_string()))?;
    Ok(vm)
}

/// Migrates a flat MIR world `Value::Struct` strictly using `slime_replay::schema` for
/// compatible/additive/explicit-rename changes, or requires `custom_converter` for type changes.
pub fn migrate_mir_world(
    old_module: &Module,
    new_module: &Module,
    struct_name: &str,
    old_world: &Value,
    explicit_renames: &[(String, String)],
    custom_converter: Option<&MirWorldConverter>,
) -> Result<Value, LiveError> {
    let old_def = find_mir_struct(old_module, struct_name)?;
    let new_def = find_mir_struct(new_module, struct_name)?;

    if let Some(conv) = custom_converter {
        let old_cloned = old_world.clone();
        let old_def_c = old_def.clone();
        let new_def_c = new_def.clone();
        let conv = Arc::clone(conv);
        return match catch_panic_result(move || conv(&old_cloned, &old_def_c, &new_def_c)) {
            Ok(v) => Ok(v),
            Err(Ok(reason)) => Err(LiveError::MigrationFailed {
                from_gen: 0,
                to_gen: 0,
                reason,
            }),
            Err(Err(payload)) => Err(LiveError::MigrationPanicked {
                from_gen: 0,
                to_gen: 0,
                payload,
            }),
        };
    }

    let plan = validate_schema_transition(old_def, new_def, explicit_renames)
        .map_err(|e| LiveError::MigrationFailed {
            from_gen: 0,
            to_gen: 0,
            reason: e.to_string(),
        })?;
    apply_schema_plan(old_world, new_def, &plan).map_err(|e| LiveError::MigrationFailed {
        from_gen: 0,
        to_gen: 0,
        reason: e.to_string(),
    })
}

/// Callback handling a live request on a [`VmLiveProgram`]'s MIR module.
pub type VmHandleFn =
    Arc<dyn Fn(&Module, &str, &mut LiveState, &LiveRequest) -> RequestOutcome + Send + Sync>;

/// Callback replaying an offline `SLMRUN02` archive against a [`VmLiveProgram`]'s MIR module.
pub type VmProveFn =
    Arc<dyn Fn(&Module, &str, &RequestArchive) -> Result<CandidateRun, String> + Send + Sync>;

/// Adapter hosting a real compiled `slime_mir::Module` inside [`crate::LiveUpdater`].
///
/// Each request executes `handler_fn(state_i64, arg_i64) -> i64` on `slime_vm::Vm` while
/// keeping `state.vm_snapshot` synchronized as a verified `SLMSNP01` snapshot.
pub struct VmLiveProgram {
    meta: VersionMeta,
    module: Arc<Module>,
    handler_fn: String,
    state_global_idx: usize,
    prove_fn: VmProveFn,
    handle_fn: VmHandleFn,
}

impl VmLiveProgram {
    /// Builds a [`VmLiveProgram`] backed by `module` and custom request/replay bindings.
    pub fn new(
        meta: VersionMeta,
        module: Arc<Module>,
        handler_fn: impl Into<String>,
        state_global_idx: usize,
        handle_fn: VmHandleFn,
        prove_fn: VmProveFn,
    ) -> Self {
        Self {
            meta,
            module,
            handler_fn: handler_fn.into(),
            state_global_idx,
            prove_fn,
            handle_fn,
        }
    }

    /// Returns the underlying MIR module.
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Returns the global index holding scalar state for snapshot verification.
    pub fn state_global_idx(&self) -> usize {
        self.state_global_idx
    }

    /// Captures a fresh `SLMSNP01` snapshot of `module`'s initialized VM with `global_val` installed.
    pub fn capture_initial_snapshot(&self, global_val: Value, snapshot_id: u64) -> Result<ProgramSnapshot, LiveError> {
        let mut vm = Vm::new(&self.module);
        vm.write_global(slime_mir::GlobalId(self.state_global_idx as u32), global_val)
            .map_err(|e| LiveError::SnapshotFailed(e.to_string()))?;
        let snap = snapshot_vm_for_update(&vm, &self.meta, snapshot_id)?;
        roundtrip_slmsnp01(&snap)
    }

    /// Computes a deterministic SHA-256 digest of a module's name and handler metadata.
    pub fn module_digest(module: &Module, handler_fn: &str, tag: &str) -> [u8; 32] {
        let mut buf = Vec::new();
        buf.extend_from_slice(module.name.as_bytes());
        buf.push(0);
        buf.extend_from_slice(handler_fn.as_bytes());
        buf.push(0);
        buf.extend_from_slice(tag.as_bytes());
        buf.push(0);
        for f in &module.functions {
            buf.extend_from_slice(f.name.as_bytes());
            buf.push(b':');
            buf.extend_from_slice(format!("{:?}", f.ret_ty).as_bytes());
            buf.push(b';');
        }
        sha256(&buf)
    }
}

impl LiveProgram for VmLiveProgram {
    fn meta(&self) -> &VersionMeta {
        &self.meta
    }

    fn init_check(&self, state: &LiveState) -> Result<(), String> {
        if self.module.func_by_name(&self.handler_fn).is_none() {
            return Err(format!("MIR handler `{}` not found in module", self.handler_fn));
        }
        if let Some(ref snap) = state.vm_snapshot {
            let (_restored, _, _) =
                restore_vm(&self.module, snap).map_err(|e| e.to_string())?;
        } else {
            let _vm = Vm::new(&self.module);
        }
        Ok(())
    }

    fn handle(&self, state: &mut LiveState, req: &LiveRequest) -> RequestOutcome {
        (self.handle_fn)(&self.module, &self.handler_fn, state, req)
    }

    fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String> {
        (self.prove_fn)(&self.module, &self.handler_fn, archive)
    }
}
