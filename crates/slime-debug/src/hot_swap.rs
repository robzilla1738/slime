//! Quiescent-point hot swap with explicit state migrators, transactional rollback,
//! and restart-plus-replay equivalence comparison.

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::{FuncId, Module};
use slime_vm::debugger::VmDebugCursor;
use slime_vm::{
    Value, Vm, VmExecSnapshot, VmFrameSnapshot, VmWaitPayloadSnapshot,
};

/// Callback signature transforming old globals `(name -> Value)` into new globals.
pub type StateMigrationFn<'a> =
    Box<dyn Fn(&BTreeMap<String, Value>, &Module) -> Result<Vec<Value>, String> + 'a>;

/// Explicit state migration policy applied when hot-swapping a running VM scene.
pub enum StateMigrator<'a> {
    /// Strict compatibility: globals match by name & type; no added globals without initializers.
    Identity,
    /// Explicit callback transforming old globals `(name -> Value)` into new globals.
    Custom(StateMigrationFn<'a>),
}

/// Outcome of a quiescent-point hot swap attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotSwapOutcome {
    /// Candidate module, migrated globals, and live/parked frames committed cleanly.
    Committed {
        /// Active generation before the swap.
        from_gen: u64,
        /// Active generation after the swap.
        to_gen: u64,
        /// Sorted names of structurally changed functions.
        changed_funcs: Vec<String>,
        /// Count of migrated global values.
        migrated_globals: usize,
        /// Count of remapped activation frames.
        migrated_frames: usize,
    },
    /// Swap was rejected; the previous module and scene state remain intact.
    RolledBack {
        /// Active generation preserved after rollback.
        kept_gen: u64,
        /// Generation number assigned to the rejected swap attempt.
        attempted_gen: u64,
        /// Human-readable reason for rejecting the swap.
        reason: String,
    },
}

/// Result of comparing a hot-swapped live scene against a clean restart + replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayParityReport {
    /// True when the migrated scene and clean restart+replay match bit-for-bit.
    pub matched: bool,
    /// Human-readable summary of any mismatch.
    pub detail: String,
}

/// Compute which functions differ structurally between `old_mod` and `new_mod`.
pub fn diff_changed_functions(old_mod: &Module, new_mod: &Module) -> (Vec<FuncId>, Vec<String>) {
    let old_by_name: BTreeMap<&str, &slime_mir::Function> = old_mod
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let new_by_name: BTreeMap<&str, &slime_mir::Function> = new_mod
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut old_ids = Vec::new();
    let mut names = BTreeSet::new();
    for nf in &new_mod.functions {
        match old_by_name.get(nf.name.as_str()) {
            Some(of) if functions_equivalent(of, nf) => {}
            Some(of) => {
                old_ids.push(of.id);
                names.insert(nf.name.clone());
            }
            None => {
                names.insert(nf.name.clone());
            }
        }
    }
    for of in &old_mod.functions {
        if !new_by_name.contains_key(of.name.as_str()) {
            old_ids.push(of.id);
            names.insert(of.name.clone());
        }
    }
    old_ids.sort_by_key(|id| id.0);
    old_ids.dedup();
    (old_ids, names.into_iter().collect())
}

fn functions_equivalent(of: &slime_mir::Function, nf: &slime_mir::Function) -> bool {
    let mut a = of.clone();
    let mut b = nf.clone();
    a.erase_source_locations();
    b.erase_source_locations();
    a.entry_block == b.entry_block
        && a.param_count == b.param_count
        && a.param_takes == b.param_takes
        && a.carried_transfer == b.carried_transfer
        && a.needs == b.needs
        && a.is_pub == b.is_pub
        && a.is_no_alloc == b.is_no_alloc
        && a.is_real_time == b.is_real_time
        && a.is_may_park == b.is_may_park
        && a.is_worker_blocking == b.is_worker_blocking
        && a.gpu_stage == b.gpu_stage
        && a.is_fast_math == b.is_fast_math
        && a.extern_c == b.extern_c
        && a.intrinsic == b.intrinsic
        && a.ret_ty == b.ret_ty
        && a.locals == b.locals
        && a.blocks == b.blocks
}

/// Validate and migrate a captured `VmExecSnapshot` from `old_mod` to `new_mod`.
///
/// Enforces:
/// 1. All active and parked frames referencing changed functions must be quiescent
///    (or have matching block, statement bounds, and local counts in `new_mod`).
/// 2. Explicit state migrator runs and produces the exact global count and compatible types.
/// 3. Optional validator checks domain invariants before committing.
/// 4. `Vm::restore_exec_snapshot(new_mod, migrated)` succeeds cleanly.
///
/// On ANY failure, returns `Err(reason)` and leaves the caller's live VM untouched.
pub fn prepare_hot_swap<'n>(
    old_vm: &Vm<'_>,
    cursor: VmDebugCursor,
    new_mod: &'n Module,
    migrator: &StateMigrator<'_>,
    validator: impl FnOnce(&[Value], &Module) -> Result<(), String>,
) -> Result<(Vm<'n>, VmExecSnapshot, Vec<String>, usize), String> {
    let old_mod = old_vm.module;
    let (changed_old_ids, changed_names) = diff_changed_functions(old_mod, new_mod);

    // Require every active or parked frame inside a changed function to be at a
    // true quiescent point (function entry `entry_block:stmt 0`, or not on stack).
    let mut blockers = Vec::new();
    let changed_id_set: BTreeSet<FuncId> = changed_old_ids.iter().copied().collect();
    for fv in old_vm.debug_frames_for_task(old_vm.debug_active_task_id()) {
        if changed_id_set.contains(&fv.func_id) {
            let entry = old_mod
                .functions
                .get(fv.func_id.index())
                .map(|f| f.entry_block);
            if Some(fv.block) != entry || fv.stmt_idx != 0 {
                blockers.push(format!(
                    "active frame #{} in `{}` is not at a quiescent point (bb{}:stmt {})",
                    fv.frame_index, fv.func_name, fv.block.0, fv.stmt_idx
                ));
            }
        }
    }
    if let Err(vm_blockers) = old_vm.debug_check_quiescent(&changed_old_ids) {
        for b in vm_blockers {
            if !b.starts_with("active frame #") {
                blockers.push(b);
            }
        }
    }
    if !blockers.is_empty() {
        return Err(format!("not at a quiescent point: {}", blockers.join("; ")));
    }

    let mut snap = old_vm.debug_capture_snapshot(cursor)?;

    // Build old name -> value map for explicit state migration.
    let mut old_globals_map = BTreeMap::new();
    for (gdef, val) in old_mod.globals.iter().zip(&snap.globals) {
        old_globals_map.insert(gdef.name.clone(), val.clone());
    }

    let new_globals = match migrator {
        StateMigrator::Identity => migrate_globals_identity(old_mod, new_mod, &old_globals_map)?,
        StateMigrator::Custom(f) => f(&old_globals_map, new_mod)?,
    };

    if new_globals.len() != new_mod.globals.len() {
        return Err(format!(
            "state migrator returned {} globals, expected {}",
            new_globals.len(),
            new_mod.globals.len()
        ));
    }
    validator(&new_globals, new_mod)?;
    snap.globals = new_globals;

    // Remap active frames by function name so inserted/reordered functions never misalign FuncIds.
    let mut old_to_new_fn: BTreeMap<FuncId, FuncId> = BTreeMap::new();
    let new_fn_by_name: BTreeMap<&str, FuncId> = new_mod
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f.id))
        .collect();
    for of in &old_mod.functions {
        if let Some(&nfid) = new_fn_by_name.get(of.name.as_str()) {
            old_to_new_fn.insert(of.id, nfid);
        }
    }
    let changed_set: BTreeSet<String> = changed_names.iter().cloned().collect();
    let migrated_frames = remap_frames(&mut snap.frames, old_mod, new_mod, &old_to_new_fn, &changed_set)?;

    // Remap and validate all FuncIds in scheduler tasks, scopes, wait payloads, and values.
    if let Some(sched) = &mut snap.scheduler {
        for (&tid, task) in &mut sched.tasks {
            if let Some(pending) = &mut task.pending_start {
                let Some(&nfid) = old_to_new_fn.get(&pending.func_id) else {
                    return Err(format!("parked task {tid} references removed function {:?}", pending.func_id));
                };
                pending.func_id = nfid;
                if let Some(oc) = pending.on_cancel {
                    pending.on_cancel = Some(
                        *old_to_new_fn
                            .get(&oc)
                            .ok_or_else(|| format!("parked task {tid} on_cancel removed"))?,
                    );
                }
                if let Some(disc) = pending.discard {
                    pending.discard = Some(
                        *old_to_new_fn
                            .get(&disc)
                            .ok_or_else(|| format!("parked task {tid} discard removed"))?,
                    );
                }
            }
            if let Some(wait) = &mut task.wait {
                match &mut wait.payload {
                    VmWaitPayloadSnapshot::LockWith { callback, .. } => {
                        *callback = *old_to_new_fn
                            .get(callback)
                            .ok_or_else(|| format!("parked task {tid} LockWith callback removed"))?;
                    }
                    VmWaitPayloadSnapshot::Slot(slot) => {
                        slot.task_fn = *old_to_new_fn
                            .get(&slot.task_fn)
                            .ok_or_else(|| format!("parked task {tid} Slot task_fn removed"))?;
                        if let Some(oc) = slot.on_cancel {
                            slot.on_cancel = Some(
                                *old_to_new_fn
                                    .get(&oc)
                                    .ok_or_else(|| format!("parked task {tid} Slot on_cancel removed"))?,
                            );
                        }
                        if let Some(disc) = slot.discard {
                            slot.discard = Some(
                                *old_to_new_fn
                                    .get(&disc)
                                    .ok_or_else(|| format!("parked task {tid} Slot discard removed"))?,
                            );
                        }
                    }
                    _ => {}
                }
            }
            if let Some(cf) = &task.saved_frames {
                if !cf.bytes.is_empty() {
                    // Compact frame FuncIds are embedded inside encoded bytes, so any FuncId shift
                    // across tasks with saved_frames (waiting or runnable) must be rejected.
                    for of in &old_mod.functions {
                        if old_to_new_fn.get(&of.id) != Some(&of.id) {
                            return Err(format!(
                                "task {tid} has compact saved_frames requiring stable FuncId for `{}`",
                                of.name
                            ));
                        }
                    }
                }
            }
        }
        for (&sid, scope) in &mut sched.scopes {
            for (_, cleanup_fn, _) in &mut scope.cleanups {
                *cleanup_fn = *old_to_new_fn
                    .get(cleanup_fn)
                    .ok_or_else(|| format!("scope {sid} cleanup function removed"))?;
            }
        }
    }
    for g in &mut snap.globals {
        remap_value_func_ids(g, &old_to_new_fn)?;
    }
    for fr in &mut snap.frames {
        for slot in fr.locals.iter_mut().flatten() {
            remap_value_func_ids(slot, &old_to_new_fn)?;
        }
    }
    for v in snap.temp_cells.values_mut() {
        remap_value_func_ids(v, &old_to_new_fn)?;
    }
    for v in snap.heap_cells.values_mut() {
        remap_value_func_ids(v, &old_to_new_fn)?;
    }
    for (_, _, opt) in snap.shared_cells.values_mut() {
        if let Some(v) = opt {
            remap_value_func_ids(v, &old_to_new_fn)?;
        }
    }

    let restored = Vm::restore_exec_snapshot(new_mod, snap.clone())?;
    Ok((restored, snap, changed_names, migrated_frames))
}

fn migrate_globals_identity(
    old_mod: &Module,
    new_mod: &Module,
    old_vals: &BTreeMap<String, Value>,
) -> Result<Vec<Value>, String> {
    let old_ty: BTreeMap<&str, &slime_mir::Type> = old_mod
        .globals
        .iter()
        .map(|g| (g.name.as_str(), &g.ty))
        .collect();
    let mut out = Vec::with_capacity(new_mod.globals.len());
    for ng in &new_mod.globals {
        match old_vals.get(&ng.name) {
            Some(prev) => {
                if old_ty.get(ng.name.as_str()) != Some(&&ng.ty) {
                    return Err(format!(
                        "incompatible global type change for `{}`: {:?} -> {:?}",
                        ng.name,
                        old_ty.get(ng.name.as_str()),
                        ng.ty
                    ));
                }
                out.push(prev.clone());
            }
            None => out.push(slime_vm::const_to_value(&ng.init)),
        }
    }
    Ok(out)
}

fn remap_frames(
    frames: &mut [VmFrameSnapshot],
    old_mod: &Module,
    new_mod: &Module,
    old_to_new_fn: &BTreeMap<FuncId, FuncId>,
    changed_names: &BTreeSet<String>,
) -> Result<usize, String> {
    let mut count = 0usize;
    for fr in frames {
        let old_fn = old_mod
            .functions
            .get(fr.func_id.index())
            .ok_or_else(|| format!("frame references unknown old func {:?}", fr.func_id))?;
        let Some(&new_fid) = old_to_new_fn.get(&fr.func_id) else {
            return Err(format!(
                "active frame function `{}` was removed by hot swap",
                old_fn.name
            ));
        };
        let new_fn = &new_mod.functions[new_fid.index()];
        if changed_names.contains(&old_fn.name) {
            if fr.block.index() >= new_fn.blocks.len()
                || fr.ret_block.index() >= new_fn.blocks.len()
                || fr.stmt_idx > new_fn.blocks[fr.block.index()].stmts.len()
            {
                return Err(format!(
                    "active frame in `{}` cannot resume at bb{}:stmt{} in new version",
                    old_fn.name, fr.block.0, fr.stmt_idx
                ));
            }
            if fr.locals.len() != new_fn.locals.len() {
                if new_fn.locals.len() >= fr.locals.len()
                    && old_fn
                        .locals
                        .iter()
                        .zip(&new_fn.locals)
                        .all(|(o, n)| o.name == n.name && o.ty == n.ty)
                {
                    fr.locals.resize(new_fn.locals.len(), None);
                } else {
                    return Err(format!(
                        "active frame in `{}` changed local layout ({} -> {} locals); unwind to quiescent point",
                        old_fn.name,
                        fr.locals.len(),
                        new_fn.locals.len()
                    ));
                }
            }
        }
        fr.func_id = new_fid;
        count += 1;
    }
    Ok(count)
}

fn remap_value_func_ids(
    val: &mut Value,
    old_to_new_fn: &BTreeMap<FuncId, FuncId>,
) -> Result<(), String> {
    match val {
        Value::Func(fid) => {
            *fid = *old_to_new_fn
                .get(fid)
                .ok_or_else(|| format!("live function value references removed {:?}", fid))?;
        }
        Value::Struct { fields, .. }
        | Value::Enum { payload: fields, .. }
        | Value::Tuple(fields)
        | Value::Array(fields) => {
            for f in fields {
                remap_value_func_ids(f, old_to_new_fn)?;
            }
        }
        Value::Table(t) => {
            for col in &mut t.columns {
                if let slime_vm::value::ColumnData::Generic(vs) = col {
                    for v in vs {
                        remap_value_func_ids(v, old_to_new_fn)?;
                    }
                }
            }
        }
        Value::Columns(c) => {
            for col in &mut c.columns {
                if let slime_vm::value::ColumnData::Generic(vs) = col {
                    for v in vs {
                        remap_value_func_ids(v, old_to_new_fn)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Compare the post-migration state/result of a hot-swapped live run against a
/// clean restart on `new_mod` replaying the same inputs.
pub fn compare_migration_with_restart_replay(
    migrated_result: &Value,
    migrated_globals: &[Value],
    replayed_result: &Value,
    replayed_globals: &[Value],
    new_mod: &Module,
) -> ReplayParityReport {
    if !migrated_result.bit_eq(replayed_result) {
        return ReplayParityReport {
            matched: false,
            detail: format!(
                "return value mismatch: migrated={} vs replay={}",
                crate::values::format_value(new_mod, migrated_result),
                crate::values::format_value(new_mod, replayed_result)
            ),
        };
    }
    if migrated_globals.len() != replayed_globals.len() {
        return ReplayParityReport {
            matched: false,
            detail: format!(
                "global count mismatch: migrated={} vs replay={}",
                migrated_globals.len(),
                replayed_globals.len()
            ),
        };
    }
    for (i, (mg, rg)) in migrated_globals.iter().zip(replayed_globals).enumerate() {
        if !mg.bit_eq(rg) {
            let name = new_mod
                .globals
                .get(i)
                .map_or("?", |g| g.name.as_str());
            return ReplayParityReport {
                matched: false,
                detail: format!(
                    "global `{name}` mismatch: migrated={} vs replay={}",
                    crate::values::format_value(new_mod, mg),
                    crate::values::format_value(new_mod, rg)
                ),
            };
        }
    }
    ReplayParityReport {
        matched: true,
        detail: format!("exact bit equality across return value and {} globals", migrated_globals.len()),
    }
}
