//! Lowers type-checked Slime HIR into a verified [`slime_mir::Module`].

use std::collections::{BTreeSet, HashMap};

use slime_check::{CheckResult, FloatTy, IntTy, PointerWidth, Ty};
use slime_diagnostics::{Diagnostic, Span as SrcSpan};
use slime_hir::{
    BuiltinSym, DefId, GpuStage as HirGpuStage, HirBlock, HirCallArg, HirEnumPatPayload, HirExpr,
    HirExprKind, HirFn, HirId, HirMatchArm, HirModule, HirPattern, HirPatternKind, HirStmt,
    HirStmtKind, HirType, HirTypeKind, HirVariantKind, LocalId as HirLocalId, Resolution,
};
use slime_mir::{
    AggregateKind, BinOp, BlockId, CapabilitySet, CastKind, ConstValue, ElemTypeId, EnumDef,
    EnumId, FieldDef, FuncId, Function, GpuStage, LocalId, Module, Operand, Place, Projection,
    Rvalue, Span as MirSpan, Statement, StructDef, StructId, Terminator, TrapCode, Type, UnOp,
    VariantDef,
};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp};

use crate::BuildProfile;

#[path = "generic_structs.rs"]
mod generic_structs;
#[path = "ranges.rs"]
mod ranges;
#[path = "numeric.rs"]
mod numeric;
#[path = "temporary.rs"]
mod temporary;
#[path = "slices.rs"]
mod slices;
#[path = "collections.rs"]
mod collections;
#[path = "derive.rs"]
mod derive;
#[path = "owned.rs"]
mod owned;
#[path = "comptime.rs"]
mod comptime;
#[path = "fmt.rs"]
mod fmt;
#[path = "text.rs"]
mod text;
#[path = "vectors.rs"]
mod vectors;
#[path = "patterns.rs"]
mod patterns;
#[path = "callbacks.rs"]
mod callbacks;
#[path = "fixed_clock.rs"]
mod fixed_clock;
#[path = "matrices.rs"]
mod matrices;
#[path = "t10.rs"]
mod t10;
#[path = "t12.rs"]
mod t12;
#[path = "t13_t20_t21.rs"]
mod t13_t20_t21;
#[path = "iter.rs"]
mod iter;

/// Lowers checked Slime HIR into a [`slime_mir::Module`] under [`BuildProfile::Dev`].
pub fn lower_to_mir(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<Module, Vec<Diagnostic>> {
    lower_to_mir_with_profile(name, hir, check, BuildProfile::Dev)
}

/// Lowers checked Slime HIR into a [`slime_mir::Module`] under an explicit [`BuildProfile`].
///
/// Under [`BuildProfile::Release`], all `test` blocks are excluded and any non-test function
/// referencing development-only `Replay.*` APIs (`Tape`, `simulate`, `replay`, `load_tape`,
/// `run.*`, `branch.*`) is rejected loudly with `E0590` and its source span.
pub fn lower_to_mir_with_profile(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
) -> Result<Module, Vec<Diagnostic>> {
    lower_to_mir_reusing(name, hir, check, profile, None).map(|(module, _)| module)
}

/// Lowers checked Slime HIR into a [`slime_mir::Module`] with an explicit package root for `embed(...)`.
pub fn lower_to_mir_with_embed_root(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    embed_root: Option<std::path::PathBuf>,
) -> Result<Module, Vec<Diagnostic>> {
    lower_to_mir_reusing_inner(name, hir, check, profile, None, embed_root).map(|(module, _)| module)
}

/// Previous verified revision and definitions whose HIR contracts were reused.
/// Source equality and MIR module compatibility are checked again here.
pub struct MirReuse<'a> {
    /// Previously verified MIR for the same file and target.
    pub previous: &'a Module,
    /// HIR that produced the previous MIR.
    pub previous_hir: &'a HirModule,
    /// Complete previous source, used to require byte-identical bodies.
    pub previous_text: &'a str,
    /// Complete current source.
    pub text: &'a str,
    /// Stable definitions validated by incremental type checking.
    pub definitions: &'a BTreeSet<DefId>,
}

/// Lightweight per-function metadata from the previous HIR revision so callers
/// can move `HirModule` into incremental re-lowering without retaining a duplicate HIR.
#[derive(Clone, Debug)]
pub struct PrevFnMeta {
    /// Original definition ID in the previous HIR.
    pub def_id: DefId,
    /// Optional owner or trait name when this is a method (avoids allocating for free functions).
    pub owner_name: Option<String>,
    /// Function identifier name.
    pub name: String,
    /// Whether `owner` (not just `trait_id`) is set, affecting `mir_registered_name`.
    pub has_owner: bool,
    /// Trait name inserted between owner and method when multiple impls collide on `(owner, name)`.
    pub trait_disambig: Option<String>,
    /// Function source span in the previous buffer.
    pub span: SrcSpan,
    /// Excluded from source-registered reuse (generic template, body-less, or GPU entry).
    pub skip_reuse: bool,
}

impl PrevFnMeta {
    fn key_matches(&self, hir: &HirModule, f: &HirFn) -> bool {
        if self.name != f.name {
            return false;
        }
        let cur_owner = f
            .owner
            .or(f.trait_id)
            .and_then(|id| hir.def(id).map(|d| d.name.as_str()));
        self.owner_name.as_deref() == cur_owner
    }

    fn matches_registered_name(&self, registered: &str) -> bool {
        if self.has_owner {
            if let Some(owner) = self.owner_name.as_deref() {
                if let Some(tname) = self.trait_disambig.as_deref() {
                    return registered == format!("{owner}_{tname}_{}", self.name);
                }
                return registered.len() == owner.len() + 1 + self.name.len()
                    && registered.starts_with(owner)
                    && registered.as_bytes()[owner.len()] == b'_'
                    && registered.ends_with(&self.name);
            }
            registered.len() == 2 + self.name.len()
                && registered.starts_with("T_")
                && registered.ends_with(&self.name)
        } else {
            registered == self.name
        }
    }

    fn key_owned(&self) -> String {
        if let Some(owner) = &self.owner_name {
            format!("fn:{owner}.{}", self.name)
        } else {
            format!("fn:{}", self.name)
        }
    }

    fn registered_name_owned(&self) -> String {
        if self.has_owner {
            let owner = self.owner_name.as_deref().unwrap_or("T");
            if let Some(tname) = self.trait_disambig.as_deref() {
                format!("{owner}_{tname}_{}", self.name)
            } else {
                format!("{owner}_{}", self.name)
            }
        } else {
            self.name.clone()
        }
    }
}

/// Captures [`PrevFnMeta`] for every function in `hir` before mutating or dropping it.
pub fn snapshot_fn_meta(hir: &HirModule) -> Vec<PrevFnMeta> {
    hir.fns
        .values()
        .map(|function| {
            let owner_name = function
                .owner
                .or(function.trait_id)
                .and_then(|id| hir.def(id).map(|d| d.name.clone()));
            let trait_disambig = trait_disambig_name(hir, function).map(str::to_owned);
            PrevFnMeta {
                def_id: function.def_id,
                owner_name,
                name: function.name.clone(),
                has_owner: function.owner.is_some(),
                trait_disambig,
                span: function.span,
                skip_reuse: callbacks::is_template(function)
                    || function.body.is_none()
                    || function.attrs.gpu_stage.is_some(),
            }
        })
        .collect()
}

/// Returns true if all function semantic keys and registered MIR names are unique.
pub fn has_unique_fn_keys(hir: &HirModule) -> bool {
    let mut keys = std::collections::HashSet::with_capacity(hir.fns.len());
    let mut reg_names: std::collections::HashSet<std::borrow::Cow<'_, str>> =
        std::collections::HashSet::with_capacity(hir.fns.len());
    for f in hir.fns.values() {
        let owner_name = f
            .owner
            .or(f.trait_id)
            .and_then(|id| hir.def(id).map(|d| d.name.as_str()));
        let t_key = f.trait_id.and_then(|id| hir.def(id).map(|d| d.name.as_str()));
        if !keys.insert((owner_name, t_key, f.name.as_str())) {
            return false;
        }
        if callbacks::is_template(f) || f.body.is_none() || f.attrs.gpu_stage.is_some() {
            continue;
        }
        let reg = std::borrow::Cow::Owned(mir_registered_name(hir, f));
        if !reg_names.insert(reg) {
            return false;
        }
    }
    true
}

/// Compact `DefId -> FuncId` index for in-place `same_bindings` MIR updates.
pub struct MirFnIndex {
    def_to_func: HashMap<DefId, FuncId>,
    unique_names: bool,
    specializations: HashMap<callbacks::Specialization, FuncId>,
    synth_counter: u32,
}

/// Build a [`MirFnIndex`] matching `register_functions` order for a clean module.
pub fn build_mir_fn_index(
    hir: &HirModule,
    shader_only: &std::collections::HashSet<DefId>,
    unique_names: bool,
) -> Option<MirFnIndex> {
    if !unique_names {
        return None;
    }
    let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
    fn_ids.sort();
    let mut def_to_func = HashMap::with_capacity(fn_ids.len());
    let mut next = 0u32;
    for did in fn_ids {
        let f = &hir.fns[&did];
        if callbacks::is_template(f)
            || f.body.is_none()
            || f.attrs.gpu_stage.is_some()
            || shader_only.contains(&did)
        {
            continue;
        }
        def_to_func.insert(did, FuncId(next));
        next += 1;
    }
    Some(MirFnIndex {
        def_to_func,
        unique_names,
        specializations: HashMap::new(),
        synth_counter: 0,
    })
}

/// Outcome of [`lower_to_mir_in_place_same_bindings`].
#[allow(clippy::large_enum_variant)]
pub enum InPlaceMirOutcome {
    /// Updated module and unchanged [`FuncId`]s ready for verification.
    Updated(Module, Vec<FuncId>),
    /// Precondition failed; caller falls back with the untouched prior module.
    Fallback(Module),
}

/// In-place `same_bindings` MIR update for pure fn/test modules: re-lowers only
/// `changed_fn_ids` and shifts suffix spans without re-registering all functions.
pub fn lower_to_mir_in_place_same_bindings(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    same: MirSameBindings<'_>,
    fn_index: &MirFnIndex,
    changed_fn_ids: &[DefId],
) -> InPlaceMirOutcome {
    let MirSameBindings {
        previous,
        edit_old_range,
        byte_delta,
        ..
    } = same;
    let pure = fn_index.unique_names
        && hir.traits.is_empty()
        && hir.impls.is_empty()
        // Same-binding edits cannot change declarations. Plain renames
        // resolve to an existing struct/enum map and need no extra MIR state.
        && hir.type_aliases.values().all(|alias| {
            alias.generics.is_empty() && matches!(
                alias.target.as_ref().map(|ty| &ty.kind),
                Some(HirTypeKind::Named { res: Resolution::Def(id), args, .. })
                    if args.is_empty() && (hir.structs.contains_key(id) || hir.enums.contains_key(id))
            )
        })
        && hir.consts.is_empty()
        && hir.capabilities.is_empty()
        && hir.builtin_inherent_methods.is_empty()
        && !previous.has_linear_types()
        && previous.functions.len() >= fn_index.def_to_func.len();
    if !pure {
        return InPlaceMirOutcome::Fallback(previous);
    }
    let orig_structs = previous.structs.len();
    let orig_enums = previous.enums.len();
    let orig_table_types = previous.table_types.len();
    let orig_tables = previous.tables.len();
    let orig_globals = previous.globals.len();
    let orig_sigs = previous.func_sigs.len();
    let orig_asserts = previous.assertion_messages.len();
    let mut fids = Vec::with_capacity(changed_fn_ids.len());
    for &did in changed_fn_ids {
        let Some(hfn) = hir.fns.get(&did) else {
            return InPlaceMirOutcome::Fallback(previous);
        };
        if callbacks::is_template(hfn)
            || hfn.body.is_none()
            || hfn.attrs.gpu_stage.is_some()
            || check.shader_only.contains(&did)
        {
            return InPlaceMirOutcome::Fallback(previous);
        }
        let Some(&fid) = fn_index.def_to_func.get(&did) else {
            return InPlaceMirOutcome::Fallback(previous);
        };
        if fid.index() >= previous.functions.len()
            || fixed_clock::has_clock_variant(&previous, fn_index.def_to_func.len(), fid)
        {
            return InPlaceMirOutcome::Fallback(previous);
        }
        fids.push((did, fid));
    }

    let orig_len = previous.functions.len();
    let mut ctx = MirLowerCtx::new(name, hir, check);
    ctx.module = previous;
    ctx.module.contains_secrets = hir.has_secrets;
    ctx.external_func_map = Some(&fn_index.def_to_func);
    // Reuse cached generic specializations when neither the template nor its callbacks changed.
    if !fn_index.specializations.is_empty() {
        let changed_def_set: std::collections::HashSet<DefId> =
            changed_fn_ids.iter().copied().collect();
        let changed_fid_set: std::collections::HashSet<FuncId> =
            fids.iter().map(|&(_, fid)| fid).collect();
        let specs_safe = fn_index.specializations.iter().all(|(spec, &sfid)| {
            !changed_def_set.contains(&spec.definition)
                && sfid.index() < ctx.module.functions.len()
                && spec.callbacks.iter().all(|cb| !changed_fid_set.contains(&cb.function))
        });
        if specs_safe {
            ctx.specializations = fn_index.specializations.clone();
            ctx.synth_counter = fn_index.synth_counter;
        }
    }
    // Populate struct/enum name maps when relaxing past pure fn-only modules.
    if orig_structs > 0 || orig_enums > 0 {
        let mut sids: Vec<DefId> = hir.structs.keys().copied().collect();
        sids.retain(|did| hir.structs[did].generics.is_empty());
        sids.sort();
        if sids.len() != orig_structs {
            return InPlaceMirOutcome::Fallback(ctx.module);
        }
        for (idx, did) in sids.into_iter().enumerate() {
            let sid = StructId(idx as u32);
            if ctx.module.structs[idx].name != hir.structs[&did].name {
                return InPlaceMirOutcome::Fallback(ctx.module);
            }
            ctx.struct_map.insert(did, sid);
            let mut fmap = HashMap::new();
            for (fi, f) in ctx.module.structs[idx].fields.iter().enumerate() {
                fmap.insert(f.name.clone(), fi);
            }
            ctx.struct_fields.insert(sid, fmap);
        }
        let mut eids: Vec<DefId> = hir.enums.keys().copied().collect();
        eids.retain(|did| hir.enums[did].generics.is_empty());
        eids.sort();
        if eids.len() != orig_enums {
            return InPlaceMirOutcome::Fallback(ctx.module);
        }
        for (idx, did) in eids.into_iter().enumerate() {
            let eid = EnumId(idx as u32);
            if ctx.module.enums[idx].name != hir.enums[&did].name {
                return InPlaceMirOutcome::Fallback(ctx.module);
            }
            ctx.enum_map.insert(did, eid);
            for (vi, v) in hir.enums[&did].variants.iter().enumerate() {
                if let HirVariantKind::Struct(fs) = &v.kind {
                    let mut vmap = HashMap::new();
                    for (fi, f) in fs.iter().enumerate() {
                        vmap.insert(f.name.clone(), fi);
                    }
                    ctx.enum_variant_fields.insert((eid, vi as u32), vmap);
                }
            }
        }
    }
    let mut saved_slots: Vec<(FuncId, Function)> = Vec::with_capacity(fids.len());
    let mut changed_contract_fids: BTreeSet<FuncId> = BTreeSet::new();
    for &(did, fid) in &fids {
        let hfn = &hir.fns[&did];
        let header = ctx.build_fn_header(hir, hfn, fid);
        if !registered_function_contract_matches(&ctx.module.functions[fid.index()], &header) {
            changed_contract_fids.insert(fid);
        }
        let saved = std::mem::replace(&mut ctx.module.functions[fid.index()], header);
        saved_slots.push((fid, saved));
        if let Some(body) = &hfn.body {
            ctx.lower_fn_body(hfn, fid, body);
        }
        let broken = ctx.dynamic_clock || !ctx.diagnostics.is_empty()
            || ctx.module.functions.len() != orig_len
            || ctx.module.structs.len() != orig_structs
            || ctx.module.enums.len() != orig_enums
            || ctx.module.table_types.len() != orig_table_types
            || ctx.module.tables.len() != orig_tables
            || ctx.module.globals.len() != orig_globals
            || ctx.module.func_sigs.len() != orig_sigs
            || ctx.module.assertion_messages.len() != orig_asserts
            || (!changed_contract_fids.contains(&fid)
                && !registered_function_matches(
                    &ctx.module.functions[fid.index()],
                    &saved_slots.last().expect("pushed").1,
                ));
        if broken {
            for (rfid, prev_fn) in saved_slots.into_iter().rev() {
                ctx.module.functions[rfid.index()] = prev_fn;
            }
            ctx.module.functions.truncate(orig_len);
            return InPlaceMirOutcome::Fallback(ctx.module);
        }
    }
    let updated_fids: Vec<bool> = if !changed_contract_fids.is_empty() || byte_delta != 0 {
        let mut flags = vec![false; ctx.module.functions.len()];
        for &(_, fid) in &fids {
            flags[fid.index()] = true;
        }
        flags
    } else {
        Vec::new()
    };
    if !changed_contract_fids.is_empty() || byte_delta != 0 {
        let mut shifted_log: Vec<(usize, MirSpan, MirSpan)> = Vec::new();
        let mut failed = false;
        for idx in 0..ctx.module.functions.len() {
            if updated_fids[idx] {
                continue;
            }
            if !changed_contract_fids.is_empty()
                && ctx.module.functions[idx].references_any_func(&changed_contract_fids)
            {
                failed = true;
                break;
            }
            if byte_delta != 0 {
                let old_sp = ctx.module.functions[idx].span;
                if old_sp.start >= edit_old_range.end {
                    let s = i64::from(old_sp.start) + byte_delta;
                    let e = i64::from(old_sp.end) + byte_delta;
                    let new_sp = MirSpan::new(old_sp.file, s as u32, e as u32);
                    let ok = s >= 0
                        && e >= s
                        && e <= i64::from(u32::MAX)
                        && ctx.module.functions[idx].relocate_source_spans_in_place(old_sp, new_sp);
                    if !ok {
                        failed = true;
                        break;
                    }
                    shifted_log.push((idx, old_sp, new_sp));
                }
            }
        }
        if failed {
            for (sidx, prev_sp, cur_sp) in shifted_log.into_iter().rev() {
                let _ = ctx.module.functions[sidx].relocate_source_spans_in_place(cur_sp, prev_sp);
            }
            for (rfid, prev_fn) in saved_slots.into_iter().rev() {
                ctx.module.functions[rfid.index()] = prev_fn;
            }
            ctx.module.functions.truncate(orig_len);
            return InPlaceMirOutcome::Fallback(ctx.module);
        }
    }
    let reused: Vec<FuncId> = (0..fn_index.def_to_func.len())
        .filter(|&i| !updated_fids.get(i).copied().unwrap_or_else(|| fids.iter().any(|&(_, fid)| fid.index() == i)))
        .map(|i| FuncId(i as u32))
        .collect();
    InPlaceMirOutcome::Updated(ctx.module, reused)
}

/// Owned reuse descriptor for `same_bindings` edits, avoiding per-function
/// `PrevFnMeta` string cloning and full-text source comparisons outside `edit_old_range`.
pub struct MirSameBindings<'a> {
    /// Previously verified MIR module moved out of the caller's cache.
    pub previous: Module,
    /// Stable definitions validated by incremental type checking.
    pub definitions: &'a BTreeSet<DefId>,
    /// Byte span in the previous source covering replaced items (proven unchanged outside).
    pub edit_old_range: std::ops::Range<u32>,
    /// Byte shift applied to suffix items past `edit_old_range.end`.
    pub byte_delta: i64,
    /// True when the prior revision had unique function keys and registered MIR names.
    pub unique_names: bool,
}

/// Lower a `same_bindings` development revision, moving verified unchanged
/// `Function` bodies directly out of `same.previous` without cloning `PrevFnMeta`.
pub fn lower_to_mir_reusing_same_bindings(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    same: MirSameBindings<'_>,
) -> Result<(Module, Vec<FuncId>), Vec<Diagnostic>> {
    lower_to_mir_reusing_same_bindings_indexed(name, hir, check, profile, same, None)
}

/// Variant of [`lower_to_mir_reusing_same_bindings`] that records the resulting
/// generic specialization cache in `fn_index` for subsequent in-place updates.
pub fn lower_to_mir_reusing_same_bindings_indexed(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    mut same: MirSameBindings<'_>,
    fn_index: Option<&mut MirFnIndex>,
) -> Result<(Module, Vec<FuncId>), Vec<Diagnostic>> {
    let mut ctx = MirLowerCtx::new(name, hir, check);
    ctx.profile = profile;
    if profile == BuildProfile::Release {
        return lower_to_mir_reusing_owned(name, hir, check, profile, None);
    }
    ctx.register_types();
    ctx.register_functions();
    let mut reused = Vec::new();
    let reg_len = ctx.module.functions.len();
    let can_reuse = same.unique_names
        && same.previous.functions.len() >= reg_len
        && registered_contracts_match(&ctx.module, &same.previous);
    if can_reuse {
        let trailing_tests_only = same
            .previous
            .functions
            .iter()
            .skip(reg_len)
            .all(|f| f.name.starts_with("__test_"));
        let allowed: Vec<bool> = ctx
            .module
            .functions
            .iter()
            .zip(&same.previous.functions)
            .map(|(cur, prev)| {
                cur.id == prev.id
                    && cur.name == prev.name
                    && registered_function_contract_matches(prev, cur)
            })
            .collect();
        let all_allowed = trailing_tests_only && allowed.iter().all(|&ok| ok);
        ctx.lower_all_bodies_same_bindings(&mut same, &allowed, all_allowed, &mut reused);
    } else {
        ctx.lower_all_bodies(None, &mut reused);
    }
    if profile == BuildProfile::Dev {
        ctx.lower_tests();
    }
    ctx.finish_clock_callbacks();
    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }
    if let Some(idx) = fn_index {
        idx.specializations = std::mem::take(&mut ctx.specializations);
        idx.synth_counter = ctx.synth_counter;
    }
    Ok((ctx.module, reused))
}

/// Owned counterpart of [`MirReuse`] moving unchanged `Function` bodies in place
/// without cloning the previous MIR module or retaining the previous HIR.
pub struct MirReuseOwned<'a> {
    /// Previously verified MIR module moved out of the caller's cache.
    pub previous: Module,
    /// Metadata captured from the previous HIR before incremental re-lowering.
    pub previous_fns: &'a [PrevFnMeta],
    /// Complete previous source text.
    pub previous_text: &'a str,
    /// Complete current source text.
    pub text: &'a str,
    /// Stable definitions validated by incremental type checking.
    pub definitions: &'a BTreeSet<DefId>,
}

/// Lower a development revision, moving verified byte-identical `Function` bodies
/// out of `reuse.previous` and relocating their spans in place.
pub fn lower_to_mir_reusing_owned(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    reuse: Option<MirReuseOwned<'_>>,
) -> Result<(Module, Vec<FuncId>), Vec<Diagnostic>> {
    let mut ctx = MirLowerCtx::new(name, hir, check);
    ctx.profile = profile;
    if profile == BuildProfile::Release {
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = &hir.fns[&did];
            if f.body.as_ref().is_some_and(block_uses_host_replay) {
                ctx.diagnostics.push(
                    Diagnostic::error(format!(
                        "development-only `Replay` API used in `{}` is forbidden in `--release` builds",
                        f.name
                    ))
                    .with_code("E0590")
                    .with_primary(f.span, "remove or guard dev-only replay call for release"),
                );
            }
        }
        if !ctx.diagnostics.is_empty() {
            return Err(ctx.diagnostics);
        }
    }
    ctx.register_types();
    ctx.register_functions();
    let mut reused = Vec::new();
    if let Some(mut old) = reuse {
        let ids = registered_contracts_match(&ctx.module, &old.previous)
            .then(|| registered_function_ids_meta(&ctx.module, &old.previous, hir, old.previous_fns))
            .flatten();
        ctx.lower_all_bodies_owned(ids.as_ref().map(|ids| (&mut old, ids)), &mut reused);
    } else {
        ctx.lower_all_bodies(None, &mut reused);
    }
    if profile == BuildProfile::Dev {
        ctx.lower_tests();
    }
    ctx.finish_clock_callbacks();
    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }
    Ok((ctx.module, reused))
}

fn registered_function_ids_meta(
    registered: &Module,
    previous: &Module,
    hir: &HirModule,
    previous_fns: &[PrevFnMeta],
) -> Option<MirFunctionIdsMeta> {
    let reg_len = registered.functions.len();
    let trailing_tests_only = previous.functions.len() >= reg_len
        && previous
            .functions
            .iter()
            .skip(reg_len)
            .all(|f| f.name.starts_with("__test_"));

    // Fast path: 1-to-1 same declaration order and names (covers body, sig,
    // constraint, effect, and trivia edits without allocating per-fn maps).
    if trailing_tests_only
        && previous_fns.len() == hir.fns.len()
        && registered
            .functions
            .iter()
            .zip(&previous.functions)
            .all(|(cur, prev)| {
                cur.id == prev.id
                    && cur.name == prev.name
                    && registered_function_contract_matches(prev, cur)
            })
    {
        let mut by_def: HashMap<DefId, &PrevFnMeta> = HashMap::with_capacity(previous_fns.len());
        let mut dup_check = std::collections::HashSet::with_capacity(previous_fns.len());
        let mut ok = true;
        for meta in previous_fns {
            if !dup_check.insert((meta.owner_name.as_deref(), meta.name.as_str()))
                || by_def.insert(meta.def_id, meta).is_some()
            {
                ok = false;
                break;
            }
        }
        if ok {
            let mut old_spans = vec![SrcSpan::DUMMY; reg_len];
            let mut cur_id = 0usize;
            let mut sorted_ids: Vec<DefId> = hir.fns.keys().copied().collect();
            sorted_ids.sort_by_key(|d| d.0);
            for did in sorted_ids {
                let f = &hir.fns[&did];
                if callbacks::is_template(f) || f.body.is_none() || f.attrs.gpu_stage.is_some() {
                    continue;
                }
                let Some(&meta) = by_def.get(&did) else {
                    ok = false;
                    break;
                };
                if meta.skip_reuse || !meta.key_matches(hir, f) {
                    ok = false;
                    break;
                }
                if cur_id >= reg_len
                    || !meta.matches_registered_name(&registered.functions[cur_id].name)
                {
                    ok = false;
                    break;
                }
                let old_span = meta.span;
                if previous.functions[cur_id].span
                    != MirSpan::new(old_span.file.0, old_span.start, old_span.end)
                {
                    ok = false;
                    break;
                }
                old_spans[cur_id] = old_span;
                cur_id += 1;
            }
            if ok && cur_id == reg_len {
                // Verify uniqueness of registered names.
                let mut seen = std::collections::HashSet::with_capacity(reg_len);
                if registered
                    .functions
                    .iter()
                    .all(|f| seen.insert(f.name.as_str()))
                {
                    return Some(MirFunctionIdsMeta::Identity { old_spans });
                }
            }
        }
    }

    let mut source_names: HashMap<String, (String, SrcSpan)> =
        HashMap::with_capacity(previous_fns.len());
    let mut old_keys = std::collections::HashSet::with_capacity(previous_fns.len());
    for meta in previous_fns {
        let key = meta.key_owned();
        if !old_keys.insert(key.clone()) {
            return None;
        }
        if meta.skip_reuse {
            continue;
        }
        if source_names
            .insert(meta.registered_name_owned(), (key, meta.span))
            .is_some()
        {
            return None;
        }
    }
    let mut current_names = HashMap::with_capacity(hir.fns.len());
    for function in hir.fns.values() {
        if callbacks::is_template(function) || function.body.is_none() || function.attrs.gpu_stage.is_some() {
            continue;
        }
        if current_names.insert(mir_registered_name(hir, function), fn_key_for_mir(hir, function)).is_some() {
            return None;
        }
    }
    let mut old_by_name = HashMap::with_capacity(previous.functions.len());
    for function in &previous.functions {
        if old_by_name.insert(function.name.as_str(), function).is_some() {
            return None;
        }
    }
    let mut new_names = std::collections::HashSet::with_capacity(reg_len);
    let mut old_to_new = HashMap::with_capacity(reg_len);
    let mut old_by_new = HashMap::with_capacity(reg_len);
    let mut old_spans = vec![SrcSpan::DUMMY; previous.functions.len()];
    for function in &registered.functions {
        if !new_names.insert(function.name.as_str()) {
            return None;
        }
        let Some((old_key, old_span)) = source_names.get(&function.name) else {
            continue;
        };
        if current_names.get(&function.name) != Some(old_key) {
            continue;
        }
        let Some(old_function) = old_by_name.get(function.name.as_str()) else {
            continue;
        };
        if old_function.span != MirSpan::new(old_span.file.0, old_span.start, old_span.end) {
            continue;
        }
        if !registered_function_contract_matches(old_function, function) {
            continue;
        }
        old_spans[old_function.id.index()] = *old_span;
        old_to_new.insert(old_function.id, function.id);
        old_by_new.insert(function.id, old_function.id);
    }
    Some(MirFunctionIdsMeta::Mapped {
        old_to_new,
        old_by_new,
        old_spans,
    })
}

enum MirFunctionIdsMeta {
    Identity {
        old_spans: Vec<SrcSpan>,
    },
    Mapped {
        old_to_new: HashMap<FuncId, FuncId>,
        old_by_new: HashMap<FuncId, FuncId>,
        old_spans: Vec<SrcSpan>,
    },
}

/// Lower a development revision while preserving verified, byte-identical
/// function bodies. Returns the IDs whose prior ownership checks remain valid.
pub fn lower_to_mir_reusing(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    reuse: Option<&MirReuse<'_>>,
) -> Result<(Module, Vec<FuncId>), Vec<Diagnostic>> {
    lower_to_mir_reusing_inner(name, hir, check, profile, reuse, None)
}

fn lower_to_mir_reusing_inner(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    reuse: Option<&MirReuse<'_>>,
    embed_root: Option<std::path::PathBuf>,
) -> Result<(Module, Vec<FuncId>), Vec<Diagnostic>> {
    let mut ctx = MirLowerCtx::new(name, hir, check);
    ctx.profile = profile;
    ctx.embed_root = embed_root;
    if profile == BuildProfile::Release {
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = &hir.fns[&did];
            if f.body.as_ref().is_some_and(block_uses_host_replay) {
                ctx.diagnostics.push(
                    Diagnostic::error(format!(
                        "development-only `Replay` API used in `{}` is forbidden in `--release` builds",
                        f.name
                    ))
                    .with_code("E0590")
                    .with_primary(f.span, "remove or guard dev-only replay call for release"),
                );
            }
        }
        if !ctx.diagnostics.is_empty() {
            return Err(ctx.diagnostics);
        }
    }
    ctx.register_types();
    ctx.register_functions();
    let mut reused = Vec::new();
    let reuse = reuse.filter(|old| registered_contracts_match(&ctx.module, old.previous));
    let function_ids = reuse.and_then(|old| registered_function_ids(&ctx.module, old.previous, hir, old.previous_hir));
    ctx.lower_all_bodies(reuse.zip(function_ids.as_ref()), &mut reused);
    if profile == BuildProfile::Dev {
        ctx.lower_tests();
    }
    ctx.finish_clock_callbacks();
    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }
    Ok((ctx.module, reused))
}

fn registered_contracts_match(registered: &Module, previous: &Module) -> bool {
    previous.name == registered.name
        && previous.structs.len() == registered.structs.len()
        && previous.enums.len() == registered.enums.len()
        && previous.table_types == registered.table_types
        && previous.tables == registered.tables
        && previous.func_sigs == registered.func_sigs
        && previous.adapted_slice_elements == registered.adapted_slice_elements
        && previous.narrow_fields == registered.narrow_fields
        && previous.linear_structs == registered.linear_structs
        && previous.view_structs == registered.view_structs
        && previous.owned_structs == registered.owned_structs
        && previous.linear_enums == registered.linear_enums
        && previous.world_type == registered.world_type
        && previous.budget_binary_kb == registered.budget_binary_kb
        && previous.budget_frame_ms == registered.budget_frame_ms
        && previous.structs.iter().zip(&registered.structs).all(|(a, b)| {
            a.id == b.id && a.name == b.name && a.is_copy == b.is_copy
                && a.is_world == b.is_world && a.fields.len() == b.fields.len()
                && a.fields.iter().zip(&b.fields).all(|(x, y)| {
                    x.name == y.name && x.ty == y.ty && x.default_value == y.default_value
                })
        })
        && previous.enums.iter().zip(&registered.enums).all(|(a, b)| {
            a.id == b.id && a.name == b.name && a.is_copy == b.is_copy
                && a.variants.len() == b.variants.len()
                && a.variants.iter().zip(&b.variants).all(|(x, y)| {
                    x.name == y.name && x.payload == y.payload
                })
        })
        && previous.globals.len() == registered.globals.len()
        && previous.globals.iter().zip(&registered.globals).all(|(a, b)| {
            a.id == b.id && a.name == b.name && a.ty == b.ty && a.init == b.init
                && a.is_param == b.is_param && a.is_mut == b.is_mut
        })
}

fn trait_disambig_name<'a>(hir: &'a HirModule, function: &HirFn) -> Option<&'a str> {
    let owner = function.owner?;
    let tid = function.trait_id?;
    let collides = hir
        .all_trait_impl_methods
        .get(&(owner, function.name.clone()))
        .is_some_and(|cands| cands.len() > 1)
        || hir
            .inherent_methods
            .contains_key(&(owner, function.name.clone()));
    collides.then(|| hir.def(tid).map(|d| d.name.as_str()).unwrap_or("Trait"))
}

fn mir_registered_name(hir: &HirModule, function: &HirFn) -> String {
    if let Some(owner) = function.owner {
        let name = hir.def(owner).map(|def| def.name.as_str()).unwrap_or("T");
        if let Some(tname) = trait_disambig_name(hir, function) {
            let same_trait = function.trait_id.is_some_and(|tid| {
                hir.all_trait_impl_methods
                    .get(&(owner, function.name.clone()))
                    .is_some_and(|cands| cands.iter().filter(|c| c.trait_id == tid).count() > 1)
            });
            if same_trait {
                format!("{name}_{tname}_{}_{}", function.name, function.def_id.0)
            } else {
                format!("{name}_{tname}_{}", function.name)
            }
        } else {
            format!("{name}_{}", function.name)
        }
    } else if let Some(sym) = function.builtin_owner {
        format!("__builtin_{sym:?}_{}", function.name)
    } else {
        function.name.clone()
    }
}

fn fn_key_for_mir(hir: &HirModule, function: &HirFn) -> String {
    if let Some(owner) = function.owner.or(function.trait_id) {
        let name = hir.def(owner).map(|def| def.name.as_str()).unwrap_or("?");
        format!("fn:{name}.{}", function.name)
    } else if let Some(sym) = function.builtin_owner {
        format!("fn:builtin.{sym:?}.{}", function.name)
    } else {
        format!("fn:{}", function.name)
    }
}

/// Only source-registered functions participate in the mapping. Generated
/// specializations and tests have no target; bodies referring to them lower
/// afresh instead of inheriting a stale callback or call target.
struct MirFunctionIds<'a> {
    old_to_new: HashMap<FuncId, FuncId>,
    old_by_new: HashMap<FuncId, FuncId>,
    old_hir: HashMap<String, &'a HirFn>,
}

fn registered_function_ids<'a>(
    registered: &Module,
    previous: &Module,
    hir: &HirModule,
    previous_hir: &'a HirModule,
) -> Option<MirFunctionIds<'a>> {
    let mut source_names = HashMap::new();
    let mut old_hir = HashMap::new();
    for function in previous_hir.fns.values() {
        if old_hir.insert(fn_key_for_mir(previous_hir, function), function).is_some() {
            return None;
        }
        if callbacks::is_template(function) || function.body.is_none() || function.attrs.gpu_stage.is_some() {
            continue;
        }
        if source_names.insert(mir_registered_name(previous_hir, function),
            (fn_key_for_mir(previous_hir, function), function)).is_some() {
            return None;
        }
    }
    let mut current_names = HashMap::new();
    for function in hir.fns.values() {
        if callbacks::is_template(function) || function.body.is_none() || function.attrs.gpu_stage.is_some() {
            continue;
        }
        if current_names.insert(mir_registered_name(hir, function), fn_key_for_mir(hir, function)).is_some() {
            return None;
        }
    }
    let mut old_by_name = HashMap::new();
    for function in &previous.functions {
        if old_by_name.insert(function.name.as_str(), function).is_some() {
            return None;
        }
    }
    let mut new_names = std::collections::HashSet::new();
    let mut old_to_new = HashMap::new();
    let mut old_by_new = HashMap::new();
    for function in &registered.functions {
        if !new_names.insert(function.name.as_str()) {
            return None;
        }
        let Some((old_key, old_hir)) = source_names.get(&function.name) else { continue };
        if current_names.get(&function.name) != Some(old_key) {
            continue;
        }
        let Some(old_function) = old_by_name.get(function.name.as_str()) else { continue };
        if old_function.span != MirSpan::new(old_hir.span.file.0, old_hir.span.start, old_hir.span.end) {
            continue;
        }
        // A callee's effective MIR contract can change without a source
        // signature change (for example, a Replay call adds an implicit need).
        // Do not map that target: any retained caller referring to it must be
        // lowered and verified against the current contract.
        if !registered_function_contract_matches(old_function, function) {
            continue;
        }
        old_to_new.insert(old_function.id, function.id);
        old_by_new.insert(function.id, old_function.id);
    }
    Some(MirFunctionIds { old_to_new, old_by_new, old_hir })
}

fn registered_function_matches(previous: &Function, registered: &Function) -> bool {
    previous.id == registered.id && registered_function_contract_matches(previous, registered)
}

fn registered_function_contract_matches(previous: &Function, registered: &Function) -> bool {
    previous.name == registered.name
        && previous.is_pub == registered.is_pub
        && previous.is_no_alloc == registered.is_no_alloc
        && previous.gpu_stage == registered.gpu_stage
        && previous.is_world_ctor == registered.is_world_ctor
        && previous.is_step == registered.is_step
        && previous.is_render == registered.is_render
        && previous.needs == registered.needs
        && previous.param_count == registered.param_count
        && previous.narrow_views == registered.narrow_views
        && previous.ret_ty == registered.ret_ty
        && previous.gpu_io == registered.gpu_io
        && previous.return_loan_shared_mask == registered.return_loan_shared_mask
        && previous.return_loan_mut_mask == registered.return_loan_mut_mask
        && previous.param_locals().iter().zip(registered.param_locals()).all(|(a, b)| {
            a.id == b.id && a.is_temporary == b.is_temporary && a.name == b.name
                && a.ty == b.ty && a.mutable == b.mutable
        })
}

struct MirLowerCtx<'a> {
    hir: &'a HirModule,
    check: &'a CheckResult,
    module: Module,
    struct_instances: HashMap<(DefId, Vec<Ty>), StructId>,
    struct_map: HashMap<DefId, StructId>,
    struct_fields: HashMap<StructId, HashMap<String, usize>>,
    enum_map: HashMap<DefId, EnumId>,
    enum_instances: HashMap<(DefId, Vec<Ty>), EnumId>,
    enum_variant_fields: HashMap<(EnumId, u32), HashMap<String, usize>>,
    option_enums: HashMap<Type, EnumId>,
    chan_enums: HashMap<(u8, Type), EnumId>,
    result_enums: HashMap<(Type, Type), EnumId>,
    table_types: HashMap<Type, (ElemTypeId, slime_mir::TableId)>,
    buffer_types: collections::BufferTypes,
    span_structs: HashMap<String, StructId>,
    owned_structs: HashMap<Type, StructId>,
    func_map: HashMap<DefId, FuncId>,
    external_func_map: Option<&'a HashMap<DefId, FuncId>>,
    specializations: HashMap<callbacks::Specialization, FuncId>,
    specialization_time: std::time::Duration,
    dynamic_clock: bool,
    type_args: Vec<Ty>,
    active_defaults: Vec<(DefId, usize)>,
    diagnostics: Vec<Diagnostic>,
    synth_counter: u32,
    profile: BuildProfile,
    comptime_bindings: HashMap<slime_hir::LocalId, comptime::ComptimeValue>,
    comptime_fuel_used: usize,
    t10: t10::T10State,
    t12: t12::T12State,
    math_stubs: HashMap<(BuiltinSym, bool, bool), FuncId>,
    extern_call_stubs: HashMap<(slime_mir::ExternFnId, Vec<slime_mir::ExternArgMode>), FuncId>,
    embed_root: Option<std::path::PathBuf>,
    in_std_fn: bool,
}

impl<'a> MirLowerCtx<'a> {
    fn new(name: &str, hir: &'a HirModule, check: &'a CheckResult) -> Self {
        let mut module = Module::new(name);
        module.contains_secrets = hir.has_secrets;
        for b in &hir.attrs.budgets {
            match b.metric.as_str() {
                "binary_kb" => module.budget_binary_kb = Some(b.limit.round() as u32),
                "frame_ms" => module.budget_frame_ms = Some(b.limit as f32),
                _ => {}
            }
        }
        Self {
            hir,
            check,
            module,
            struct_map: HashMap::new(),
            struct_instances: HashMap::new(),
            struct_fields: HashMap::new(),
            enum_map: HashMap::new(),
            enum_instances: HashMap::new(),
            enum_variant_fields: HashMap::new(),
            option_enums: HashMap::new(),
            chan_enums: HashMap::new(),
            result_enums: HashMap::new(),
            table_types: HashMap::new(),
            buffer_types: HashMap::new(),
            span_structs: HashMap::new(),
            owned_structs: HashMap::new(),
            func_map: HashMap::new(),
            external_func_map: None,
            specializations: HashMap::new(),
            specialization_time: std::time::Duration::ZERO,
            dynamic_clock: false,
            type_args: Vec::new(),
            active_defaults: Vec::new(),
            diagnostics: Vec::new(),
            synth_counter: 0,
            profile: BuildProfile::Dev,
            comptime_bindings: HashMap::new(),
            comptime_fuel_used: 0,
            t10: t10::T10State::default(),
            t12: t12::T12State::default(),
            math_stubs: HashMap::new(),
            extern_call_stubs: HashMap::new(),
            embed_root: None,
            in_std_fn: false,
        }
    }

    fn mir_span(s: SrcSpan) -> MirSpan {
        MirSpan::new(s.file.0, s.start, s.end)
    }

    fn register_types(&mut self) {
        let mut struct_ids: Vec<DefId> = self.hir.structs.keys().copied().collect();
        struct_ids.retain(|did| self.hir.structs[did].generics.is_empty());
        struct_ids.sort();
        for did in &struct_ids {
            let s = &self.hir.structs[did];
            let sid = self.module.add_struct(StructDef {
                id: StructId(0),
                name: s.name.clone(),
                fields: Vec::new(),
                is_copy: s.attrs.is_copy || s.attrs.is_params,
                is_world: s.attrs.is_world,
                span: Self::mir_span(s.span),
            });
            self.struct_map.insert(*did, sid);
            if s.attrs.is_linear {
                self.module.linear_structs.insert(sid);
            }
            if s.is_view {
                self.module.view_structs.insert(sid);
            }
            if s.attrs.is_world && self.module.world_type.is_none() {
                self.module.world_type = Some(sid);
            }
        }

        let mut enum_ids: Vec<DefId> = self.hir.enums.keys().copied().collect();
        enum_ids.retain(|did| self.hir.enums[did].generics.is_empty());
        enum_ids.sort();
        for did in &enum_ids {
            let e = &self.hir.enums[did];
            let eid = self.module.add_enum(EnumDef {
                id: EnumId(0),
                name: e.name.clone(),
                variants: Vec::new(),
                is_copy: e.attrs.is_copy,
                span: Self::mir_span(e.span),
            });
            self.enum_map.insert(*did, eid);
            if e.attrs.is_linear {
                self.module.linear_enums.insert(eid);
            }
        }

        // Fill struct fields now that all StructId/EnumId slots exist.
        for did in &struct_ids {
            let s = self.hir.structs[did].clone();
            let sid = self.struct_map[did];
            let mut fields = Vec::new();
            let mut fmap = HashMap::new();
            for (idx, f) in s.fields.iter().enumerate() {
                let fty = self.lower_hir_type(&f.ty);
                if let Some(bits) = self.storage_bits(&f.ty) {
                    self.module.narrow_fields.insert((sid, idx), bits);
                }
                fmap.insert(f.name.clone(), idx);
                fields.push(FieldDef {
                    name: f.name.clone(),
                    ty: fty,
                    span: Self::mir_span(f.span),
                    default_value: f.default.as_ref().and_then(|e| self.eval_const_value(e)),
                });
            }
            self.struct_fields.insert(sid, fmap);
            self.module.structs[sid.index()].fields = fields;
        }

        for did in enum_ids {
            self.fill_enum(did, self.enum_map[&did], &[]);
        }
    }

    fn enum_for_expr(&mut self, id: HirId) -> Option<EnumId> {
        let Ty::Named(did, args) = self.check.expr_types.get(&id)? else { return None };
        self.enum_instance(*did, args)
    }

    pub(super) fn ensure_chan_enum(&mut self, kind: u8, inner: Type) -> EnumId {
        let key = (kind, inner.clone());
        if let Some(&id) = self.chan_enums.get(&key) {
            return id;
        }
        let inner_copy = self.module.is_type_copy(&inner);
        let (name, variants, is_copy) = match kind {
            0 => (
                format!("RecvState_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Item".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                    VariantDef { name: "Empty".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            1 => (
                format!("SendOwnedResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Ok".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Full".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            2 => (
                format!("RecvWaitResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Item".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "TimedOut".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Cancelled".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            3 => (
                format!("SendWaitResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Ok".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "TimedOut".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "Cancelled".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            _ => {
                let usize_ty = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
                let (ready_etid, _) = self.buffer_for_elem(usize_ty);
                (
                    format!("WaitEvent_{}", short_ty_name(&inner)),
                    vec![
                        VariantDef { name: "Visitor".to_owned(), payload: vec![Type::U64], span: MirSpan::synthetic() },
                        VariantDef { name: "Ready".to_owned(), payload: vec![Type::Table(ready_etid)], span: MirSpan::synthetic() },
                        VariantDef { name: "Message".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                        VariantDef { name: "TimeUp".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    ],
                    false,
                )
            }
        };
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name,
            variants,
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.chan_enums.insert(key, id);
        id
    }

    fn ensure_option_enum(&mut self, inner: Type) -> EnumId {
        if let Some(&id) = self.option_enums.get(&inner) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&inner);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Option_{}", short_ty_name(&inner)),
            variants: vec![
                VariantDef {
                    name: "None".to_owned(),
                    payload: Vec::new(),
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Some".to_owned(),
                    payload: vec![inner.clone()],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.option_enums.insert(inner, id);
        id
    }

    fn ensure_result_enum(&mut self, ok: Type, err: Type) -> EnumId {
        let key = (ok.clone(), err.clone());
        if let Some(&id) = self.result_enums.get(&key) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&ok) && self.module.is_type_copy(&err);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Result_{}_{}", short_ty_name(&ok), short_ty_name(&err)),
            variants: vec![
                VariantDef {
                    name: "Ok".to_owned(),
                    payload: vec![ok],
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Err".to_owned(),
                    payload: vec![err],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.result_enums.insert(key, id);
        id
    }

    fn column_field_indices(&self, elem: &Type, names: &[String]) -> Vec<u32> {
        let cols = self.module.soa_columns_for(elem);
        names
            .iter()
            .filter_map(|name| cols.iter().position(|(n, _)| n == name).map(|i| i as u32))
            .collect()
    }

    fn column_field_ty(&self, elem_type: ElemTypeId, field_idx: u32) -> Type {
        let elem = &self.module.table_types[elem_type.index()].elem_ty;
        self.module
            .soa_columns_for(elem)
            .get(field_idx as usize)
            .map(|(_, ty)| ty.clone())
            .unwrap_or(Type::Unit)
    }

    fn columns_elem_ty(&self, func: &Function, columns: &Place) -> Type {
        match self.place_ty(func, columns) {
            Type::Columns(etid) => self.module.table_types[etid.index()].elem_ty.clone(),
            _ => Type::Unit,
        }
    }

    fn coerce_u32_index(&self, bc: &mut BodyCtx, raw: Operand, span: MirSpan) -> Operand {
        match self.operand_ty(&bc.func, &raw) {
            Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, raw, Type::U32, span),
            Type::U64 => emit_cast(bc, CastKind::U64ToU32Checked, raw, Type::U32, span),
            _ => raw,
        }
    }

    fn lower_columns_project(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        args: &[HirCallArg],
        mutable: bool,
        span: MirSpan,
    ) -> Operand {
        let Some(place) = self.place_for_access(bc, base, mutable) else {
            return Operand::Const(ConstValue::Unit);
        };
        let Type::Columns(etid) = self.place_ty(&bc.func, &place) else {
            return Operand::Const(ConstValue::Unit);
        };
        let elem = self.module.table_types[etid.index()].elem_ty.clone();
        let names: Vec<String> = args
            .iter()
            .filter_map(|a| match &a.value.kind {
                HirExprKind::Path { segments, .. } if segments.len() == 1 => {
                    Some(segments[0].clone())
                }
                _ => None,
            })
            .collect();
        let fields = self.column_field_indices(&elem, &names);
        let view_ty = Type::ColumnsView {
            mutable,
            elem_type: etid,
            fields: fields.clone(),
        };
        let tmp = bc.new_temp(view_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::ColumnsProject {
                columns: place,
                fields,
                mutable,
            },
            span,
        });
        if mutable {
            Operand::Move(Place::local(tmp))
        } else {
            Operand::Copy(Place::local(tmp))
        }
    }

    fn ensure_table_type(&mut self, elem: Type) -> (ElemTypeId, slime_mir::TableId) {
        if let Some(&pair) = self.table_types.get(&elem) {
            return pair;
        }
        let name = short_ty_name(&elem);
        let etid = self.module.add_table_type(name.clone(), elem.clone());
        let tid = self.module.add_table(name, etid);
        self.table_types.insert(elem, (etid, tid));
        (etid, tid)
    }

    fn view_bits(&self, ty: &HirType) -> Option<u32> {
        match &ty.kind {
            HirTypeKind::Slice(elem) | HirTypeKind::Array { elem, .. } => self.lower_scalar_bits(elem),
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::Str), .. } => Some(8),
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.view_bits(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => None,
        }
    }

    fn storage_bits(&self, ty: &HirType) -> Option<u32> {
        match &ty.kind {
            HirTypeKind::Array { elem, .. } => self.lower_scalar_bits(elem),
            _ => self.lower_scalar_bits(ty),
        }
    }

    fn lower_scalar_bits(&self, ty: &HirType) -> Option<u32> {
        match &ty.kind {
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::U8 | BuiltinSym::I8), .. } => Some(8),
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::U16 | BuiltinSym::I16), .. } => Some(16),
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.storage_bits(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => None,
        }
    }

    fn lower_hir_type(&mut self, hty: &HirType) -> Type {
        match &hty.kind {
            HirTypeKind::Named { res, args, .. } => match res {
                Resolution::Builtin(b) => match b {
                    BuiltinSym::Bool => Type::Bool,
                    BuiltinSym::Char => Type::U32,
                    BuiltinSym::Str => text_type(),
                    BuiltinSym::Isize if self.check.pointer_width == PointerWidth::W64 => Type::I64,
                    BuiltinSym::Usize if self.check.pointer_width == PointerWidth::W64 => Type::U64,
                    BuiltinSym::I8 | BuiltinSym::I16 | BuiltinSym::I32 | BuiltinSym::Isize => Type::I32,
                    BuiltinSym::I64 => Type::I64,
                    BuiltinSym::U8 | BuiltinSym::U16 | BuiltinSym::U32 | BuiltinSym::Usize => Type::U32,
                    BuiltinSym::U64 => Type::U64,
                    BuiltinSym::F32 => Type::F32,
                    BuiltinSym::F64 => Type::F64,
                    BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u
                    | BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u
                    | BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => {
                        self.lower_checked_ty(&Ty::from_builtin(*b, vec![]).expect("vector type"))
                    }
                    BuiltinSym::Mat2 => matrices::column_type(2),
                    BuiltinSym::Mat3 => matrices::column_type(3),
                    BuiltinSym::Mat4 => Type::Mat4,
                    BuiltinSym::Range => {
                        let elem = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        ranges::range_type(elem)
                    }
                    BuiltinSym::Option => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_option_enum(inner))
                    }
                    BuiltinSym::Result => {
                        let ok = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let err = args
                            .get(1)
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::I32);
                        Type::Enum(self.ensure_result_enum(ok, err))
                    }
                    BuiltinSym::Map
                    | BuiltinSym::Set
                    | BuiltinSym::String
                    | BuiltinSym::Vec
                    | BuiltinSym::StrSpan
                    | BuiltinSym::ByteSpan
                    | BuiltinSym::StrSpan64
                    | BuiltinSym::Owned => {
                        self.lower_checked_ty(&slime_check::resolve_hir_type(self.hir, hty))
                    }
                    BuiltinSym::Shared
                    | BuiltinSym::Box
                    | BuiltinSym::DynTrait
                    | BuiltinSym::ClosureFn
                    | BuiltinSym::ClosureFnMut
                    | BuiltinSym::ClosureFnOnce
                    | BuiltinSym::Ptr
                    | BuiltinSym::MutPtr
                    | BuiltinSym::Secret
                    | BuiltinSym::Stored
                    | BuiltinSym::Chan
                    | BuiltinSym::Lock
                    | BuiltinSym::AtomicU64
                    | BuiltinSym::AtomicBool => {
                        let resolved = slime_check::resolve_hir_type(self.hir, hty);
                        let concrete = slime_check::ty::subst_ty(&resolved, &self.type_args);
                        self.lower_checked_ty(&concrete)
                    }
                    BuiltinSym::Table => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (etid, _) = self.ensure_table_type(inner);
                        Type::Table(etid)
                    }
                    BuiltinSym::Columns => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (etid, _) = self.ensure_table_type(inner.clone());
                        if args.len() > 1 {
                            let names: Vec<String> = args[1..]
                                .iter()
                                .filter_map(|a| match &a.kind {
                                    HirTypeKind::Named { name, .. } => Some(name.clone()),
                                    _ => None,
                                })
                                .collect();
                            let fields = self.column_field_indices(&inner, &names);
                            Type::ColumnsView {
                                mutable: false,
                                elem_type: etid,
                                fields,
                            }
                        } else {
                            Type::Columns(etid)
                        }
                    }
                    BuiltinSym::Id => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (_, tid) = self.ensure_table_type(inner);
                        Type::Handle(tid)
                    }
                    BuiltinSym::Tape | BuiltinSym::Run | BuiltinSym::Branch => Type::U64,
                    BuiltinSym::RecvState => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(0, inner))
                    }
                    BuiltinSym::SendOwnedResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(1, inner))
                    }
                    BuiltinSym::RecvWaitResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(2, inner))
                    }
                    BuiltinSym::SendWaitResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(3, inner))
                    }
                    BuiltinSym::WaitEvent => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(4, inner))
                    }
                    BuiltinSym::TapeError | BuiltinSym::FmtError | BuiltinSym::IoError | BuiltinSym::DbError => Type::U32,
                    BuiltinSym::File | BuiltinSym::TcpListener | BuiltinSym::TcpStream
                    | BuiltinSym::DbConn | BuiltinSym::DbStmt | BuiltinSym::DbTx | BuiltinSym::DbRows
                    | BuiltinSym::HttpReq | BuiltinSym::WsSession | BuiltinSym::WsFrame
                    | BuiltinSym::TlsServerCtx | BuiltinSym::TlsClientCtx | BuiltinSym::TlsStream
                    | BuiltinSym::DesktopWindow | BuiltinSym::PickedFile => Type::U64,
                    BuiltinSym::FsMeta => Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]),
                    BuiltinSym::SockAddr => Type::Tuple(vec![Type::U32, Type::U32]),
                    BuiltinSym::DiffWitness => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Tuple(vec![Type::U32, inner.clone(), inner])
                    }
                    BuiltinSym::View => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Ref { mutable: false, inner: Box::new(inner) }
                    }
                    BuiltinSym::MutView => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let inner = match inner {
                            Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                            other => other,
                        };
                        Type::Ref { mutable: true, inner: Box::new(inner) }
                    }
                    _ => Type::Unit,
                },
                Resolution::Def(did) | Resolution::SelfType(Some(did)) => {
                    if let Some(&sid) = self.struct_map.get(did) {
                        Type::Struct(sid)
                    } else if self.hir.structs.contains_key(did) || self.hir.enums.contains_key(did)
                        || self.hir.type_aliases.contains_key(did) && !args.is_empty() {
                        let resolved = slime_check::resolve_hir_type(self.hir, hty);
                        let concrete = slime_check::ty::subst_ty(&resolved, &self.type_args);
                        self.lower_checked_ty(&concrete)
                    } else if let Some(alias) = self.hir.type_aliases.get(did) {
                        if let Some(ref t) = alias.target {
                            self.lower_hir_type(t)
                        } else {
                            Type::Unit
                        }
                    } else {
                        Type::Unit
                    }
                }
                Resolution::TypeParam(index, _) => {
                    self.type_args.get(*index as usize).cloned()
                        .map(|ty| self.lower_checked_ty(&ty)).unwrap_or(Type::Unit)
                }
                _ => Type::Unit,
            },
            HirTypeKind::Tuple(ts) if ts.is_empty() => Type::Unit,
            HirTypeKind::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_hir_type(t)).collect()),
            HirTypeKind::Array { elem, len } => {
                let et = self.lower_hir_type(elem);
                let n = len
                    .or_else(|| {
                        if let Some((idx, _)) = self.hir.array_const_params.get(&hty.id) {
                            return match self.type_args.get(*idx as usize) {
                                Some(Ty::ConstVal(k)) => Some(*k),
                                _ => None,
                            };
                        }
                        let cexpr = self.hir.array_const_exprs.get(&hty.id)?;
                        match cexpr.eval(&|idx| match self.type_args.get(idx as usize) {
                            Some(Ty::ConstVal(k)) => Some(*k),
                            _ => None,
                        }) {
                            Ok(opt) => opt,
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "invalid array length `{}`: {reason}",
                                        cexpr.display()
                                    ))
                                    .with_code("E0320")
                                    .with_primary(hty.span, reason),
                                );
                                None
                            }
                        }
                    })
                    .unwrap_or(0);
                Type::Array(Box::new(et), n as u32)
            }
            HirTypeKind::Slice(elem) => {
                let et = self.lower_hir_type(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            HirTypeKind::Fn { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(mode, t)| {
                        let inner = self.lower_hir_type(t);
                        t10::abi_param_ty(&self.module, *mode, inner)
                    })
                    .collect();
                let sig = slime_mir::FuncSig {
                    params: p_tys,
                    ret: self.lower_hir_type(ret),
                };
                Type::Func(self.module.intern_sig(sig))
            }
            _ => Type::Unit,
        }
    }

    fn lower_checked_ty(&mut self, ty: &Ty) -> Type {
        match ty {
            Ty::Unit | Ty::Never | Ty::Error => Type::Unit,
            Ty::TypeParam(index, _) => self.type_args.get(*index as usize).cloned()
                .filter(|ty| !matches!(ty, Ty::TypeParam(..)))
                .map(|ty| self.lower_checked_ty(&ty)).unwrap_or(Type::Unit),
            Ty::Bool => Type::Bool,
            Ty::Char => Type::U32,
            Ty::Str => text_type(),
            Ty::Int(IntTy::Isize) if self.check.pointer_width == PointerWidth::W64 => Type::I64,
            Ty::Int(IntTy::Usize) if self.check.pointer_width == PointerWidth::W64 => Type::U64,
            Ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::Isize) => Type::I32,
            Ty::Int(IntTy::I64) => Type::I64,
            Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::U32 | IntTy::Usize) => Type::U32,
            Ty::Int(IntTy::U64) => Type::U64,
            Ty::Float(FloatTy::F32) => Type::F32,
            Ty::Float(FloatTy::F64) => Type::F64,
            Ty::Vec(slime_check::VecElem::I32, n) => Type::Array(Box::new(Type::I32), u32::from(*n)),
            Ty::Vec(slime_check::VecElem::U32, n) => Type::Array(Box::new(Type::U32), u32::from(*n)),
            Ty::Vec(_, 2) => Type::Vec2,
            Ty::Vec(_, 3) => Type::Vec3,
            Ty::Vec(_, 4) => Type::Vec4,
            Ty::Mat(n @ (2 | 3)) => matrices::column_type(*n as usize),
            Ty::Mat(4) => Type::Mat4,
            Ty::Named(did, args) => {
                if let Some(&sid) = self.struct_map.get(did) {
                    Type::Struct(sid)
                } else if self.hir.structs.contains_key(did) {
                    self.specialize_struct(*did, args)
                } else if let Some(eid) = self.enum_instance(*did, args) {
                    Type::Enum(eid)
                } else {
                    Type::Unit
                }
            }
            Ty::Option(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_option_enum(inner))
            }
            Ty::RecvState(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(0, inner))
            }
            Ty::SendOwnedResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(1, inner))
            }
            Ty::RecvWaitResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(2, inner))
            }
            Ty::SendWaitResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(3, inner))
            }
            Ty::WaitEvent(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(4, inner))
            }
            Ty::Result(ok, err) => {
                let ot = self.lower_checked_ty(ok);
                let et = self.lower_checked_ty(err);
                Type::Enum(self.ensure_result_enum(ot, et))
            }
            Ty::String => Type::Table(self.buffer_type(ty).0),
            Ty::VecList(_) => Type::Table(self.buffer_type(ty).0),
            Ty::Map(k, v) => {
                let text_key = collections::is_text_ty(k);
                let key_ty = if text_key {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                let val_ty = self.lower_checked_ty(v);
                let slots_ty = Type::Table(self.buffer_for_elem(Type::U32).0);
                if text_key || !self.module.is_type_copy(&val_ty) {
                    Type::Tuple(vec![
                        Type::Table(self.buffer_for_elem(val_ty).0),
                        slots_ty,
                        Type::Table(self.buffer_for_elem(key_ty).0),
                    ])
                } else {
                    let row = Type::Tuple(vec![key_ty, val_ty]);
                    Type::Tuple(vec![
                        Type::Table(self.buffer_for_elem(row).0),
                        slots_ty,
                    ])
                }
            }
            Ty::MapEntry(k, v) => {
                let map_ty = self.lower_checked_ty(&Ty::Map(k.clone(), v.clone()));
                let key_ty = if collections::is_text_ty(k) {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                Type::Tuple(vec![
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(map_ty),
                    },
                    Type::U32,
                    Type::U32,
                    key_ty,
                ])
            }
            Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => Type::Struct(self.span_struct_id(ty)),
            Ty::Owned(inner) => Type::Struct(self.owned_struct_id(inner)),
            Ty::Shared(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Struct(self.ensure_shared_struct(it))
            }
            Ty::Box(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Table(self.buffer_for_elem(it).0)
            }
            Ty::DynTrait(tid) => Type::Struct(self.ensure_fat_struct(*tid, false)),
            Ty::BoxDyn(tid) => Type::Struct(self.ensure_fat_struct(*tid, true)),
            Ty::Closure { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(m, t)| {
                        let inner = self.lower_checked_ty(t);
                        t10::abi_param_ty(&self.module, *m, inner)
                    })
                    .collect();
                let r_ty = self.lower_checked_ty(ret);
                Type::Struct(self.ensure_closure_struct(p_tys, r_ty))
            }
            Ty::Iter(_) => Type::Unit,
            Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::BuiltinHandle(_) => Type::U64,
            Ty::Secret(inner) => {
                self.module.contains_secrets = true;
                self.lower_checked_ty(inner)
            }
            Ty::Set(_) => {
                let row = self.index_row(ty);
                let Type::Tuple(mut fields) = row else {
                    unreachable!("set row")
                };
                let key_ty = fields.remove(0);
                Type::Tuple(vec![
                    Type::Table(self.buffer_for_elem(key_ty).0),
                    Type::Table(self.buffer_for_elem(Type::U32).0),
                ])
            }
            Ty::Table(t) => {
                let inner = self.lower_checked_ty(t);
                let (etid, _) = self.ensure_table_type(inner);
                Type::Table(etid)
            }
            Ty::Columns(t) => {
                let inner = self.lower_checked_ty(t);
                let (etid, _) = self.ensure_table_type(inner);
                Type::Columns(etid)
            }
            Ty::ColumnsView { elem, fields } => {
                let inner = self.lower_checked_ty(elem);
                let (etid, _) = self.ensure_table_type(inner.clone());
                let field_idxs = self.column_field_indices(&inner, fields);
                Type::ColumnsView {
                    mutable: false,
                    elem_type: etid,
                    fields: field_idxs,
                }
            }
            Ty::Id(t) => {
                let inner = self.lower_checked_ty(t);
                let (_, tid) = self.ensure_table_type(inner);
                Type::Handle(tid)
            }
            Ty::Tape(_) | Ty::Run(_, _) | Ty::Branch(_, _, _) => Type::U64,
            Ty::TapeError => Type::U32,
            Ty::FmtError | Ty::IoError | Ty::DbError => Type::U32,
            Ty::FsMeta => Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]),
            Ty::SockAddr => Type::Tuple(vec![Type::U32, Type::U32]),
            Ty::ComptimeField | Ty::ComptimeVariant | Ty::ComptimeProj => Type::Unit,
            Ty::DiffWitness(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Tuple(vec![Type::U32, inner.clone(), inner])
            }
            Ty::Range(elem) => ranges::range_type(self.lower_checked_ty(elem)),
            Ty::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_checked_ty(t)).collect()),
            Ty::Array(elem, Some(len)) => {
                let et = self.lower_checked_ty(elem);
                let n = match len {
                    slime_check::ConstLen::Value(k) => *k,
                    slime_check::ConstLen::Param(idx, _) => match self.type_args.get(*idx as usize) {
                        Some(Ty::ConstVal(k)) => *k,
                        _ => 0,
                    },
                    slime_check::ConstLen::Expr(expr) => match expr.eval(&|idx| match self.type_args.get(idx as usize) {
                        Some(Ty::ConstVal(k)) => Some(*k),
                        _ => None,
                    }) {
                        Ok(Some(k)) => k,
                        Ok(None) => 0,
                        Err(reason) => {
                            self.diagnostics.push(
                                Diagnostic::error(format!("invalid array length `{}`: {reason}", expr.display()))
                                    .with_code("E0320"),
                            );
                            0
                        }
                    },
                    slime_check::ConstLen::Infer(_) => 0,
                };
                Type::Array(Box::new(et), n as u32)
            }
            Ty::Slice(elem) => {
                let et = self.lower_checked_ty(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            Ty::View(inner) => {
                let inner = self.lower_checked_ty(inner);
                Type::Ref { mutable: false, inner: Box::new(inner) }
            }
            Ty::MutView(inner) => {
                let inner = match self.lower_checked_ty(inner) {
                    Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                    other => other,
                };
                Type::Ref { mutable: true, inner: Box::new(inner) }
            }
            Ty::Fn { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(mode, t)| {
                        let inner = self.lower_checked_ty(t);
                        t10::abi_param_ty(&self.module, *mode, inner)
                    })
                    .collect();
                let sig = slime_mir::FuncSig {
                    params: p_tys,
                    ret: self.lower_checked_ty(ret),
                };
                Type::Func(self.module.intern_sig(sig))
            }
            _ => Type::Unit,
        }
    }

    fn read_by_reference(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String)
            || matches!(ty, Ty::Named(id, _) if self.hir.structs.contains_key(id) && !ty.is_copy(self.hir))
    }

    #[inline]
    fn lookup_func(&self, did: &DefId) -> Option<FuncId> {
        self.external_func_map
            .map_or_else(|| self.func_map.get(did).copied(), |m| m.get(did).copied())
    }

    fn build_fn_header(&mut self, hir: &HirModule, f: &HirFn, id: FuncId) -> Function {
        let fn_name = mir_registered_name(hir, f);
        let ret_ty = f
            .ret
            .as_ref()
            .map(|r| self.lower_hir_type(r))
            .unwrap_or(Type::Unit);
        let mut mfn = Function::new(fn_name, ret_ty, Self::mir_span(f.span));
        mfn.id = id;
        mfn.is_pub = f.vis.is_pub() || f.attrs.export.is_some();
        mfn.is_no_alloc = f.attrs.is_no_alloc;
        mfn.is_fast_math = f.attrs.is_fast_math;
        mfn.is_step = f.attrs.is_step;
        mfn.is_render = f.attrs.is_render;
        mfn.gpu_stage = f.attrs.gpu_stage.map(|s| match s {
            HirGpuStage::Vertex => GpuStage::Vertex,
            HirGpuStage::Fragment => GpuStage::Fragment,
            HirGpuStage::Compute => GpuStage::Compute,
        });
        mfn.needs = self.function_needs(f);
        let loans = slime_check::infer_fn_return_loans(hir, f);
        mfn.return_loan_shared_mask = loans.shared_mask;
        mfn.return_loan_mut_mask = loans.mut_mask;
        for (i, p) in f.params.iter().enumerate() {
            let base_ty = if let Some(ref t) = p.ty {
                self.lower_hir_type(t)
            } else if p.is_self {
                f.owner
                    .and_then(|o| self.struct_map.get(&o).copied().map(Type::Struct)
                        .or_else(|| self.enum_map.get(&o).copied().map(Type::Enum)))
                    .unwrap_or(Type::Unit)
            } else {
                Type::Unit
            };
            let pty = if let Type::Slice { elem, .. } = base_ty {
                if p.mode == ParamMode::Mut {
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(Type::Slice {
                            mutable: true,
                            elem,
                        }),
                    }
                } else {
                    Type::Slice {
                        mutable: false,
                        elem,
                    }
                }
            } else if let Type::ColumnsView { elem_type, fields, .. } = base_ty {
                Type::ColumnsView {
                    mutable: p.mode == ParamMode::Mut,
                    elem_type,
                    fields,
                }
            } else if p.mode == ParamMode::Mut
                || (loans.borrows_param(i)
                    && !matches!(base_ty, Type::Ref { .. }))
                || (p.mode == ParamMode::Read && !self.module.is_type_copy(&base_ty)
                    && (matches!(base_ty, Type::Struct(_))
                        // Nominal payload enums can be inspected through a borrowed
                        // element. Built-in Option and Result still pass their
                        // containers by value so match can transfer an owner.
                        || (matches!(base_ty, Type::Enum(_))
                            && self.module.type_needs_drop(&base_ty)
                            && (p.is_self || p.ty.as_ref().is_some_and(|t| matches!(
                                slime_check::resolve_hir_type(self.hir, t), Ty::Named(..)
                            ))))
                        || self.module.is_type_linear(&base_ty)
                        || p.ty.as_ref().is_some_and(|t|
                            self.read_by_reference(&slime_check::resolve_hir_type(self.hir, t)))))
            {
                if matches!(base_ty, Type::Ref { .. }) {
                    base_ty
                } else {
                    Type::Ref {
                        mutable: p.mode == ParamMode::Mut || loans.borrows_mut(i),
                        inner: Box::new(base_ty),
                    }
                }
            } else {
                base_ty
            };
            let param = mfn.add_param(
                p.name.clone(),
                pty,
                p.mode == ParamMode::Mut,
                Self::mir_span(p.span),
            );
            if let Some(bits) = p.ty.as_ref().and_then(|ty| self.view_bits(ty)) {
                mfn.narrow_views.insert(param, bits);
            }
        }
        mfn
    }

    fn register_functions(&mut self) {
        let hir = self.hir;
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = &hir.fns[&did];
            if hir.def(did).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                let _ = self.register_extern_fn(did);
                continue;
            }
            // Skip generic templates, trait signatures, externs, lazy `std/` built-in methods, and `@gpu` entry points.
            if callbacks::is_template(f) || f.builtin_owner.is_some() || f.body.is_none() || f.attrs.gpu_stage.is_some()
                || self.check.shader_only.contains(&did) {
                continue;
            }
            let next_id = FuncId(self.module.functions.len() as u32);
            let mfn = self.build_fn_header(hir, f, next_id);
            let fid = self.module.add_function(mfn);
            if f.vis.is_pub() || f.attrs.export.is_some() || f.attrs.is_step {
                self.module.entry_points.push(fid);
            }
            self.func_map.insert(did, fid);
        }
    }

    fn lower_all_bodies_same_bindings(
        &mut self,
        same: &mut MirSameBindings<'_>,
        allowed: &[bool],
        all_allowed: bool,
        reused: &mut Vec<FuncId>,
    ) {
        let hir = self.hir;
        let mut entries: Vec<(DefId, FuncId)> =
            self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
        entries.sort_by_key(|(d, _)| d.0);
        let mut prev_slots: Vec<Option<Function>> =
            std::mem::take(&mut same.previous.functions)
                .into_iter()
                .map(Some)
                .collect();
        let has_asserts = !same.previous.assertion_messages.is_empty();
        let suffix_new_start = i64::from(same.edit_old_range.end) + same.byte_delta;
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if same.definitions.contains(&did) && allowed.get(fid.index()).copied().unwrap_or(false) {
                let old_src_span = if hfn.span.end <= same.edit_old_range.start {
                    Some(hfn.span)
                } else if i64::from(hfn.span.start) >= suffix_new_start {
                    let s = i64::from(hfn.span.start) - same.byte_delta;
                    let e = i64::from(hfn.span.end) - same.byte_delta;
                    (s >= 0 && e >= s && e <= i64::from(u32::MAX))
                        .then(|| SrcSpan::new(hfn.span.file, s as u32, e as u32))
                } else {
                    None
                };
                if let Some(old_src_span) = old_src_span {
                    let old_span = Self::mir_span(old_src_span);
                    if prev_slots
                        .get(fid.index())
                        .and_then(|slot| slot.as_ref())
                        .is_some_and(|prev| prev.span == old_span)
                    {
                        if let Some(mut function) = prev_slots[fid.index()].take() {
                            let new_span = Self::mir_span(hfn.span);
                            let callees_ok = all_allowed || function.has_allowed_func_ids(allowed);
                            if callees_ok
                                && function.relocate_source_spans_in_place(old_span, new_span)
                                && registered_function_matches(
                                    &function,
                                    &self.module.functions[fid.index()],
                                )
                            {
                                if has_asserts {
                                    for (span, message) in
                                        same.previous.assertion_messages.range(old_span..)
                                    {
                                        if span.start >= old_span.end
                                            || span.end > old_span.end
                                            || span.file != old_span.file
                                        {
                                            break;
                                        }
                                        let start = new_span.start + (span.start - old_span.start);
                                        let end = new_span.start + (span.end - old_span.start);
                                        self.module.assertion_messages.insert(
                                            MirSpan::new(new_span.file, start, end),
                                            message.clone(),
                                        );
                                    }
                                }
                                self.module.functions[fid.index()] = function;
                                reused.push(fid);
                                continue;
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    fn lower_all_bodies_owned(
        &mut self,
        reuse: Option<(&mut MirReuseOwned<'_>, &MirFunctionIdsMeta)>,
        reused: &mut Vec<FuncId>,
    ) {
        let hir = self.hir;
        let entries: Vec<(DefId, FuncId)> = {
            let mut v: Vec<_> = self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
            v.sort_by_key(|(d, _)| d.0);
            v
        };
        let Some((old, ids)) = reuse else {
            for (did, fid) in entries {
                if let Some(body) = &hir.fns[&did].body {
                    self.lower_fn_body(&hir.fns[&did], fid, body);
                }
            }
            return;
        };
        let mut prev_slots: Vec<Option<Function>> =
            std::mem::take(&mut old.previous.functions)
                .into_iter()
                .map(Some)
                .collect();
        let has_asserts = !old.previous.assertion_messages.is_empty();
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if old.definitions.contains(&did) {
                let (old_fid, old_src_span, map_opt) = match ids {
                    MirFunctionIdsMeta::Identity { old_spans } => {
                        (Some(fid), old_spans.get(fid.index()).copied(), None)
                    }
                    MirFunctionIdsMeta::Mapped {
                        old_to_new,
                        old_by_new,
                        old_spans,
                    } => {
                        let of = old_by_new.get(&fid).copied();
                        let os = of.and_then(|id| old_spans.get(id.index()).copied());
                        (of, os, Some(old_to_new))
                    }
                };
                if let (Some(old_fid), Some(old_src_span)) = (old_fid, old_src_span) {
                    let old_source =
                        old.previous_text.get(old_src_span.start as usize..old_src_span.end as usize);
                    let new_source = old.text.get(hfn.span.start as usize..hfn.span.end as usize);
                    if old_source.is_some() && old_source == new_source {
                        if let Some(slot) = prev_slots.get_mut(old_fid.index()) {
                            if let Some(mut function) = slot.take() {
                                let old_span = Self::mir_span(old_src_span);
                                let new_span = Self::mir_span(hfn.span);
                                let remap_ok = match map_opt {
                                    None => true,
                                    Some(map) => function.remap_function_ids(fid, map).is_some(),
                                };
                                if function.relocate_source_spans_in_place(old_span, new_span)
                                    && remap_ok
                                    && registered_function_matches(
                                        &function,
                                        &self.module.functions[fid.index()],
                                    )
                                {
                                    if has_asserts {
                                        for (span, message) in
                                            old.previous.assertion_messages.range(old_span..)
                                        {
                                            if span.start >= old_span.end
                                                || span.end > old_span.end
                                                || span.file != old_span.file
                                            {
                                                break;
                                            }
                                            let start = new_span.start + (span.start - old_span.start);
                                            let end = new_span.start + (span.end - old_span.start);
                                            self.module.assertion_messages.insert(
                                                MirSpan::new(new_span.file, start, end),
                                                message.clone(),
                                            );
                                        }
                                    }
                                    self.module.functions[fid.index()] = function;
                                    reused.push(fid);
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    fn lower_all_bodies(&mut self, reuse: Option<(&MirReuse<'_>, &MirFunctionIds<'_>)>, reused: &mut Vec<FuncId>) {
        // Keep this reference independent of the mutable lowering context so
        // full rebuilds can read HIR bodies without cloning every function.
        let hir = self.hir;
        let entries: Vec<(DefId, FuncId)> = {
            let mut v: Vec<_> = self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
            v.sort_by_key(|(d, _)| d.0);
            v
        };
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if let Some((old, ids)) = reuse.filter(|(old, _)| old.definitions.contains(&did)) {
                let previous = ids.old_hir.get(&fn_key_for_mir(hir, hfn)).copied();
                let previous_fn = ids.old_by_new.get(&fid)
                    .and_then(|id| old.previous.functions.get(id.index()));
                if let (Some(previous), Some(previous_fn)) = (previous, previous_fn) {
                    let old_source = old.previous_text.get(previous.span.start as usize..previous.span.end as usize);
                    let new_source = old.text.get(hfn.span.start as usize..hfn.span.end as usize);
                    if old_source.is_some() && old_source == new_source {
                        let old_span = Self::mir_span(previous.span);
                        let new_span = Self::mir_span(hfn.span);
                        if let Some(mut function) = previous_fn.relocated_source_spans(old_span, new_span) {
                            if function.remap_function_ids(fid, &ids.old_to_new).is_some()
                                && registered_function_matches(&function, &self.module.functions[fid.index()]) {
                                for (span, message) in old.previous.assertion_messages.range(old_span..) {
                                    if span.start >= old_span.end || span.end > old_span.end
                                        || span.file != old_span.file {
                                        break;
                                    }
                                    let start = new_span.start + (span.start - old_span.start);
                                    let end = new_span.start + (span.end - old_span.start);
                                    self.module.assertion_messages.insert(
                                        MirSpan::new(new_span.file, start, end), message.clone(),
                                    );
                                }
                                self.module.functions[fid.index()] = function;
                                reused.push(fid);
                                continue;
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    fn lower_forall_ty(
        &self,
        ty: &Ty,
        visited: &mut std::collections::HashSet<DefId>,
    ) -> Option<(String, slime_mir::ForallType)> {
        use slime_mir::{ForallType, ForallVariantDef};
        match ty {
            Ty::Unit => Some(("()".into(), ForallType::Unit)),
            Ty::Bool => Some(("bool".into(), ForallType::Bool)),
            Ty::Int(IntTy::I8) => Some(("i8".into(), ForallType::I8)),
            Ty::Int(IntTy::I16) => Some(("i16".into(), ForallType::I16)),
            Ty::Int(IntTy::I32) => Some(("i32".into(), ForallType::I32)),
            Ty::Int(IntTy::I64) => Some(("i64".into(), ForallType::I64)),
            Ty::Int(IntTy::Isize) => Some(("isize".into(), ForallType::Isize)),
            Ty::Int(IntTy::U8) => Some(("u8".into(), ForallType::U8)),
            Ty::Int(IntTy::U16) => Some(("u16".into(), ForallType::U16)),
            Ty::Int(IntTy::U32) => Some(("u32".into(), ForallType::U32)),
            Ty::Int(IntTy::U64) => Some(("u64".into(), ForallType::U64)),
            Ty::Int(IntTy::Usize) => Some(("usize".into(), ForallType::Usize)),
            Ty::Float(FloatTy::F32) => Some(("f32".into(), ForallType::F32)),
            Ty::Float(FloatTy::F64) => Some(("f64".into(), ForallType::F64)),
            Ty::String => Some(("String".into(), ForallType::String)),
            Ty::VecList(elem) => {
                let (en, et) = self.lower_forall_ty(elem, visited)?;
                Some((format!("Vec<{en}>"), ForallType::Vec(Box::new(et))))
            }
            Ty::Array(elem, Some(slime_check::ConstLen::Value(n))) => {
                let (en, et) = self.lower_forall_ty(elem, visited)?;
                Some((format!("[{en}; {n}]"), ForallType::Array(Box::new(et), *n)))
            }
            Ty::Named(def_id, args) if args.is_empty() => {
                if !visited.insert(*def_id) {
                    return None;
                }
                let out = if let Some(s) = self.hir.structs.get(def_id) {
                    let mut fields = Vec::with_capacity(s.fields.len());
                    for f in &s.fields {
                        let fty = slime_check::resolve_hir_type(self.hir, &f.ty);
                        let (_, ft) = self.lower_forall_ty(&fty, visited)?;
                        fields.push((f.name.clone(), ft));
                    }
                    Some((
                        s.name.clone(),
                        ForallType::Struct {
                            name: s.name.clone(),
                            is_copy: s.attrs.is_copy,
                            fields,
                        },
                    ))
                } else if let Some(e) = self.hir.enums.get(def_id) {
                    let mut variants = Vec::with_capacity(e.variants.len());
                    for v in &e.variants {
                        let mut payload = Vec::new();
                        match &v.kind {
                            slime_hir::HirVariantKind::Unit => {}
                            slime_hir::HirVariantKind::Tuple(ts) => {
                                for t in ts {
                                    let pt = slime_check::resolve_hir_type(self.hir, t);
                                    payload.push(self.lower_forall_ty(&pt, visited)?.1);
                                }
                            }
                            slime_hir::HirVariantKind::Struct(fs) => {
                                for f in fs {
                                    let pt = slime_check::resolve_hir_type(self.hir, &f.ty);
                                    payload.push(self.lower_forall_ty(&pt, visited)?.1);
                                }
                            }
                        }
                        variants.push(ForallVariantDef {
                            name: v.name.clone(),
                            payload,
                        });
                    }
                    Some((
                        e.name.clone(),
                        ForallType::Enum {
                            name: e.name.clone(),
                            variants,
                        },
                    ))
                } else {
                    None
                };
                visited.remove(def_id);
                out
            }
            _ => None,
        }
    }

    fn lower_tests(&mut self) {
        let hir = self.hir;
        for (idx, t) in hir.tests.iter().enumerate() {
            let slug: String = t
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                .collect();
            let name = format!("__test_{idx}_{slug}");
            let span = Self::mir_span(t.span);
            let mut func = Function::new(name.clone(), Type::Unit, span);
            func.is_pub = true;
            func.needs = CapabilitySet::from_names(t.needs.iter().cloned());
            collect_provided_caps_block(&t.body, &mut func.needs);
            if block_uses_host_replay(&t.body)
                || self.module.functions.iter().any(|f| f.needs.contains("Replay"))
            {
                func.needs.insert("Replay");
            }
            let mut param_locals = Vec::with_capacity(t.params.len());
            let mut forall_params = Vec::with_capacity(t.params.len());
            for p in &t.params {
                let checked_ty = slime_check::resolve_hir_type(hir, &p.ty);
                let mir_ty = self.lower_hir_type(&p.ty);
                let ml = func.add_param(p.name.clone(), mir_ty, false, Self::mir_span(p.span));
                param_locals.push((p.local, ml));
                let mut visited = std::collections::HashSet::new();
                if let Some((source_type, fty)) = self.lower_forall_ty(&checked_ty, &mut visited) {
                    forall_params.push(slime_mir::ForallParam {
                        name: p.name.clone(),
                        source_type,
                        ty: fty,
                    });
                }
            }
            let entry = func.add_block();
            func.entry_block = entry;
            let mut bc = BodyCtx {
                func,
                cur_block: entry,
                float_scratch: None,
                locals: HashMap::new(),
                selectors: HashMap::new(),
                callbacks: HashMap::new(),
                template_aliases: HashMap::new(),
                row_overrides: HashMap::new(),
                is_ref_param: HashMap::new(),
                loop_stack: Vec::new(),
                terminated: false,
                task_worker: false,
            active_task_scope: None,
                fixed_clock: None,
                temp_counter: 0,
                owned_scopes: vec![Vec::new()],
                moved_owned: std::collections::HashSet::new(),
                conc_locals: HashMap::new(),
            };
            for (hl, ml) in param_locals {
                bc.locals.insert(hl, ml);
            }
            self.comptime_fuel_used = 0;
            let _ = self.lower_block(&mut bc, &t.body);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
            }
            if let Some(expected) = &t.releases {
                self.module.release_tests.insert(name.clone(), expected.clone());
            }
            if let Some(fixture) = &t.replay {
                self.module.provider_tests.insert(name, fixture.clone());
            } else if !forall_params.is_empty() {
                self.module.forall_tests.insert(name, forall_params);
            }
            let fid = self.module.add_function(bc.func);
            self.module.entry_points.push(fid);
        }
    }

    fn lower_fn_body(&mut self, hfn: &HirFn, fid: FuncId, body: &HirBlock) {
        let prev_in_std = std::mem::replace(&mut self.in_std_fn, hfn.from_std);
        self.comptime_fuel_used = 0;
        let mut func = self.module.functions[fid.index()].clone();
        fixed_clock::reserve_callback_slot(&self.module, &mut func);
        let entry = func.add_block();
        func.entry_block = entry;

        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            float_scratch: None,
            locals: HashMap::new(),
            selectors: HashMap::new(),
            callbacks: HashMap::new(),
            template_aliases: HashMap::new(),
            row_overrides: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            task_worker: false,
            active_task_scope: None,
            fixed_clock: None,
            temp_counter: 0,
            owned_scopes: vec![Vec::new()],
            moved_owned: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
        };

        for (i, p) in hfn.params.iter().enumerate() {
            let ml = LocalId(i as u32);
            bc.locals.insert(p.local, ml);
            if matches!(bc.func.locals[i].ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            }
        }

        let ret_ty = bc.func.ret_ty.clone();
        let tail_op = self.lower_block_coerced(
            &mut bc,
            body,
            (ret_ty != Type::Unit).then_some(&ret_ty),
        );
        if !bc.terminated {
            if let Some(Operand::Move(p) | Operand::Copy(p)) = tail_op.as_ref() {
                if p.is_plain_local() {
                    t10::mark_moved_local(&mut bc, p.local);
                }
            }
            self.emit_all_owned_drops(&mut bc, Self::mir_span(body.span));
            let val = if let Some(op) = tail_op {
                if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    op
                }
            } else {
                default_const_for_type(&ret_ty)
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span: Self::mir_span(body.span),
            });
        }

        self.module.functions[fid.index()] = bc.func;
        self.in_std_fn = prev_in_std;
    }

    fn lower_block(&mut self, bc: &mut BodyCtx, block: &HirBlock) -> Option<Operand> {
        self.lower_block_coerced(bc, block, None)
    }

    fn lower_block_coerced(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        expected_ty: Option<&Type>,
    ) -> Option<Operand> {
        let block_span = Self::mir_span(block.span);
        bc.func.lexical_scopes.push(block_span);
        bc.owned_scopes.push(Vec::new());
        for stmt in &block.stmts {
            if bc.terminated {
                break;
            }
            self.lower_scoped_stmt(bc, stmt);
        }
        if bc.terminated {
            bc.owned_scopes.pop();
            return None;
        }
        let tail = block.tail.as_ref().map(|t| {
            let op = match expected_ty {
                Some(target) => self.lower_expr_coerced(bc, t, target, Self::mir_span(t.span)),
                None => self.lower_expr(bc, t),
            };
            t10::mark_moved_expr(bc, t);
            op
        });
        self.emit_pop_owned_scope(bc, block_span);
        tail
    }

    fn lower_expr_coerced(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        target_ty: &Type,
        span: MirSpan,
    ) -> Operand {
        match &expr.kind {
            HirExprKind::Closure { params, body, .. } => {
                if let Type::Func(id) = target_ty {
                    let sig = self.module.func_sigs[id.index()].clone();
                    let by_ref: Vec<_> = sig.params.iter().map(|ty| matches!(ty, Type::Ref { .. })).collect();
                    let (fid, captures) = self.synthesize_closure_callback(
                        bc, "fn_arg", sig.params, params, sig.ret, body, span, &by_ref, true,
                    );
                    if !captures.is_empty() {
                        return self.unsupported_value(span, "a callback with a captured environment cannot become a function pointer");
                    }
                    return bc.value(target_ty.clone(), Rvalue::Use(Operand::FuncRef(fid)), span);
                }
                if let Some(Ty::Closure { kind, params: p_chk, ret: r_chk }) =
                    self.check.expr_types.get(&expr.id).cloned()
                {
                    return self.lower_closure_value(
                        bc,
                        params,
                        body,
                        t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                        span,
                    );
                }
            }
            HirExprKind::Block(b) => {
                return self
                    .lower_block_coerced(bc, b, Some(target_ty))
                    .unwrap_or_else(|| default_const_for_type(target_ty));
            }
            HirExprKind::If { cond, then_branch, else_branch } => {
                return self.lower_if_expr(
                    bc,
                    expr.id,
                    cond,
                    then_branch,
                    else_branch.as_deref(),
                    Some(target_ty),
                    span,
                );
            }
            HirExprKind::Match { scrutinee, arms } => {
                return self.lower_match(bc, scrutinee, arms, expr.id, Some(target_ty), span);
            }
            HirExprKind::Tuple(elems) => {
                if let Type::Tuple(ts) = target_ty {
                    if ts.len() == elems.len() {
                        let ops: Vec<Operand> = elems
                            .iter()
                            .zip(ts)
                            .map(|(e, t)| {
                                let op = self.lower_expr_coerced(bc, e, t, Self::mir_span(e.span));
                                t10::mark_moved_expr(bc, e);
                                op
                            })
                            .collect();
                        let tmp = bc.new_temp(target_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Tuple,
                                operands: ops,
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(tmp));
                    }
                }
            }
            HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::None), .. } => {
                if let Type::Enum(eid) = target_ty {
                    let tmp = bc.new_temp(Type::Enum(*eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: *eid, variant: 0 },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path { res: Resolution::Builtin(sym), .. } = &callee.kind {
                    if let Type::Enum(eid) = target_ty {
                        let edef = &self.module.enums[eid.index()];
                        let vidx = match sym {
                            BuiltinSym::Some if edef.variants.get(1).is_some_and(|v| v.name == "Some") => Some(1u32),
                            BuiltinSym::Ok if edef.variants.first().is_some_and(|v| v.name == "Ok") => Some(0u32),
                            BuiltinSym::Err if edef.variants.get(1).is_some_and(|v| v.name == "Err") => Some(1u32),
                            _ => None,
                        };
                        if let (Some(vi), Some(arg)) = (vidx, args.first()) {
                            let payload_ty = edef.variants[vi as usize].payload[0].clone();
                            let op = self.lower_expr_coerced(
                                bc,
                                &arg.value,
                                &payload_ty,
                                Self::mir_span(arg.span),
                            );
                            t10::mark_moved_expr(bc, &arg.value);
                            let tmp = bc.new_temp(Type::Enum(*eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum { enum_id: *eid, variant: vi },
                                    operands: vec![op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(tmp));
                        }
                    }
                }
            }
            HirExprKind::Path { res: Resolution::Local(hl), .. } => {
                if let Type::Ref { mutable, inner } = target_ty {
                    if let Some(&ml) = bc.locals.get(hl) {
                        if let Type::Ref { mutable: src_mut, inner: src_inner } =
                            self.place_ty(&bc.func, &Place::local(ml))
                        {
                            if src_inner == *inner {
                                if *mutable == src_mut {
                                    return self.read_place_op(&bc.func, Place::local(ml));
                                }
                                if src_mut && !*mutable {
                                    let tmp = bc.new_temp(target_ty.clone(), span);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(tmp),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: Place::local(ml).deref(),
                                        },
                                        span,
                                    });
                                    return self.read_place_op(&bc.func, Place::local(tmp));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        if let Type::Ref { mutable, inner } = target_ty {
            if let Some(place) = self.place_for_access(bc, expr, *mutable) {
                let pty = self.place_ty(&bc.func, &place);
                if pty == **inner {
                    let tmp = bc.new_temp(target_ty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Borrow { mutable: *mutable, place },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            let op = self.lower_expr(bc, expr);
            let op_ty = self.operand_ty(&bc.func, &op);
            if op_ty == *target_ty {
                return op;
            }
            if let Type::Ref { mutable: src_mut, inner: ref src_inner } = op_ty {
                if src_inner == inner && src_mut && !*mutable {
                    let inner_clone = src_inner.clone();
                    let tmp = bc.new_temp(
                        Type::Ref { mutable: true, inner: inner_clone },
                        span,
                    );
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    return bc.value(
                        target_ty.clone(),
                        Rvalue::Borrow {
                            mutable: false,
                            place: Place::local(tmp).deref(),
                        },
                        span,
                    );
                }
            }
            if op_ty == **inner {
                let tmp = bc.new_temp(op_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                let ref_tmp = bc.new_temp(target_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(ref_tmp),
                    rvalue: Rvalue::Borrow {
                        mutable: *mutable,
                        place: Place::local(tmp),
                    },
                    span,
                });
                return self.read_place_op(&bc.func, Place::local(ref_tmp));
            }
            return op;
        }

        let needs_buf_view = match self.check.expr_types.get(&expr.id) {
            Some(Ty::VecList(_) | Ty::String) => true,
            Some(Ty::View(inner) | Ty::MutView(inner)) => {
                matches!(inner.as_ref(), Ty::VecList(_) | Ty::String)
            }
            _ => false,
        };
        if matches!(target_ty, Type::Slice { mutable: false, .. }) && needs_buf_view {
            return Operand::Copy(self.as_view(bc, expr, false, span));
        }

        let op = self.lower_expr(bc, expr);
        if let Type::Struct(sid) = target_ty {
            if let Some(def) = self.module.fat_ptr_structs.get(sid).cloned() {
                if self.operand_ty(&bc.func, &op) != *target_ty {
                    if let Some(Ty::DynTrait(tid) | Ty::BoxDyn(tid)) =
                        self.check.expr_types.get(&expr.id).cloned()
                    {
                        return self.lower_dyn_coerce(bc, expr, tid, def.owned, span);
                    }
                    if let Some((&(tid, _), _)) = self
                        .t10
                        .fat_structs
                        .iter()
                        .find(|((_, owned), s)| *s == sid && *owned == def.owned)
                    {
                        return self.lower_dyn_coerce(bc, expr, tid, def.owned, span);
                    }
                }
            }
        }
        self.shared_slice_operand(bc, op, target_ty, span)
    }

    fn lower_stmt(&mut self, bc: &mut BodyCtx, stmt: &HirStmt) {
        let span = Self::mir_span(stmt.span);
        match &stmt.kind {
            HirStmtKind::Let {
                is_mut,
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                // Save closures into local variables with zero heap allocation:
                // capturing closures stay in `bc.callbacks` (env passed as extra args),
                // non-capturing closures also bind a first-class `FuncRef` local.
                if let HirPatternKind::Binding { local, name, subpattern: None, .. } = &pattern.kind {
                    if !*is_mut {
                        if let Some(alias) = self.template_alias(bc, init) {
                            // The call chooses the concrete callback. Binding the alias
                            // itself needs no executable pointer or closure storage.
                            bc.template_aliases.insert(*local, alias);
                            return;
                        }
                    }
                    if let HirExprKind::Closure { params, body, .. } = &init.kind {
                        if let Some(Ty::Fn { params: fn_params, ret, .. }) =
                            self.check.expr_types.get(&init.id).cloned()
                        {
                            let param_tys: Vec<Type> = fn_params
                                .iter()
                                .map(|(mode, t)| {
                                    let inner = self.lower_checked_ty(t);
                                    t10::abi_param_ty(&self.module, *mode, inner)
                                })
                                .collect();
                            let by_refs: Vec<bool> = param_tys
                                .iter()
                                .map(|t| matches!(t, Type::Ref { .. }))
                                .collect();
                            let ret_ty = self.lower_checked_ty(&ret);
                            let (fid, extra_args) = self.synthesize_closure_callback(
                                bc,
                                "let_closure",
                                param_tys,
                                params,
                                ret_ty,
                                body,
                                span,
                                &by_refs,
                                true,
                            );
                            let is_non_capturing = extra_args.is_empty();
                            if !*is_mut || !is_non_capturing {
                                bc.callbacks.insert(*local, (fid, extra_args));
                            }
                            if is_non_capturing {
                                let ty = self.function_value_type(fid);
                                let ml = bc.func.add_local(name.clone(), ty, *is_mut, span);
                                bc.locals.insert(*local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(Operand::FuncRef(fid)),
                                    span,
                                });
                            }
                            return;
                        }
                    } else if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(src),
                    } = &init.kind
                    {
                        if segments.len() == 1 {
                            if let Some(entry) = bc.callbacks.get(src).cloned() {
                                let is_non_capturing = entry.1.is_empty();
                                if !*is_mut || !is_non_capturing {
                                    bc.callbacks.insert(*local, entry);
                                }
                                if !is_non_capturing {
                                    return;
                                }
                            }
                        }
                    } else if let (false, HirExprKind::Path { res: Resolution::Def(did), .. }) =
                        (*is_mut, &init.kind)
                    {
                        if let Some(fid) = self.named_function_value(init, *did) {
                            let ty = self.function_value_type(fid);
                            let ml = bc.func.add_local(name.clone(), ty, false, span);
                            bc.locals.insert(*local, ml);
                            bc.callbacks.insert(*local, (fid, Vec::new()));
                            bc.emit(Statement::Assign {
                                place: Place::local(ml),
                                rvalue: Rvalue::Use(Operand::FuncRef(fid)),
                                span,
                            });
                            return;
                        }
                    }
                }
                let ann_ty = ty.as_ref().map(|t| self.lower_hir_type(t));
                let init_op = if matches!(self.check.expr_types.get(&init.id), Some(Ty::VecList(_) | Ty::String))
                    && ann_ty.as_ref().is_some_and(Type::is_slice)
                {
                    Operand::Copy(self.as_view(bc, init, false, span))
                } else if *is_mut {
                    if let HirExprKind::MethodCall { base, method, args, .. } = &init.kind {
                        if method == "project" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
                            self.lower_columns_project(bc, base, args, true, span)
                        } else if let Some(ref target_ty) = ann_ty {
                            self.lower_expr_coerced(bc, init, target_ty, span)
                        } else {
                            self.lower_expr(bc, init)
                        }
                    } else if let Some(ref target_ty) = ann_ty {
                        self.lower_expr_coerced(bc, init, target_ty, span)
                    } else {
                        self.lower_expr(bc, init)
                    }
                } else if let Some(ref target_ty) = ann_ty {
                    self.lower_expr_coerced(bc, init, target_ty, span)
                } else {
                    self.lower_expr(bc, init)
                };
                let init_ty = ann_ty.unwrap_or_else(|| self.operand_ty(&bc.func, &init_op));
                let init_op = self.shared_slice_operand(bc, init_op, &init_ty, span);
                // An irrefutable pattern can inspect a borrowed enum without
                // materializing (and consuming) the complete discriminated value.
                if let Operand::Move(place) = &init_op {
                    if place.projections.contains(&Projection::Deref)
                        && !matches!(pattern.kind, HirPatternKind::Binding { subpattern: None, .. })
                    {
                        if let Some(fallback) = else_branch {
                            let fail = bc.func.add_block();
                            self.require_pattern(bc, place.clone(), &init_ty, pattern, fail);
                            let matched = bc.cur_block;
                            bc.cur_block = fail;
                            let _ = self.lower_block(bc, fallback);
                            bc.cur_block = matched;
                            bc.terminated = false;
                        }
                        self.bind_pattern_by_ref(bc, place.clone(), &init_ty, pattern, span);
                        return;
                    }
                }
                if let Some(fallback) = else_branch {
                    let tmp = bc.new_temp(init_ty.clone(), span);
                    if self.module.is_type_linear(&init_ty) {
                        self.module
                            .unpacked_linear_temps
                            .entry(bc.func.id)
                            .or_default()
                            .insert(tmp);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp), rvalue: Rvalue::Use(init_op), span,
                    });
                    let fail = bc.func.add_block();
                    self.require_pattern(bc, Place::local(tmp), &init_ty, pattern, fail);
                    let matched = bc.cur_block;
                    bc.cur_block = fail;
                    let _ = self.lower_block(bc, fallback);
                    bc.cur_block = matched;
                    bc.terminated = false;
                    self.bind_pattern_mir(bc, Place::local(tmp), &init_ty, pattern, span);
                    return;
                }
                match &pattern.kind {
                    HirPatternKind::Binding { local, name, subpattern, .. } => {
                        let is_ref = matches!(init_ty, Type::Ref { .. });
                        let ml = bc.func.add_local(name.clone(), init_ty, *is_mut, span);
                        bc.locals.insert(*local, ml);
                        if is_ref {
                            bc.is_ref_param.insert(ml, true);
                        } else {
                            t10::mark_moved_expr(bc, init);
                            t10::track_owned_local(&self.module, bc, ml);
                            self.track_conc_local(bc, self.check.expr_types.get(&init.id), ml);
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(ml),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                        if let Some(inner) = subpattern {
                            let ty = bc.func.locals[ml.index()].ty.clone();
                            self.bind_pattern_mir(bc, Place::local(ml), &ty, inner, span);
                        }
                    }
                    HirPatternKind::Wildcard => {
                        // An anonymous binding owns the initializer until scope
                        // exit just like a named let. Reuse its result slot.
                        if let Operand::Move(place) = init_op {
                            let result = &mut bc.func.locals[place.local.index()];
                            if place.projections.is_empty() && result.is_temporary && self.module.type_needs_drop(&result.ty) {
                                result.name = "_".to_owned();
                                result.is_temporary = false;
                            }
                        }
                    }
                    // The checker already proved every plain let irrefutable.
                    _ => {
                        let tmp = bc.new_temp(init_ty.clone(), span);
                        if self.module.is_type_linear(&init_ty) {
                            self.module
                                .unpacked_linear_temps
                                .entry(bc.func.id)
                                .or_default()
                                .insert(tmp);
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                        self.bind_pattern_mir(bc, Place::local(tmp), &init_ty, pattern, span);
                    }
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                if let HirExprKind::Path { res: Resolution::Local(id), .. } = &target.kind {
                    if bc.callbacks.contains_key(id) && !bc.locals.contains_key(id) {
                        self.unsupported_value(span, "cannot reassign a specialized callback");
                        return;
                    }
                }
                // Coerce inside each RHS branch, while the chosen array is still
                // available. Distinct array lengths share the same slice header.
                let slice = match (op, self.check.expr_types.get(&target.id)) {
                    (AssignOp::Assign, Some(ty @ Ty::Slice(_))) => match &target.kind {
                        HirExprKind::Path { res: Resolution::Local(id), .. } => bc
                            .locals
                            .get(id)
                            .map(|&local| self.place_ty(&bc.func, &Place::local(local))),
                        HirExprKind::Field { .. } | HirExprKind::FieldProject { .. } => {
                            Some(self.lower_checked_ty(ty))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                let rhs = match slice {
                    Some(ty @ Type::Slice { mutable: false, .. }) => self.lower_expr_coerced(bc, value, &ty, span),
                    _ => self.lower_expr(bc, value),
                };
                // Freeze a projected source before taking a mutable view of
                // the destination, e.g. rows[i].x = rows[j].y.
                let rhs = if matches!(&rhs, Operand::Copy(p) if !p.is_plain_local()) {
                    bc.value(self.operand_ty(&bc.func, &rhs), Rvalue::Use(rhs), span)
                } else { rhs };
                if let HirExprKind::Field { base, field, .. } = &target.kind {
                    if field.len() > 1 && matches!(self.check.expr_types.get(&base.id), Some(Ty::Vec(..))) {
                        if let Some(dst) = self.place_for_access(bc, base, true) {
                            self.assign_swizzle(bc, dst, field, *op, rhs, span);
                        }
                        return;
                    }
                }
                if let HirExprKind::Index { base, index } = &target.kind {
                    if matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
                        if let Some(cols_place) = self.place_for_access(bc, base, true) {
                            let raw_idx = self.lower_expr(bc, index);
                            let idx = self.coerce_u32_index(bc, raw_idx, span);
                            let final_op = match op {
                                AssignOp::Assign => rhs,
                                other => {
                                    let elem_ty = self.columns_elem_ty(&bc.func, &cols_place);
                                    let cur_op = bc.value(
                                        elem_ty.clone(),
                                        Rvalue::ColumnsGetAt {
                                            columns: cols_place.clone(),
                                            index: idx.clone(),
                                        },
                                        span,
                                    );
                                    let rhs_ty = self.operand_ty(&bc.func, &rhs);
                                    let source_ty = self.check.expr_types.get(&target.id);
                                    let bop = assign_op_to_binop(*other, &elem_ty, &rhs_ty);
                                    let rhs = if elem_ty.is_vec() && rhs_ty == Type::F32 && bop != BinOp::VecScale {
                                        vectors::splat(bc, rhs, &elem_ty, span)
                                    } else { rhs };
                                    emit_source_binary(bc, elem_ty, source_ty, bop, cur_op, rhs, span)
                                }
                            };
                            bc.emit(Statement::ColumnsSetAt {
                                columns: cols_place,
                                index: idx,
                                value: final_op,
                                span,
                            });
                        }
                        return;
                    }
                }
                if let Some(mut place) = self.place_for_access(bc, target, true) {
                    if let Type::Ref { mutable: true, inner } = self.place_ty(&bc.func, &place) {
                        let rhs_ty = self.operand_ty(&bc.func, &rhs);
                        if !matches!(rhs_ty, Type::Ref { .. }) && rhs_ty == *inner {
                            place = place.deref();
                        }
                    }
                    let final_op = match op {
                        AssignOp::Assign => rhs,
                        other => {
                            let cur_op = Operand::Copy(place.clone());
                            let cur_ty = self.place_ty(&bc.func, &place);
                            let rhs_ty = self.operand_ty(&bc.func, &rhs);
                            let source_ty = self.check.expr_types.get(&target.id);
                            if let (Some(Ty::Vec(..)), Type::Array(elem, n)) = (source_ty, &cur_ty) {
                                let bop = assign_op_to_binop(*other, elem, elem);
                                vectors::binary(bc, *elem.clone(), *n, bop, (cur_op, cur_ty), (rhs, rhs_ty), span)
                            } else {
                                let bop = assign_op_to_binop(*other, &cur_ty, &rhs_ty);
                                let rhs = if cur_ty.is_vec() && rhs_ty == Type::F32 && bop != BinOp::VecScale {
                                    vectors::splat(bc, rhs, &cur_ty, span)
                                } else { rhs };
                                emit_source_binary(bc, cur_ty, source_ty, bop, cur_op, rhs, span)
                            }
                        }
                    };
                    if *op == AssignOp::Assign {
                        let is_self_assign = place.is_plain_local()
                            && matches!(
                                &value.kind,
                                HirExprKind::Path { res: Resolution::Local(hl), .. }
                                    if bc.locals.get(hl) == Some(&place.local)
                            );
                        if is_self_assign {
                            return;
                        }
                        let pty = self.place_ty(&bc.func, &place);
                        if t10::t10_owned_contains(&self.module, &pty) {
                            t10::mark_moved_expr(bc, value);
                            let old_live = place.is_plain_local() && !bc.moved_owned.contains(&place.local);
                            if old_live || !place.is_plain_local() {
                                self.emit_t10_drop_place(bc, place.clone(), &pty, span);
                                if place.is_plain_local() {
                                    bc.moved_owned.remove(&place.local);
                                }
                            }
                        } else if place.is_plain_local() && bc.conc_locals.contains_key(&place.local) {
                            t10::mark_moved_expr(bc, value);
                            if !bc.moved_owned.contains(&place.local) {
                                let _ = self.emit_conc_drop_local(bc, place.local, span);
                            }
                            bc.moved_owned.remove(&place.local);
                        }
                    }
                    bc.emit(Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(final_op),
                        span,
                    });
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.lower_expr(bc, expr);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    fn lower_place(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Option<Place> {
        self.place_for_access(bc, expr, false)
    }

    fn place_for_access(&mut self, bc: &mut BodyCtx, expr: &HirExpr, mutable: bool) -> Option<Place> {
        // Validate the entire path before emitting code. A temporary base (e.g.
        // a constant array) takes the expression path, which evaluates its own indices.
        enum Step<'a> {
            Field(u32),
            VariantField(u32, u32),
            Index(&'a HirExpr, &'a HirExpr),
        }
        let mut steps = Vec::new();
        let mut cur = expr;
        let (local, override_deref) = loop {
            if let Some(&ml) = bc.row_overrides.get(&cur.id) {
                break (ml, true);
            }
            match &cur.kind {
                HirExprKind::Path { res: Resolution::Local(hl), .. } => break (*bc.locals.get(hl)?, false),
                HirExprKind::Field { base, field, .. } => {
                    let ty = self.check.expr_types.get(&base.id)?;
                    steps.push((Step::Field(self.field_idx_for_ty(ty, field)? as u32), cur));
                    cur = base;
                }
                HirExprKind::FieldProject { base, field_local, .. } => {
                    let (variant_index, idx, _) = self.resolve_comptime_proj(base, *field_local)?;
                    let step = match variant_index {
                        Some(vi) => Step::VariantField(vi, idx as u32),
                        None => Step::Field(idx as u32),
                    };
                    steps.push((step, cur));
                    cur = base;
                }
                HirExprKind::Index { base, index } => {
                    if matches!(index.kind, HirExprKind::Range { .. }) {
                        return None;
                    }
                    steps.push((Step::Index(base, index), cur));
                    cur = base;
                }
                _ if matches!(self.check.expr_types.get(&cur.id), Some(Ty::MutView(_) | Ty::View(_))) => {
                    let op = self.lower_expr(bc, cur);
                    let ty = self.operand_ty(&bc.func, &op);
                    let tmp = bc.new_temp(ty, Self::mir_span(cur.span));
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(op),
                        span: Self::mir_span(cur.span),
                    });
                    break (tmp, true);
                }
                _ => return None,
            }
        };
        self.record_view_width(bc, local, cur);
        let mut place = Place::local(local);
        if override_deref || bc.is_ref_param.get(&local).copied().unwrap_or(false) {
            place = place.deref();
        }
        // A projected parallel row has no storage for omitted fields.
        // Resolve the first field by its declaration index before applying
        // any remaining projections into the selected value.
        if let Type::Struct(id) = bc.func.locals[local.index()].ty {
            if let Some(fields) = self.t12.projected_rows.get(&id) {
                let Some((Step::Field(field), _)) = steps.last_mut() else {
                    self.unsupported_value(Self::mir_span(cur.span), "select a field of the partial column row");
                    return None;
                };
                let Some(position) = fields.iter().position(|i| i == field) else {
                    self.unsupported_value(Self::mir_span(expr.span), "field is absent from the column projection");
                    return None;
                };
                *field = position as u32;
            }
        }
        for (step, projected) in steps.into_iter().rev() {
            match step {
                Step::Field(i) => {
                    let ty = self.place_ty(&bc.func, &place);
                    if let Type::ColumnsView { mutable: vmut, elem_type, fields } = ty {
                        let span = Self::mir_span(projected.span);
                        let &fi = fields.get(i as usize)?;
                        let col_ty = self.column_field_ty(elem_type, fi);
                        let slice_ty = Type::Slice { mutable: vmut, elem: Box::new(col_ty) };
                        let tmp = bc.new_temp(slice_ty, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsViewField {
                                view: place,
                                field_pos: i,
                            },
                            span,
                        });
                        place = Place::local(tmp);
                    } else {
                        place = vectors::lane(place, &ty, i, bc, Self::mir_span(expr.span));
                    }
                }
                Step::VariantField(vi, i) => {
                    place = place.downcast(vi).field(i);
                }
                Step::Index(base_expr, index) => {
                    let span = Self::mir_span(index.span);
                    if let Some(map_ty) = self.check.expr_types.get(&base_expr.id).cloned() {
                        let inner_map = match &map_ty {
                            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                            other => other,
                        };
                        if matches!(inner_map, Ty::Map(..)) {
                            place = self.lower_map_index_place(bc, place, &map_ty, index, mutable, span);
                            continue;
                        }
                    }
                    let op = self.lower_expr(bc, index);
                    let idx = bc.new_temp(self.operand_ty(&bc.func, &op), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    if let Type::Table(id) = self.place_ty(&bc.func, &place) {
                        if self.module.table_types[id.index()].buffer.is_some() {
                            place = Place::local(self.buffer_view(bc, place, mutable, span));
                        }
                    }
                    place.projections.push(Projection::Index(idx));
                }
            }
            // A nested shared descriptor owns its stride independently of
            // the enclosing aggregate. Keep a write to the descriptor itself
            // on the original aggregate so it replaces the stored header.
            if (!mutable || projected.id != expr.id)
                && matches!(self.check.expr_types.get(&projected.id), Some(Ty::Slice(_) | Ty::Str))
            {
                let ty = self.place_ty(&bc.func, &place);
                if matches!(ty, Type::Slice { mutable: false, .. }) {
                    let span = Self::mir_span(projected.span);
                    let view = bc.new_temp(ty, span);
                    self.record_view_width(bc, view, projected);
                    bc.emit(Statement::Assign {
                        place: Place::local(view),
                        rvalue: Rvalue::Use(Operand::Copy(place)),
                        span,
                    });
                    place = Place::local(view);
                }
            }
        }
        Some(place)
    }

    fn field_idx_for_ty(&self, ty: &Ty, field: &str) -> Option<usize> {
        match ty {
            Ty::View(inner) | Ty::MutView(inner) => self.field_idx_for_ty(inner, field),
            Ty::Named(did, _) => {
                self.hir.structs.get(did)?.fields.iter().position(|f| f.name == field)
            }
            Ty::ColumnsView { fields, .. } => fields.iter().position(|f| f == field),
            Ty::Vec(_, _) => match field {
                "x" | "r" => Some(0),
                "y" | "g" => Some(1),
                "z" | "b" => Some(2),
                "w" | "a" => Some(3),
                _ => None,
            },
            Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => match field {
                "start" => Some(0),
                "len" => Some(1),
                _ => None,
            },
            Ty::DiffWitness(_) => match field {
                "tick" => Some(0),
                "left" => Some(1),
                "right" => Some(2),
                _ => None,
            },
            Ty::Tuple(_) => field.parse::<usize>().ok(),
            _ => None,
        }
    }

    fn lower_literal(&mut self, lit: &Literal, id: HirId, span: SrcSpan, negated: bool) -> ConstValue {
        let ty = self.check.expr_types.get(&id).unwrap_or(&Ty::Error);
        match lit {
            Literal::Bool(b) => ConstValue::Bool(*b),
            Literal::Int { text, suffix, base } => {
                let kind = match ty {
                    Ty::Int(t) => *t,
                    _ => suffix.as_deref().and_then(IntTy::from_suffix).unwrap_or(IntTy::I32),
                };
                // Parse the unsigned magnitude and apply the sign before
                // conversion, so -2^63 never needs a positive i64 temporary.
                let magnitude = u64::from_str_radix(&text.replace('_', ""), base.radix()).ok();
                if magnitude == Some(0) && matches!(ty, Ty::Float(FloatTy::F32)) {
                    return ConstValue::F32(if negated { -0.0 } else { 0.0 });
                }
                let value = magnitude.and_then(|m| {
                    let n = if negated { -i128::from(m) } else { i128::from(m) };
                    Some(match kind {
                        IntTy::Isize if self.check.pointer_width == PointerWidth::W64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::Usize if self.check.pointer_width == PointerWidth::W64 => ConstValue::U64(u64::try_from(n).ok()?),
                        IntTy::I8 => ConstValue::I32(i8::try_from(n).ok()?.into()),
                        IntTy::I16 => ConstValue::I32(i16::try_from(n).ok()?.into()),
                        IntTy::I32 | IntTy::Isize => ConstValue::I32(i32::try_from(n).ok()?),
                        IntTy::I64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::U8 => ConstValue::U32(u8::try_from(n).ok()?.into()),
                        IntTy::U16 => ConstValue::U32(u16::try_from(n).ok()?.into()),
                        IntTy::U32 | IntTy::Usize => ConstValue::U32(u32::try_from(n).ok()?),
                        IntTy::U64 => ConstValue::U64(u64::try_from(n).ok()?),
                    })
                });
                value.unwrap_or_else(|| {
                    self.diagnostics.push(
                        Diagnostic::error(format!("integer literal out of range for `{}`", kind.as_str()))
                            .with_code("E0319").with_primary(span, "cannot lower integer literal"),
                    );
                    ConstValue::Unit
                })
            }
            Literal::Float { text, suffix } => {
                let clean = text.replace('_', "");
                if suffix.as_deref() == Some("f64") || matches!(ty, Ty::Float(FloatTy::F64)) {
                    let value = clean.parse::<f64>().unwrap_or(0.0);
                    ConstValue::F64(if negated { -value } else { value })
                } else {
                    let value = clean.parse::<f32>().unwrap_or(0.0);
                    ConstValue::F32(if negated { -value } else { value })
                }
            }
            Literal::Char(c) => ConstValue::U32(*c as u32),
            Literal::String(_) | Literal::RawString { .. } => {
                self.diagnostics.push(Diagnostic::error("a string cannot be used as a scalar bound")
                    .with_code("E0323").with_primary(span, "expected a scalar"));
                ConstValue::Unit
            }
        }
    }

    fn integer_constant(&mut self, did: DefId) -> Option<ConstValue> {
        let c = self.hir.consts.get(&did)?;
        let n = c.integer?;
        Some(match self.lower_hir_type(&c.ty) {
            Type::I32 => ConstValue::I32(n as i32),
            Type::I64 => ConstValue::I64(n as i64),
            Type::U32 => ConstValue::U32(n as u32),
            Type::U64 => ConstValue::U64(n as u64),
            _ => return None,
        })
    }

    fn lower_constant(&mut self, bc: &mut BodyCtx, did: DefId) -> Operand {
        if let Some(value) = self.integer_constant(did) {
            return Operand::Const(value);
        }
        let value = self.hir.consts[&did].value.as_ref().expect("validated constant initializer");
        self.lower_expr(bc, value)
    }

    fn pattern_bound(&mut self, bc: &mut BodyCtx, bound: &HirPattern) -> Operand {
        match &bound.kind {
            HirPatternKind::Literal { lit, negated } => {
                Operand::Const(self.lower_literal(lit, bound.id, bound.span, *negated))
            }
            HirPatternKind::Path(Resolution::Def(did), _) if self.hir.consts.contains_key(did) => {
                self.lower_constant(bc, *did)
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("range patterns require numeric bounds")
                        .with_code("E0301").with_primary(bound.span, "expected a numeric constant"),
                );
                Operand::Const(ConstValue::Unit)
            }
        }
    }

    fn eval_const_value(&mut self, expr: &HirExpr) -> Option<ConstValue> {
        match &expr.kind {
            HirExprKind::Literal(l) => Some(self.lower_literal(l, expr.id, expr.span, false)),
            HirExprKind::Path { res: Resolution::Def(did), .. } => self.integer_constant(*did)
                .or_else(|| self.eval_const_value(self.hir.consts.get(did)?.value.as_ref()?)),
            HirExprKind::Unary { op: UnaryOp::Neg, expr: inner } => {
                if let HirExprKind::Literal(l @ Literal::Int { .. }) = &inner.kind {
                    return Some(self.lower_literal(l, inner.id, expr.span, true));
                }
                match self.eval_const_value(inner)? {
                    ConstValue::I32(v) => v.checked_neg().map(ConstValue::I32),
                    ConstValue::I64(v) => v.checked_neg().map(ConstValue::I64),
                    ConstValue::F32(v) => Some(ConstValue::F32(-v)),
                    ConstValue::F64(v) => Some(ConstValue::F64(-v)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn unsupported_value(&mut self, span: MirSpan, reason: &str) -> Operand {
        let src = SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end);
        self.diagnostics.push(Diagnostic::error(reason).with_code("E0323")
            .with_primary(src, "cannot lower this expression"));
        Operand::Const(ConstValue::Unit)
    }

    fn record_view_width(&self, bc: &mut BodyCtx, local: LocalId, expr: &HirExpr) {
        let width = match self.check.expr_types.get(&expr.id) {
            Some(Ty::Array(elem, _) | Ty::Slice(elem)) => {
                narrow_width(Some(&slime_check::ty::subst_ty(elem, &self.type_args)))
            }
            Some(Ty::Str) => Some(8),
            _ => None,
        };
        if let Some(bits) = width {
            bc.func.narrow_views.insert(local, bits);
        }
    }

    fn panic_with_cleanup(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        let start = bc.cur_block;
        self.emit_all_owned_drops(bc, span);
        bc.func.trap_cleanup.insert(start, bc.cur_block);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span,
        });
    }

    fn lower_expr(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Operand {
        let op = self.lower_expr_inner(bc, expr);
        if let Operand::Move(p) | Operand::Copy(p) = &op {
            if p.is_plain_local() {
                self.record_view_width(bc, p.local, expr);
            }
        }
        op
    }

    // Evaluate explicit initializers in source order. Only the final
    // aggregate uses declaration order. A failed `?` must leave later fields
    // untouched and the already-evaluated owners visible to MIR drop planning.
    fn named_operands(
        &mut self,
        bc: &mut BodyCtx,
        declared: &[slime_hir::HirField],
        fields: &[(String, HirExpr, SrcSpan)],
        record: Option<StructId>,
        rest: Option<&HirExpr>,
    ) -> Vec<Operand> {
        let mut slots = vec![None; declared.len()];
        for (name, expr, _) in fields {
            let Some(index) = declared.iter().position(|f| f.name == *name) else { continue };
            let field_fat_ty = record.and_then(|sid| {
                let fty = self.module.structs[sid.index()].fields[index].ty.clone();
                matches!(fty, Type::Struct(fs) if self.module.fat_ptr_structs.contains_key(&fs)).then_some(fty)
            });
            let mut value = if let Some(ref fty) = field_fat_ty {
                let v = self.lower_expr_coerced(bc, expr, fty, Self::mir_span(expr.span));
                t10::mark_moved_expr(bc, expr);
                v
            } else {
                let v = self.lower_expr(bc, expr);
                if record.is_some_and(|sid| t10::t10_owned_contains(&self.module, &self.module.structs[sid.index()].fields[index].ty)) {
                    t10::mark_moved_expr(bc, expr);
                }
                v
            };
            if bc.terminated { return Vec::new(); }
            // Place operands are lazy reads. Freeze the value before a later
            // initializer can mutate its source or move another field.
            if matches!(&value, Operand::Copy(p) | Operand::Move(p)
                if !p.is_plain_local() || !bc.func.locals[p.local.index()].is_temporary)
            {
                let span = Self::mir_span(expr.span);
                let temp = bc.new_temp(self.operand_ty(&bc.func, &value), span);
                bc.emit(Statement::Assign {
                    place: Place::local(temp), rvalue: Rvalue::Use(value), span,
                });
                value = self.read_place_op(&bc.func, Place::local(temp));
            }
            slots[index] = Some(value);
        }
        let base_local = if let Some(rest_expr) = rest {
            if slots.iter().any(Option::is_none) {
                let bval = self.lower_expr(bc, rest_expr);
                if bc.terminated { return Vec::new(); }
                let bty = self.operand_ty(&bc.func, &bval);
                let bspan = Self::mir_span(rest_expr.span);
                let tmp = bc.new_temp(bty, bspan);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(bval),
                    span: bspan,
                });
                Some(tmp)
            } else {
                None
            }
        } else {
            None
        };
        let mut operands = Vec::with_capacity(slots.len());
        for (index, (field, slot)) in declared.iter().zip(slots).enumerate() {
            let value = if let Some(value) = slot {
                value
            } else if let Some(b_lid) = base_local {
                let mut bp = Place::local(b_lid);
                if matches!(self.place_ty(&bc.func, &bp), Type::Ref { .. }) {
                    bp = bp.deref();
                }
                self.read_place_op(&bc.func, bp.field(index as u32))
            } else if let Some(expr) = &field.default {
                self.lower_expr(bc, expr)
            } else if let Some(sid) = record {
                default_const_for_type(&self.module.structs[sid.index()].fields[index].ty)
            } else {
                default_const_for_type(&self.lower_hir_type(&field.ty))
            };
            if bc.terminated { return Vec::new(); }
            operands.push(value);
        }
        operands
    }

    fn lower_expr_inner(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Operand {
        let span = Self::mir_span(expr.span);
        if let Some(&ml) = bc.row_overrides.get(&expr.id) {
            let mut p = Place::local(ml);
            if bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                p = p.deref();
            }
            return self.read_place_op(&bc.func, p);
        }
        match &expr.kind {
            HirExprKind::Literal(Literal::String(value) | Literal::RawString { value, .. }) => {
                let slice = bc.value(text_type(), Rvalue::StaticBytes(value.as_bytes().to_vec()), span);
                if self.check.is_coerced_string_literal(expr.id) {
                    let sp = bc.new_temp(text_type(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(sp),
                        rvalue: Rvalue::Use(slice),
                        span,
                    });
                    self.copy_str_to_string(bc, &Place::local(sp), span)
                } else {
                    slice
                }
            }
            HirExprKind::Literal(lit) => {
                Operand::Const(self.lower_literal(lit, expr.id, expr.span, false))
            }
            HirExprKind::Path { res, .. } => match res {
                Resolution::Local(hl) => {
                    if let Some(&ml) = bc.locals.get(hl) {
                        if matches!(bc.func.locals[ml.index()].ty, Type::Struct(id) if self.t12.projected_rows.contains_key(&id)) {
                            return self.unsupported_value(span, "select a field of the partial column row");
                        }
                        let is_view_expr = matches!(
                            self.check.expr_types.get(&expr.id),
                            Some(Ty::View(_) | Ty::MutView(_))
                        );
                        let mut p = Place::local(ml);
                        if !is_view_expr
                            && bc.is_ref_param.get(&ml).copied().unwrap_or(false)
                        {
                            p = p.deref();
                        }
                        self.read_place_op(&bc.func, p)
                    } else if let Some(alias) = bc.template_aliases.get(hl) {
                        let Some(fid) = self.named_function_instance(alias.reference, alias.definition, false) else {
                            return self.unsupported_value(span, "cannot specialize this function value");
                        };
                        let ty = self.function_value_type(fid);
                        bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
                    } else if let Some((fid, captures)) = bc.callbacks.get(hl) {
                        if !captures.is_empty() {
                            return self.unsupported_value(span, "a callback with a captured environment cannot become a function pointer");
                        }
                        let fid = *fid;
                        let ty = self.function_value_type(fid);
                        bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
                    } else {
                        Operand::Const(ConstValue::Unit)
                    }
                }
                Resolution::Def(did) if self.hir.consts.contains_key(did) => self.lower_constant(bc, *did),
                Resolution::Def(did) if matches!(self.check.expr_types.get(&expr.id), Some(Ty::Fn { .. })) => {
                    let Some(fid) = self.named_function_value(expr, *did) else {
                        return self.unsupported_value(span, "cannot specialize this function value");
                    };
                    let ty = self.function_value_type(fid);
                    bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
                }
                Resolution::Def(_) => Operand::Const(ConstValue::Unit),
                Resolution::Variant(_, vidx) => {
                    if let Some(eid) = self.enum_for_expr(expr.id) {
                        let tmp = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: *vidx as u32,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        self.read_place_op(&bc.func, Place::local(tmp))
                    } else {
                        Operand::Const(ConstValue::Unit)
                    }
                }
                Resolution::Builtin(BuiltinSym::None) => {
                    let inner = self
                        .check
                        .expr_types
                        .get(&expr.id)
                        .and_then(|t| match t {
                            Ty::Option(i) => Some(self.lower_checked_ty(i)),
                            _ => None,
                        })
                        .unwrap_or(Type::I32);
                    let eid = self.ensure_option_enum(inner);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: 0,
                            },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                Resolution::TypeParam(idx, _) => {
                    if let Some(Ty::ConstVal(n)) = self.type_args.get(*idx as usize) {
                        if self.check.pointer_width == PointerWidth::W64 {
                            Operand::Const(ConstValue::U64(*n as u64))
                        } else {
                            Operand::Const(ConstValue::U32(*n as u32))
                        }
                    } else {
                        self.unsupported_value(span, "unresolved const generic parameter")
                    }
                }
                _ => self.unsupported_value(span, "unresolved value path"),
            },
            HirExprKind::EnumShorthand { name, args } => {
                let Some(chk_ty) = self.check.expr_types.get(&expr.id).cloned() else {
                    return Operand::Const(ConstValue::Unit);
                };
                let (eid, vidx) = match chk_ty {
                    Ty::Named(enum_did, args) => {
                        let Some(eid) = self.enum_instance(enum_did, &args) else {
                            return self.unsupported_value(span, "missing concrete enum type");
                        };
                        let vidx = self.hir.enums[&enum_did]
                            .variants
                            .iter()
                            .position(|v| v.name == *name)
                            .unwrap_or(0) as u32;
                        (eid, vidx)
                    }
                    Ty::Option(inner) => {
                        let inner_ty = self.lower_checked_ty(&inner);
                        let eid = self.ensure_option_enum(inner_ty);
                        let vidx = if name == "Some" { 1u32 } else { 0u32 };
                        (eid, vidx)
                    }
                    Ty::Result(ok, err) => {
                        let ok_ty = self.lower_checked_ty(&ok);
                        let err_ty = self.lower_checked_ty(&err);
                        let eid = self.ensure_result_enum(ok_ty, err_ty);
                        let vidx = if name == "Err" { 1u32 } else { 0u32 };
                        (eid, vidx)
                    }
                    _ => return Operand::Const(ConstValue::Unit),
                };
                let operands: Vec<Operand> = args
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .collect();
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id: eid,
                            variant: vidx,
                        },
                        operands,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::Range { start: Some(lo), end: Some(hi), inclusive } => {
                self.range_literal(bc, lo, hi, *inclusive, span)
            }
            HirExprKind::Tuple(elems) => {
                if elems.is_empty() {
                    return Operand::Const(ConstValue::Unit);
                }
                let ops: Vec<Operand> = elems.iter().map(|e| self.lower_expr(bc, e)).collect();
                let tys: Vec<Type> = ops.iter().map(|o| self.operand_ty(&bc.func, o)).collect();
                let tmp = bc.new_temp(Type::Tuple(tys), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::Array(elems) => {
                if self.check.is_coerced_vec_literal(expr.id) {
                    let elem_chk = match self.check.expr_types.get(&expr.id).cloned() {
                        Some(Ty::VecList(inner)) => slime_check::ty::subst_ty(&inner, &self.type_args),
                        _ => return Operand::Const(ConstValue::Unit),
                    };
                    let ety = self.lower_checked_ty(&elem_chk);
                    let (etid, tid) = self.buffer_for_elem(ety);
                    let cap = Operand::Const(ConstValue::U32(elems.len().max(1) as u32));
                    let tmp = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::TableNew { table_id: tid, capacity: cap },
                        span,
                    });
                    for e in elems {
                        let v = self.lower_expr(bc, e);
                        t10::mark_moved_expr(bc, e);
                        let _ = bc.value(
                            Type::Handle(tid),
                            Rvalue::TableInsert { table: Place::local(tmp), value: v },
                            span,
                        );
                    }
                    return Operand::Move(Place::local(tmp));
                }
                let ops: Vec<Operand> = elems.iter().map(|e| self.lower_expr(bc, e)).collect();
                let ety = if let Some(first) = ops.first() {
                    self.operand_ty(&bc.func, first)
                } else if let Some(Ty::Array(inner, _) | Ty::Slice(inner)) =
                    self.check.expr_types.get(&expr.id).cloned()
                {
                    self.lower_checked_ty(&inner)
                } else {
                    Type::I32
                };
                let arr_ty = Type::Array(Box::new(ety.clone()), ops.len() as u32);
                let tmp = bc.new_temp(arr_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(ety),
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::ArrayRepeat { value, const_len, .. } => {
                let v = self.lower_expr(bc, value);
                let ety = self.operand_ty(&bc.func, &v);
                let len = const_len
                    .or_else(|| {
                        if let Some((idx, _)) = self.hir.array_const_params.get(&expr.id) {
                            return match self.type_args.get(*idx as usize) {
                                Some(Ty::ConstVal(k)) => Some(*k),
                                _ => None,
                            };
                        }
                        let cexpr = self.hir.array_const_exprs.get(&expr.id)?;
                        match cexpr.eval(&|idx| match self.type_args.get(idx as usize) {
                            Some(Ty::ConstVal(k)) => Some(*k),
                            _ => None,
                        }) {
                            Ok(Some(k)) => Some(k),
                            Ok(None) => None,
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("invalid array length `{}`: {reason}", cexpr.display()))
                                        .with_code("E0320"),
                                );
                                None
                            }
                        }
                    })
                    .unwrap_or(0);
                let ops = vec![v; len];
                let tmp = bc.new_temp(Type::Array(Box::new(ety.clone()), len as u32), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(ety),
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::StructLit { res, fields, rest, .. } => match res {
                Resolution::Def(did) => {
                    let sid = if let Some(&sid) = self.struct_map.get(did) {
                        sid
                    } else if let Some(Ty::Named(id, args)) = self.check.expr_types.get(&expr.id) {
                        let Type::Struct(sid) = self.specialize_struct(*id, args) else {
                            return Operand::Const(ConstValue::Unit);
                        };
                        sid
                    } else {
                        return self.unsupported_value(span, "missing concrete struct type");
                    };
                    let declared = self.hir.structs[did].fields.clone();
                    let ops = self.named_operands(bc, &declared, fields, Some(sid), rest.as_deref());
                    if bc.terminated { return Operand::Const(ConstValue::Unit); }
                    let tmp = bc.new_temp(Type::Struct(sid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Struct(sid),
                            operands: ops,
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                Resolution::Variant(enum_did, vidx) => {
                    let Some(eid) = self.enum_for_expr(expr.id) else {
                        return self.unsupported_value(span, "missing concrete enum type");
                    };
                    let ops = match &self.hir.enums[enum_did].variants[*vidx].kind {
                        HirVariantKind::Struct(declared) => self.named_operands(bc, &declared.clone(), fields, None, rest.as_deref()),
                        _ => Vec::new(),
                    };
                    if bc.terminated { return Operand::Const(ConstValue::Unit); }
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: *vidx as u32,
                            },
                            operands: ops,
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                _ => self.unsupported_value(span, "unsupported record constructor"),
            },
            HirExprKind::Unary { op, expr: inner } => {
                if *op == UnaryOp::Neg {
                    if let Some(v) = self.lower_op_trait_call(bc, expr.id, inner, &[], "neg", span) {
                        return v;
                    }
                }
                if let (UnaryOp::Neg, HirExprKind::Literal(lit @ Literal::Int { .. })) = (op, &inner.kind) {
                    return Operand::Const(self.lower_literal(lit, inner.id, expr.span, true));
                }
                let operand = self.lower_expr(bc, inner);
                let ty = self.operand_ty(&bc.func, &operand);
                let uop = match op {
                    UnaryOp::Neg if ty.is_float() => UnOp::FNeg,
                    UnaryOp::Neg if ty.is_vec() => UnOp::VecNeg,
                    UnaryOp::Neg => UnOp::CheckedNeg,
                    UnaryOp::Not => UnOp::Not,
                    UnaryOp::BitNot => UnOp::BitNot,
                };
                let source = self.check.expr_types.get(&inner.id);
                if let (Some(Ty::Vec(..)), Type::Array(elem, n)) = (source, &ty) {
                    return vectors::unary(bc, *elem.clone(), *n, uop, operand, span);
                }
                let result = scalar_unary(bc, ty, uop, operand, span);
                match uop {
                    UnOp::CheckedNeg => check_source_width(bc, source, result, span),
                    UnOp::BitNot => wrap_to_source_width(bc, source, result, span),
                    _ => result,
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                if *op == BinaryOp::And || *op == BinaryOp::Or {
                    return self.lower_short_circuit(bc, expr, span);
                }
                if let Some(mname) = match op {
                    BinaryOp::Add => Some("add"),
                    BinaryOp::Sub => Some("sub"),
                    BinaryOp::Mul => Some("mul"),
                    BinaryOp::Div => Some("div"),
                    _ => None,
                } {
                    if let Some(v) = self.lower_op_trait_call(bc, expr.id, lhs, &[rhs], mname, span) {
                        return v;
                    }
                }
                let l_chk = self.effective_expr_ty(lhs);
                let r_chk = self.effective_expr_ty(rhs);
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    // Comparing against None only observes the discriminant.
                    // Never clone, move or compare the possibly owned payload.
                    let none = |expr: &HirExpr| matches!(expr.kind, HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::None), ..
                    });
                    let option = if none(rhs) && matches!(l_chk, Some(Ty::Option(_))) {
                        Some(lhs)
                    } else if none(lhs) && matches!(r_chk, Some(Ty::Option(_))) {
                        Some(rhs)
                    } else {
                        None
                    };
                    if let Some(option) = option {
                        let value = self.lower_expr(bc, option);
                        return enum_tag_is(bc, value, u32::from(*op == BinaryOp::Ne), span);
                    }
                }
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge)
                    && matches!(
                        (l_chk.as_ref(), r_chk.as_ref()),
                        (Some(Ty::String | Ty::Str), Some(Ty::Str | Ty::String))
                    )
                {
                    let l_view = self.as_view(bc, lhs, false, span);
                    let r_view = self.as_view(bc, rhs, false, span);
                    if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                        return self.aggregate_eq(
                            bc,
                            Operand::Copy(l_view),
                            Operand::Copy(r_view),
                            &text_type(),
                            Some(&Ty::Str),
                            *op == BinaryOp::Eq,
                            span,
                        );
                    }
                    let cmp = self.str_cmp_operand(bc, &l_view, &r_view, span);
                    let bop = match op {
                        BinaryOp::Lt => BinOp::Lt,
                        BinaryOp::Le => BinOp::Le,
                        BinaryOp::Gt => BinOp::Gt,
                        _ => BinOp::Ge,
                    };
                    return bc.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: bop,
                            lhs: cmp,
                            rhs: Operand::Const(ConstValue::I32(0)),
                        },
                        span,
                    );
                }
                let l = self.lower_expr(bc, lhs);
                let r = self.lower_expr(bc, rhs);
                let lty = self.operand_ty(&bc.func, &l);
                let rty = self.operand_ty(&bc.func, &r);
                if *op == BinaryOp::Mul {
                    if let Some(Ty::Mat(n @ (2 | 3))) = self.check.expr_types.get(&lhs.id) {
                        if rty == vector_shape(*n as usize).1 || rty == lty {
                            return self.matrix_product(bc, *n as usize, l, r, span);
                        }
                    }
                }
                if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) &&
                    matches!(self.check.expr_types.get(&expr.id), Some(Ty::Vec(slime_check::VecElem::I32 | slime_check::VecElem::U32, _))) {
                    let (elem, count) = match (&lty, &rty) {
                        (Type::Array(elem, n), _) | (_, Type::Array(elem, n)) => (*elem.clone(), *n),
                        _ => unreachable!("checked integer vector operands"),
                    };
                    return vectors::binary(bc, elem.clone(), count, binop_for_types(*op, &elem), (l, lty), (r, rty), span);
                }
                if *op == BinaryOp::BitXor && lty == Type::Bool && rty == Type::Bool {
                    return bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ne, lhs: l, rhs: r }, span);
                }
                let (bop, res_ty) = match op {
                    BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                            && lty == rty
                            && matches!(lty, Type::Enum(_) | Type::Struct(_) | Type::Tuple(_) | Type::Array(..) | Type::Slice { mutable: false, .. })
                        {
                            if self.recursive_comparison(&lty, &mut Vec::new()) {
                                return self.unsupported_value(span, "recursive collection equality needs a comparison function");
                            }
                            return self.aggregate_eq(bc, l, r, &lty, l_chk.as_ref(), *op == BinaryOp::Eq, span);
                        }
                        let b = match op {
                            BinaryOp::Eq => BinOp::Eq,
                            BinaryOp::Ne => BinOp::Ne,
                            BinaryOp::Lt => BinOp::Lt,
                            BinaryOp::Le => BinOp::Le,
                            BinaryOp::Gt => BinOp::Gt,
                            _ => BinOp::Ge,
                        };
                        (b, Type::Bool)
                    }
                    BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Vec4 => {
                        (BinOp::MatVecMul, Type::Vec4)
                    }
                    BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Mat4 => {
                        (BinOp::MatMul, Type::Mat4)
                    }
                    BinaryOp::Mul if lty.is_vec() && rty.is_float() => (BinOp::VecScale, lty.clone()),
                    BinaryOp::Mul if lty.is_float() && rty.is_vec() => {
                        let tmp = bc.new_temp(rty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::BinaryOp {
                                op: BinOp::VecScale,
                                lhs: r,
                                rhs: l,
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Div
                        if (lty.is_vec() && rty == Type::F32) || (lty == Type::F32 && rty.is_vec()) =>
                    {
                        let (lhs, rhs, ty) = if lty.is_vec() {
                            (l, vectors::splat(bc, r, &lty, span), lty)
                        } else {
                            (vectors::splat(bc, l, &rty, span), r, rty)
                        };
                        let op = binop_for_types(*op, &ty);
                        return bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
                    }
                    _ => {
                        let b = binop_for_types(*op, &lty);
                        (b, lty.clone())
                    }
                };
                emit_source_binary(bc, res_ty, self.check.expr_types.get(&lhs.id), bop, l, r, span)
            }
            HirExprKind::Try(inner) => {
                let op = self.lower_expr(bc, inner);
                let inner_ty = self.operand_ty(&bc.func, &op);
                let Type::Enum(eid) = inner_ty else {
                    return op;
                };
                let tmp = bc.new_temp(inner_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                let tag = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tag),
                    rvalue: Rvalue::EnumTag(Place::local(tmp)),
                    span,
                });
                let is_result = self.module.enums[eid.index()]
                    .variants
                    .first()
                    .is_some_and(|v| v.name == "Ok");
                let ok_tag = if is_result { 0u32 } else { 1u32 };
                let err_tag = if is_result { 1u32 } else { 0u32 };
                let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(Type::Unit);
                let ok_out = bc.new_temp(ok_ty, span);

                let ok_bb = bc.func.add_block();
                let err_bb = bc.func.add_block();
                let merge_bb = bc.func.add_block();

                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag)),
                    targets: vec![(ok_tag as u64, ok_bb)],
                    otherwise: err_bb,
                    span,
                });

                // Error early-return path
                bc.cur_block = err_bb;
                let ret_ty = bc.func.ret_ty.clone();
                if let Type::Enum(ret_eid) = ret_ty {
                    let mut err_ops = Vec::new();
                    if is_result {
                        let raw_err = self.read_place_op(
                            &bc.func,
                            Place::local(tmp).downcast(err_tag).field(0),
                        );
                        let converted_err = if let Some(&from_did) = self
                            .check
                            .try_from_impls
                            .as_deref()
                            .and_then(|m| m.get(&expr.id))
                        {
                            if let Some(from_fid) = self.lookup_func(&from_did) {
                                let dst_ty = self.module.functions[from_fid.index()].ret_ty.clone();
                                let arg_op = if let Some(Type::Ref { mutable, inner }) = self
                                    .module
                                    .functions[from_fid.index()]
                                    .locals
                                    .first()
                                    .map(|l| l.ty.clone())
                                {
                                    let p = Place::local(tmp).downcast(err_tag).field(0);
                                    bc.value(
                                        Type::Ref { mutable, inner },
                                        Rvalue::Borrow { mutable, place: p },
                                        span,
                                    )
                                } else {
                                    raw_err
                                };
                                let c_tmp = bc.new_temp(dst_ty, span);
                                let c_next = bc.func.add_block();
                                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                                    callee: Operand::FuncRef(from_fid),
                                    args: vec![arg_op],
                                    dst: Some(Place::local(c_tmp)),
                                    next: c_next,
                                    span,
                                });
                                bc.cur_block = c_next;
                                self.read_place_op(&bc.func, Place::local(c_tmp))
                            } else {
                                raw_err
                            }
                        } else {
                            raw_err
                        };
                        err_ops.push(converted_err);
                    }
                    let ret_tmp = bc.new_temp(Type::Enum(ret_eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(ret_tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: ret_eid,
                                variant: err_tag,
                            },
                            operands: err_ops,
                        },
                        span,
                    });
                    self.emit_all_owned_drops(bc, span);
                    let ret_val = self.read_place_op(&bc.func, Place::local(ret_tmp));
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                        value: ret_val,
                        span,
                    });
                } else {
                    self.panic_with_cleanup(bc, span);
                }

                // Success path
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(ok_out),
                    rvalue: Rvalue::Use(self.read_place_op(
                        &bc.func,
                        Place::local(tmp).downcast(ok_tag).field(0),
                    )),
                    span,
                });
                bc.func.block_mut(ok_bb).set_term(Terminator::Goto(merge_bb));

                bc.cur_block = merge_bb;
                bc.terminated = false;
                self.read_place_op(&bc.func, Place::local(ok_out))
            }
            HirExprKind::Field { base, field, .. } => {
                if let Some(v) = self.comptime_field_value(bc, base, field, span) {
                    return v;
                }
                if field == "BufferTooSmall"
                    && matches!(self.check.expr_types.get(&base.id), Some(Ty::TypeRef(t)) if **t == Ty::FmtError)
                {
                    return Operand::Const(ConstValue::U32(0));
                }
                if let Some(Ty::TypeRef(t)) = self.check.expr_types.get(&base.id) {
                    if let Some(code) = t.error_code(field) {
                        return Operand::Const(ConstValue::U32(code));
                    }
                    match t.as_ref() {
                        Ty::RecvState(inner) if matches!(field.as_str(), "Empty" | "Closed") => {
                            let ty = self.lower_checked_ty(inner);
                            let eid = self.ensure_chan_enum(0, ty);
                            let variant = if field == "Empty" { 1 } else { 2 };
                            let tmp = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant }, operands: Vec::new() },
                                span,
                            });
                            return Operand::Move(Place::local(tmp));
                        }
                        Ty::SendOwnedResult(inner) if field == "Ok" => {
                            let ty = self.lower_checked_ty(inner);
                            let eid = self.ensure_chan_enum(1, ty);
                            let tmp = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                                span,
                            });
                            return Operand::Move(Place::local(tmp));
                        }
                        Ty::RecvWaitResult(inner) if matches!(field.as_str(), "Closed" | "TimedOut" | "Cancelled") => {
                            let ty = self.lower_checked_ty(inner);
                            let eid = self.ensure_chan_enum(2, ty);
                            let variant = match field.as_str() { "Closed" => 1, "TimedOut" => 2, _ => 3 };
                            let tmp = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant }, operands: Vec::new() },
                                span,
                            });
                            return Operand::Move(Place::local(tmp));
                        }
                        Ty::SendWaitResult(inner) if field == "Ok" => {
                            let ty = self.lower_checked_ty(inner);
                            let eid = self.ensure_chan_enum(3, ty);
                            let tmp = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                                span,
                            });
                            return Operand::Move(Place::local(tmp));
                        }
                        Ty::WaitEvent(inner) if field == "TimeUp" => {
                            let ty = self.lower_checked_ty(inner);
                            let eid = self.ensure_chan_enum(4, ty);
                            let tmp = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 3 }, operands: Vec::new() },
                                span,
                            });
                            return Operand::Move(Place::local(tmp));
                        }
                        _ => {}
                    }
                }
                let bty_chk = self
                    .check
                    .expr_types
                    .get(&base.id)
                    .cloned()
                    .unwrap_or(Ty::Error);
                // Multi-component vector swizzle read (`c.rgb`, `p.xy`).
                if matches!(bty_chk, Ty::Vec(_, _)) && field.len() > 1 {
                    let b_op = self.lower_expr(bc, base);
                    let b_ty = self.operand_ty(&bc.func, &b_op);
                    let tmp = bc.new_temp(b_ty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(b_op),
                        span,
                    });
                    let lanes: Vec<Operand> = field
                        .chars()
                        .map(swizzle_lane)
                        .map(|i| Operand::Copy(vectors::lane(Place::local(tmp), &b_ty, i, bc, span)))
                        .collect();
                    let (kind, out_ty) = vectors::shape(&b_ty, lanes.len());
                    let out = bc.new_temp(out_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind,
                            operands: lanes,
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                if matches!(bty_chk, Ty::ColumnsView { .. }) {
                    if let Some(place) = self.lower_place(bc, base) {
                        if let Type::ColumnsView { mutable, elem_type, fields } = self.place_ty(&bc.func, &place) {
                            let elem = self.module.table_types[elem_type.index()].elem_ty.clone();
                            let cols = self.module.soa_columns_for(&elem);
                            if let Some(pos) = fields.iter().position(|&fi| cols.get(fi as usize).is_some_and(|(n, _)| n == field)) {
                                let fi = fields[pos];
                                let col_ty = cols[fi as usize].1.clone();
                                let slice_ty = Type::Slice { mutable, elem: Box::new(col_ty) };
                                let tmp = bc.new_temp(slice_ty, span);
                                bc.emit(Statement::Assign {
                                    place: Place::local(tmp),
                                    rvalue: Rvalue::ColumnsViewField { view: place, field_pos: pos as u32 },
                                    span,
                                });
                                return Operand::Copy(Place::local(tmp));
                            }
                        }
                    }
                }
                let prior_diagnostics = self.diagnostics.len();
                if let Some(place) = self.lower_place(bc, expr) {
                    return self.read_place_op(&bc.func, place);
                }
                if self.diagnostics.len() != prior_diagnostics {
                    return Operand::Const(ConstValue::Unit);
                }
                let b_op = self.lower_expr(bc, base);
                let b_ty = self.operand_ty(&bc.func, &b_op);
                let tmp = bc.new_temp(b_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(b_op),
                    span,
                });
                let (place, eff_ty) = if let Type::Ref { inner, .. } = &b_ty {
                    (Place::local(tmp).deref(), inner.as_ref())
                } else {
                    (Place::local(tmp), &b_ty)
                };
                let idx = self.field_idx_for_ty(&bty_chk, field).unwrap_or(0) as u32;
                Operand::Copy(vectors::lane(place, eff_ty, idx, bc, span))
            }
            HirExprKind::Index { base, index } => {
                if let Some(v) = self.lower_op_trait_call(bc, expr.id, base, &[index], "index", span) {
                    return v;
                }
                if matches!(index.kind, HirExprKind::Range { .. }) {
                    return self.lower_range_view(bc, base, index, span);
                }
                if matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
                    if let Some(cols_place) = self.lower_place(bc, base) {
                        let raw_idx = self.lower_expr(bc, index);
                        let idx = self.coerce_u32_index(bc, raw_idx, span);
                        let elem_ty = self.columns_elem_ty(&bc.func, &cols_place);
                        return bc.value(
                            elem_ty,
                            Rvalue::ColumnsGetAt {
                                columns: cols_place,
                                index: idx,
                            },
                            span,
                        );
                    }
                }
                if let Some(place) = self.lower_place(bc, expr) {
                    return self.read_place_op(&bc.func, place);
                }
                let b_op = self.lower_expr(bc, base);
                let i_op = self.lower_expr(bc, index);
                let i_ty = self.operand_ty(&bc.func, &i_op);
                let owner = self.materialize_temporary(bc, base, b_op, span);
                let i_tmp = bc.new_temp(i_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(i_tmp),
                    rvalue: Rvalue::Use(i_op),
                    span,
                });
                let storage = if matches!(self.check.expr_types.get(&base.id), Some(Ty::VecList(_))) {
                    Place::local(self.buffer_view(bc, owner, false, span))
                } else { owner };
                if self.place_ty(&bc.func, &storage).is_slice() {
                    slices::check_temporary_index(bc, &storage, i_tmp, span);
                }
                self.read_place_op(&bc.func, storage.index(i_tmp))
            }
            HirExprKind::Block(b) => self
                .lower_block(bc, b)
                .unwrap_or(Operand::Const(ConstValue::Unit)),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if let Some(taken) = self.eval_comptime_bool(cond) {
                    return if taken {
                        self.lower_block(bc, then_branch)
                            .unwrap_or(Operand::Const(ConstValue::Unit))
                    } else if let Some(eb) = else_branch {
                        self.lower_expr(bc, eb)
                    } else {
                        Operand::Const(ConstValue::Unit)
                    };
                }
                self.lower_if_expr(
                    bc,
                    expr.id,
                    cond,
                    then_branch,
                    else_branch.as_deref(),
                    None,
                    span,
                )
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.lower_match(bc, scrutinee, arms, expr.id, None, span)
            }
            HirExprKind::While { cond, body } => {
                let head_bb = bc.func.add_block();
                let body_bb = bc.func.add_block();
                let exit_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                bc.cur_block = head_bb;
                let c_op = self.lower_expr(bc, cond);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: c_op,
                    then_block: body_bb,
                    else_block: exit_bb,
                    span,
                });
                bc.loop_stack.push(LoopFrame::new(exit_bb, head_bb, None));
                bc.cur_block = body_bb;
                bc.terminated = false;
                let _ = self.lower_block(bc, body);
                if !bc.terminated {
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                }
                bc.loop_stack.pop();
                bc.cur_block = exit_bb;
                bc.terminated = false;
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Loop(body) => {
                let body_bb = bc.func.add_block();
                let exit_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
                let ty = self.check.expr_types.get(&expr.id).cloned().unwrap_or(Ty::Unit);
                let result_ty = self.lower_checked_ty(&ty);
                let result = (result_ty != Type::Unit).then(|| bc.new_temp(result_ty, span));
                bc.loop_stack.push(LoopFrame { exit: exit_bb, resume: body_bb, writeback: None, result });
                bc.cur_block = body_bb;
                bc.terminated = false;
                let _ = self.lower_block(bc, body);
                if !bc.terminated {
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
                }
                bc.loop_stack.pop();
                bc.cur_block = exit_bb;
                bc.terminated = matches!(ty, Ty::Never);
                result.map(|local| self.read_place_op(&bc.func, Place::local(local)))
                    .unwrap_or(Operand::Const(ConstValue::Unit))
            }
            HirExprKind::For {
                binders,
                iter,
                body,
            } => self.lower_for(bc, binders, iter, body, span),
            HirExprKind::Break(value) => {
                if let Some(frame) = bc.loop_stack.last().cloned() {
                    if let Some(expr) = value {
                        let operand = self.lower_expr(bc, expr);
                        if bc.terminated { return Operand::Const(ConstValue::Unit); }
                        if let Some(result) = frame.result {
                            bc.emit(Statement::Assign {
                                place: Place::local(result), rvalue: Rvalue::Use(operand), span,
                            });
                        }
                    }
                    let exit_bb = frame.exit;
                    if let Some(ref w) = frame.writeback {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(exit_bb));
                    bc.terminated = true;
                }
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Continue => {
                if let Some(frame) = bc.loop_stack.last() {
                    let cont_bb = frame.resume;
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(cont_bb));
                    bc.terminated = true;
                }
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Return(val) => {
                let ret_ty = bc.func.ret_ty.clone();
                let v = val
                    .as_ref()
                    .map(|e| {
                        let op = if ret_ty == Type::Unit {
                            let _ = self.lower_expr(bc, e);
                            Operand::Const(ConstValue::Unit)
                        } else {
                            self.lower_expr_coerced(bc, e, &ret_ty, span)
                        };
                        t10::mark_moved_expr(bc, e);
                        op
                    })
                    .unwrap_or(Operand::Const(if bc.task_worker {
                        ConstValue::I32(0)
                    } else {
                        ConstValue::Unit
                    }));
                let wbs: Vec<LoopWriteback> = bc
                    .loop_stack
                    .iter()
                    .rev()
                    .filter_map(|frame| frame.writeback.clone())
                    .collect();
                for w in &wbs {
                    self.emit_loop_writeback(bc, w, span);
                }
                self.emit_all_owned_drops(bc, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                    value: v,
                    span,
                });
                bc.terminated = true;
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Assert { cond, message } => {
                if let Some(HirExprKind::Literal(Literal::String(text) | Literal::RawString { value: text, .. })) =
                    message.as_ref().map(|m| &m.kind)
                {
                    self.module.assertion_messages.insert(span, text.clone());
                }
                let c_op = self.lower_expr(bc, cond);
                bc.emit(Statement::Assert {
                    cond: c_op,
                    code: TrapCode::AssertFailed,
                    span,
                });
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Call { callee, args, .. } => {
                self.lower_call(bc, callee, args, expr.id, span)
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => self.lower_method_call(bc, base, method, args, expr.id, span),
            HirExprKind::FieldProject {
                base,
                field_local,
                ..
            } => self.lower_comptime_proj_read(bc, base, *field_local, span),
            HirExprKind::FormatString { parts } => self.lower_format_string(bc, parts, span),
            HirExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
                ..
            } => self.lower_comptime_for(bc, *binder, target, *kind, body, span),
            HirExprKind::Provide { providers, body } => self.lower_provide(bc, providers, body),
            _ => self.unsupported_value(span, "unsupported expression"),
        }
    }

    fn lower_short_circuit(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        // Thread each operand to its true and false destinations. A chain of
        // mixed && and || needs one result and no recursive lower_expr frames
        // for the operators themselves (notably the editor's keyword list).
        let result = bc.new_temp(Type::Bool, span);
        let yes = bc.func.add_block();
        let no = bc.func.add_block();
        let join = bc.func.add_block();
        let mut pending = vec![(expr, bc.cur_block, yes, no)];
        while let Some((node, entry, on_true, on_false)) = pending.pop() {
            if let HirExprKind::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), lhs, rhs } = &node.kind {
                // A projected row can replace the entire expression.
                if !bc.row_overrides.contains_key(&node.id) {
                    let next = bc.func.add_block();
                    pending.push((rhs.as_ref(), next, on_true, on_false));
                    let (pass, fail) = if *op == BinaryOp::And {
                        (next, on_false)
                    } else {
                        (on_true, next)
                    };
                    pending.push((lhs.as_ref(), entry, pass, fail));
                    continue;
                }
            }
            bc.cur_block = entry;
            bc.terminated = false;
            let cond = self.lower_expr(bc, node);
            if !bc.terminated {
                bc.fork(cond, on_true, on_false, Self::mir_span(node.span));
            }
        }

        bc.terminated = false;
        for (block, value) in [(yes, true), (no, false)] {
            bc.cur_block = block;
            bc.emit(Statement::Assign {
                place: Place::local(result),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(value))),
                span,
            });
            bc.jumps(join);
        }
        bc.cur_block = join;
        Operand::copy_local(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_if_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr_id: HirId,
        cond: &HirExpr,
        then_branch: &HirBlock,
        else_branch: Option<&HirExpr>,
        expected_ty: Option<&Type>,
        span: MirSpan,
    ) -> Operand {
        let c_op = self.lower_expr(bc, cond);
        let out_ty = expected_ty.cloned().unwrap_or_else(|| {
            self.check
                .expr_types
                .get(&expr_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit)
        });
        let out = (out_ty != Type::Unit).then(|| bc.new_temp(out_ty.clone(), span));
        let then_bb = bc.func.add_block();
        let else_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: c_op,
            then_block: then_bb,
            else_block: else_bb,
            span,
        });

        let pre_moved = bc.moved_owned.clone();
        bc.cur_block = then_bb;
        bc.terminated = false;
        let tv = self.lower_block_coerced(bc, then_branch, (out_ty != Type::Unit).then_some(&out_ty));
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, tv) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let then_open = !bc.terminated;
        let then_moved = std::mem::replace(&mut bc.moved_owned, pre_moved);

        bc.cur_block = else_bb;
        bc.terminated = false;
        let ev = else_branch.map(|e| {
            if out_ty != Type::Unit {
                self.lower_expr_coerced(bc, e, &out_ty, span)
            } else {
                self.lower_expr(bc, e)
            }
        });
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, ev) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let else_open = !bc.terminated;
        let else_moved = std::mem::take(&mut bc.moved_owned);
        t10::merge_moved_branches(bc, then_moved, !then_open, else_moved, !else_open);

        bc.cur_block = join_bb;
        bc.terminated = !(then_open || else_open);
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }

    fn lower_match(
        &mut self,
        bc: &mut BodyCtx,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        match_hir_id: HirId,
        expected_ty: Option<&Type>,
        span: MirSpan,
    ) -> Operand {
        let sc_op = self.lower_expr(bc, scrutinee);
        let sc_ty = self.operand_ty(&bc.func, &sc_op);
        // Read parameters and indexed elements stay in their original storage.
        // Only an owned scrutinee can transfer ownership into an arm.
        let (scrutinee_place, borrowed) = match sc_op {
            Operand::Move(place) if place.projections.iter().any(|p| {
                matches!(p, Projection::Deref | Projection::Index(_))
            }) => (place, true),
            op => {
                let tmp = bc.new_temp(sc_ty.clone(), span);
                if self.module.is_type_linear(&sc_ty) {
                    self.module.unpacked_linear_temps.entry(bc.func.id).or_default().insert(tmp);
                }
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                (Place::local(tmp), false)
            }
        };
        let out_ty = expected_ty.cloned().unwrap_or_else(|| {
            self.check
                .expr_types
                .get(&match_hir_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit)
        });
        let out = if out_ty != Type::Unit {
            Some(bc.new_temp(out_ty.clone(), span))
        } else {
            None
        };
        let join_bb = bc.func.add_block();
        let mut any_open = false;

        for arm in arms {
            if bc.terminated {
                break;
            }
            let next_bb = bc.func.add_block();
            self.require_pattern(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, next_bb);
            // A failing guard must leave a linear payload for subsequent arms.
            let defer_move = !borrowed && arm.guard.is_some() && self.module.is_type_linear(&sc_ty);
            let saved = defer_move.then(|| (bc.locals.clone(), bc.is_ref_param.clone()));
            if borrowed || defer_move {
                self.bind_pattern_by_ref(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
            } else {
                self.bind_pattern_mir(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
            }
            if let Some(guard) = &arm.guard {
                let cond = self.lower_expr(bc, guard);
                if let Some((locals, refs)) = saved {
                    bc.locals = locals;
                    bc.is_ref_param = refs;
                }
                if bc.terminated {
                    bc.cur_block = next_bb;
                    bc.terminated = false;
                    continue;
                }
                let body_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond, then_block: body_bb, else_block: next_bb, span: Self::mir_span(guard.span),
                });
                bc.cur_block = body_bb;
                if defer_move {
                    self.bind_pattern_mir(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
                }
            }
            let val = if out_ty != Type::Unit {
                self.lower_expr_coerced(bc, &arm.body, &out_ty, Self::mir_span(arm.body.span))
            } else {
                self.lower_expr(bc, &arm.body)
            };
            if !bc.terminated {
                if let Some(ol) = out {
                    bc.emit(Statement::Assign {
                        place: Place::local(ol),
                        rvalue: Rvalue::Use(val),
                        span,
                    });
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                any_open = true;
            }
            bc.cur_block = next_bb;
            bc.terminated = false;
        }
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
                code: TrapCode::Unreachable,
                span,
            });
        }
        bc.cur_block = join_bb;
        bc.terminated = !any_open;
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }

    fn bind_pattern_by_ref(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) {
        let (place, ty) = if let Type::Ref { mutable, inner } = ty {
            let base = if place.projections.is_empty() {
                place
            } else {
                let tmp = bc.new_temp(ty.clone(), span);
                let rvalue = if *mutable {
                    Rvalue::Borrow {
                        mutable: true,
                        place: place.deref(),
                    }
                } else {
                    Rvalue::Use(Operand::Copy(place))
                };
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue,
                    span,
                });
                Place::local(tmp)
            };
            (base.deref(), inner.as_ref())
        } else {
            (place, ty)
        };
        match &pat.kind {
            HirPatternKind::Binding { local, name, subpattern, .. } => {
                if self.module.is_type_copy(ty) {
                    let ml = bc.func.add_local(name.clone(), ty.clone(), false, span);
                    bc.locals.insert(*local, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(Operand::Copy(place.clone())),
                        span,
                    });
                } else {
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(ty.clone()),
                    };
                    let ml = bc.func.add_local(name.clone(), ref_ty, false, span);
                    bc.locals.insert(*local, ml);
                    bc.is_ref_param.insert(ml, true);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: place.clone(),
                        },
                        span,
                    });
                }
                if let Some(inner) = subpattern {
                    self.bind_pattern_by_ref(bc, place, ty, inner, span);
                }
            }
            HirPatternKind::Tuple(patterns) => {
                if let Type::Tuple(types) = ty {
                    for (i, (field, pattern)) in types.iter().zip(patterns).enumerate() {
                        self.bind_pattern_by_ref(bc, place.clone().field(i as u32), field, pattern, span);
                    }
                }
            }
            HirPatternKind::Slice(items) => {
                if let Type::Array(elem, _) | Type::Slice { elem, .. } = ty {
                    for (i, item) in items.iter().enumerate() {
                        let index = bc.literal_index(i, span);
                        self.bind_pattern_by_ref(bc, place.clone().index(index), elem, item, span);
                    }
                }
            }
            HirPatternKind::Struct { res, fields, .. } => match ty {
                Type::Struct(sid) => {
                    for f in fields {
                        let Some(&i) = self.struct_fields[sid].get(&f.name) else { continue };
                        let field_ty = self.module.structs[sid.index()].fields[i].ty.clone();
                        let source = place.clone().field(i as u32);
                        if let Some(local) = f.shorthand_local {
                            if self.module.is_type_copy(&field_ty) {
                                let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                bc.locals.insert(local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(Operand::Copy(source)),
                                    span,
                                });
                            } else {
                                let ref_ty = Type::Ref {
                                    mutable: false,
                                    inner: Box::new(field_ty),
                                };
                                let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                bc.locals.insert(local, ml);
                                bc.is_ref_param.insert(ml, true);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: source,
                                    },
                                    span,
                                });
                            }
                        } else if let Some(inner) = &f.pattern {
                            self.bind_pattern_by_ref(bc, source, &field_ty, inner, span);
                        }
                    }
                }
                Type::Enum(eid) => {
                    if let Resolution::Variant(_, vidx) = res {
                        let vidx = *vidx as u32;
                        let types = self.module.enums[eid.index()].variants[vidx as usize].payload.clone();
                        for f in fields {
                            let Some(&j) = self
                                .enum_variant_fields
                                .get(&(*eid, vidx))
                                .and_then(|map| map.get(&f.name))
                            else {
                                continue;
                            };
                            let source = place.clone().downcast(vidx).field(j as u32);
                            if let Some(local) = f.shorthand_local {
                                let field_ty = types[j].clone();
                                if self.module.is_type_copy(&field_ty) {
                                    let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(Operand::Copy(source)),
                                        span,
                                    });
                                } else {
                                    let ref_ty = Type::Ref {
                                        mutable: false,
                                        inner: Box::new(field_ty),
                                    };
                                    let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.is_ref_param.insert(ml, true);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: source,
                                        },
                                        span,
                                    });
                                }
                            } else if let Some(inner) = &f.pattern {
                                self.bind_pattern_by_ref(bc, source, &types[j], inner, span);
                            }
                        }
                    }
                }
                _ => {}
            },
            HirPatternKind::TupleStruct { res, segments, fields, .. } => {
                let vidx = match res {
                    Resolution::Builtin(BuiltinSym::Some) => 1u32,
                    Resolution::Builtin(BuiltinSym::None | BuiltinSym::Ok) => 0u32,
                    Resolution::Builtin(BuiltinSym::Err) => 1u32,
                    Resolution::Builtin(
                        BuiltinSym::RecvState
                        | BuiltinSym::SendOwnedResult
                        | BuiltinSym::RecvWaitResult
                        | BuiltinSym::SendWaitResult
                        | BuiltinSym::WaitEvent,
                    ) => {
                        let Type::Enum(eid) = ty else { return };
                        let Some(vname) = segments.get(1) else { return };
                        let Some(pos) = self.module.enums[eid.index()]
                            .variants
                            .iter()
                            .position(|v| &v.name == vname)
                        else {
                            return;
                        };
                        pos as u32
                    }
                    Resolution::Variant(_, i) => *i as u32,
                    _ => return,
                };
                if let Type::Enum(eid) = ty {
                    let payload = self.module.enums[eid.index()].variants[vidx as usize].payload.clone();
                    for (j, (pt, f)) in payload.iter().zip(fields).enumerate() {
                        self.bind_pattern_by_ref(
                            bc,
                            place.clone().downcast(vidx).field(j as u32),
                            pt,
                            f,
                            span,
                        );
                    }
                }
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                let Type::Enum(eid) = ty else { return };
                let Some(vidx) = self.module.enums[eid.index()]
                    .variants
                    .iter()
                    .position(|v| &v.name == name)
                else {
                    return;
                };
                let types = self.module.enums[eid.index()].variants[vidx].payload.clone();
                match payload {
                    HirEnumPatPayload::Unit => {}
                    HirEnumPatPayload::Tuple(fields) => {
                        for (j, (pt, f)) in types.iter().zip(fields).enumerate() {
                            self.bind_pattern_by_ref(
                                bc,
                                place.clone().downcast(vidx as u32).field(j as u32),
                                pt,
                                f,
                                span,
                            );
                        }
                    }
                    HirEnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            let Some(&j) = self
                                .enum_variant_fields
                                .get(&(*eid, vidx as u32))
                                .and_then(|map| map.get(&f.name))
                            else {
                                continue;
                            };
                            let source = place.clone().downcast(vidx as u32).field(j as u32);
                            if let Some(local) = f.shorthand_local {
                                let field_ty = types[j].clone();
                                if self.module.is_type_copy(&field_ty) {
                                    let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(Operand::Copy(source)),
                                        span,
                                    });
                                } else {
                                    let ref_ty = Type::Ref {
                                        mutable: false,
                                        inner: Box::new(field_ty),
                                    };
                                    let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.is_ref_param.insert(ml, true);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: source,
                                        },
                                        span,
                                    });
                                }
                            } else if let Some(inner) = &f.pattern {
                                self.bind_pattern_by_ref(bc, source, &types[j], inner, span);
                            }
                        }
                    }
                }
            }
            HirPatternKind::Or(_) => self.bind_alternatives(bc, place, ty, pat, true, span),
            HirPatternKind::Wildcard
            | HirPatternKind::Range { .. }
            | HirPatternKind::Literal { .. }
            | HirPatternKind::Path(..)
            | HirPatternKind::Error => {}
        }
    }

    fn bind_pattern_mir(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) {
        if let Type::Ref { mutable, inner } = ty {
            if !matches!(pat.kind, HirPatternKind::Binding { .. } | HirPatternKind::Wildcard) {
                let base = if place.projections.is_empty() {
                    place
                } else {
                    let tmp = bc.new_temp(ty.clone(), span);
                    let rvalue = if *mutable {
                        Rvalue::Borrow {
                            mutable: true,
                            place: place.deref(),
                        }
                    } else {
                        Rvalue::Use(Operand::Copy(place))
                    };
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue,
                        span,
                    });
                    Place::local(tmp)
                };
                self.bind_pattern_by_ref(bc, base.deref(), inner, pat, span);
                return;
            }
        }
        match &pat.kind {
            HirPatternKind::Binding { local, name, is_mut, subpattern } => {
                let is_ref = matches!(ty, Type::Ref { .. });
                let ml = bc.func.add_local(name.clone(), ty.clone(), *is_mut, span);
                bc.locals.insert(*local, ml);
                if is_ref {
                    bc.is_ref_param.insert(ml, true);
                }
                bc.emit(Statement::Assign {
                    place: Place::local(ml),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, place)),
                    span,
                });
                if let Some(inner) = subpattern {
                    self.bind_pattern_mir(bc, Place::local(ml), ty, inner, span);
                }
            }
            HirPatternKind::Or(_) => self.bind_alternatives(bc, place, ty, pat, false, span),
            HirPatternKind::Slice(items) => {
                if let Type::Array(elem, _) | Type::Slice { elem, .. } = ty {
                    for (i, item) in items.iter().enumerate() {
                        let index = bc.literal_index(i, span);
                        self.bind_pattern_mir(bc, place.clone().index(index), elem, item, span);
                    }
                }
            }
            HirPatternKind::Struct { fields, .. } if matches!(ty, Type::Struct(_)) => {
                let Type::Struct(sid) = ty else { unreachable!() };
                for f in fields {
                    let Some(&i) = self.struct_fields[sid].get(&f.name) else { continue };
                    let field_ty = self.module.structs[sid.index()].fields[i].ty.clone();
                    let source = place.clone().field(i as u32);
                    if let Some(local) = f.shorthand_local {
                        let ml = bc.func.add_local(f.name.clone(), field_ty, f.is_mut, span);
                        bc.locals.insert(local, ml);
                        bc.emit(Statement::Assign {
                            place: Place::local(ml),
                            rvalue: Rvalue::Use(self.read_place_op(&bc.func, source)),
                            span,
                        });
                    } else if let Some(inner) = &f.pattern {
                        self.bind_pattern_mir(bc, source, &field_ty, inner, span);
                    }
                }
            }
            HirPatternKind::Tuple(patterns) => {
                if let Type::Tuple(types) = ty {
                    // The scrutinee is already stable. Bind each projection directly so a
                    // Copy field inside an @ pattern never consumes its enclosing tuple.
                    for (i, (field, pattern)) in types.iter().zip(patterns).enumerate() {
                        self.bind_pattern_mir(bc, place.clone().field(i as u32), field, pattern, span);
                    }
                }
            }
            HirPatternKind::TupleStruct { res, segments, fields, .. } => {
                let vidx = match res {
                    Resolution::Builtin(BuiltinSym::Some) => 1u32,
                    Resolution::Builtin(BuiltinSym::None) => 0u32,
                    Resolution::Builtin(BuiltinSym::Ok) => 0u32,
                    Resolution::Builtin(BuiltinSym::Err) => 1u32,
                    Resolution::Builtin(
                        BuiltinSym::RecvState
                        | BuiltinSym::SendOwnedResult
                        | BuiltinSym::RecvWaitResult
                        | BuiltinSym::SendWaitResult
                        | BuiltinSym::WaitEvent,
                    ) => {
                        let Type::Enum(eid) = ty else { return };
                        let Some(vname) = segments.get(1) else { return };
                        let Some(pos) = self.module.enums[eid.index()]
                            .variants
                            .iter()
                            .position(|v| &v.name == vname)
                        else {
                            return;
                        };
                        pos as u32
                    }
                    Resolution::Variant(_, i) => *i as u32,
                    _ => {
                        if let Type::Enum(eid) = ty {
                            if self.module.enums[eid.index()]
                                .variants
                                .get(1)
                                .is_some_and(|v| v.name == "Some")
                            {
                                1u32
                            } else {
                                0u32
                            }
                        } else {
                            0u32
                        }
                    }
                };
                if let Type::Enum(eid) = ty {
                    let payload = self.module.enums[eid.index()].variants[vidx as usize]
                        .payload
                        .clone();
                    for (i, fp) in fields.iter().enumerate() {
                        let fty = payload.get(i).cloned().unwrap_or(Type::Unit);
                        self.bind_pattern_mir(bc, place.clone().downcast(vidx).field(i as u32), &fty, fp, span);
                    }
                }
            }
            HirPatternKind::Struct { res: Resolution::Variant(_, index), fields, .. } => {
                if let Type::Enum(eid) = ty {
                    self.bind_variant_fields(bc, place, *eid, *index, fields, span);
                }
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                if let Type::Enum(eid) = ty {
                    if let Some(vidx) = self.module.enums[eid.index()]
                        .variants
                        .iter()
                        .position(|v| v.name == *name)
                    {
                        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
                        match payload {
                            HirEnumPatPayload::Unit => {}
                            HirEnumPatPayload::Tuple(ps) => {
                                for (i, fp) in ps.iter().enumerate() {
                                    let fty = p_tys.get(i).cloned().unwrap_or(Type::Unit);
                                    self.bind_pattern_mir(
                                        bc,
                                        place.clone().downcast(vidx as u32).field(i as u32),
                                        &fty,
                                        fp,
                                        span,
                                    );
                                }
                            }
                            HirEnumPatPayload::Struct { fields, .. } => {
                                self.bind_variant_fields(bc, place, *eid, vidx, fields, span);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn bind_variant_fields(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        eid: EnumId,
        vidx: usize,
        fields: &[slime_hir::HirStructPatField],
        span: MirSpan,
    ) {
        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
        let fmap = self
            .enum_variant_fields
            .get(&(eid, vidx as u32))
            .cloned()
            .unwrap_or_default();
        for f in fields {
            if let Some(&fi) = fmap.get(&f.name) {
                let fty = p_tys.get(fi).cloned().unwrap_or(Type::Unit);
                let fplace = place.clone().downcast(vidx as u32).field(fi as u32);
                if let Some(hl) = f.shorthand_local {
                    let ml = bc.func.add_local(f.name.clone(), fty, f.is_mut, span);
                    bc.locals.insert(hl, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(
                            self.read_place_op(&bc.func, fplace),
                        ),
                        span,
                    });
                } else if let Some(ref sub) = f.pattern {
                    self.bind_pattern_mir(bc, fplace, &fty, sub, span);
                }
            }
        }
    }

    fn lower_for(
        &mut self,
        bc: &mut BodyCtx,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        if matches!(self.check.expr_types.get(&iter.id), Some(Ty::Range(_)))
            || matches!(iter.kind, HirExprKind::Range { .. })
        {
            let (s_op, e_op, inclusive) = match &iter.kind {
                HirExprKind::Range { start: Some(s), end: Some(e), inclusive } => {
                    let start = self.lower_expr(bc, s);
                    let ty = self.operand_ty(&bc.func, &start);
                    let start = bc.value(ty, Rvalue::Use(start), span);
                    (start, self.lower_expr(bc, e), *inclusive)
                }
                HirExprKind::Range { .. } => {
                    self.diagnostics.push(Diagnostic::error("loop ranges require both endpoints")
                        .with_code("E0322").with_primary(iter.span, "missing endpoint"));
                    return Operand::Const(ConstValue::Unit);
                }
                _ => return self.stored_range_loop(bc, &binders[0].1, iter, body, span),
            };
            let idx_ty = self.operand_ty(&bc.func, &s_op);
            let idx_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::Use(s_op),
                span,
            });
            let end_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(end_local),
                rvalue: Rvalue::Use(e_op),
                span,
            });

            let head_bb = bc.func.add_block();
            let body_bb = bc.func.add_block();
            let step_bb = bc.func.add_block();
            let exit_bb = bc.func.add_block();

            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
            bc.cur_block = head_bb;
            let compare = |bc: &mut BodyCtx, op| bc.value(Type::Bool, Rvalue::BinaryOp {
                op, lhs: Operand::copy_local(idx_local), rhs: Operand::copy_local(end_local),
            }, span);
            let cond = compare(bc, if inclusive { BinOp::Le } else { BinOp::Lt });
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                cond,
                then_block: body_bb,
                else_block: exit_bb,
                span,
            });
            bc.cur_block = body_bb;
            bc.terminated = false;
            if let Some((_, pat)) = binders.first() {
                if let HirPatternKind::Binding { local, name, .. } = &pat.kind {
                    let ml = bc.func.add_local(name.clone(), idx_ty.clone(), false, span);
                    bc.locals.insert(*local, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(Operand::Copy(Place::local(idx_local))),
                        span,
                    });
                }
            }
            bc.loop_stack.push(LoopFrame::new(exit_bb, step_bb, None));
            let _ = self.lower_block(bc, body);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
            }
            bc.loop_stack.pop();
            bc.cur_block = step_bb;
            // A continue also reaches this block. Stop after the inclusive
            // endpoint before computing its potentially unrepresentable successor.
            if inclusive {
                let last = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Eq, lhs: Operand::copy_local(idx_local), rhs: Operand::copy_local(end_local),
                }, span);
                let advance = bc.func.add_block();
                bc.func.block_mut(step_bb).set_term(Terminator::Branch {
                    cond: last, then_block: exit_bb, else_block: advance, span,
                });
                bc.cur_block = advance;
            }
            let one = match idx_ty {
                Type::U32 => ConstValue::U32(1),
                Type::I64 => ConstValue::I64(1),
                Type::U64 => ConstValue::U64(1),
                _ => ConstValue::I32(1),
            };
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::Copy(Place::local(idx_local)),
                    rhs: Operand::Const(one),
                },
                span,
            });
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
            bc.cur_block = exit_bb;
            bc.terminated = false;
            return Operand::Const(ConstValue::Unit);
        }

        // Array / slice / collection iteration: `for item in xs { ... }` or `for item in xs.iter() { ... }`.
        // Adapted/chained iterators (`enumerate`, `zip`, `skip`, `take`, `rev`, `chain`, `flat_map`, etc.)
        // route through `lower_for_iter`; bare `xs.iter()` keeps the direct-place fast path below.
        if matches!(self.check.expr_types.get(&iter.id), Some(Ty::Iter(_)))
            && !matches!(
                &iter.kind,
                HirExprKind::MethodCall { method, args, .. } if method == "iter" && args.is_empty()
            )
        {
            return self.lower_for_iter(bc, binders, iter, body, span);
        }
        {
            let iter = match &iter.kind {
                HirExprKind::MethodCall { base, method, args, .. }
                    if method == "iter"
                        && args.is_empty()
                        && matches!(self.check.expr_types.get(&iter.id), Some(Ty::Iter(_))) =>
                {
                    base.as_ref()
                }
                _ => iter,
            };
            let place = self.lower_place(bc, iter).unwrap_or_else(|| {
                let value = self.lower_expr(bc, iter);
                let tmp = bc.new_temp(self.operand_ty(&bc.func, &value), span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(value), span });
                Place::local(tmp)
            });
            let source = match self
                .check
                .expr_types
                .get(&iter.id)
                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
                .unwrap_or(Ty::Unit)
            {
                Ty::View(inner) | Ty::MutView(inner) => *inner,
                other => other,
            };
            let place = if matches!(self.place_ty(&bc.func, &place), Type::Ref { .. }) {
                place.deref()
            } else {
                place
            };
            let full_place = place.clone();
            let place = if matches!(source, Ty::Map(..) | Ty::Set(_)) { place.field(0) } else { place };
            let pty = self.place_ty(&bc.func, &place);
            match pty {
                Type::Enum(eid) if matches!(&source, Ty::Option(_)) => {
                    let exit = bc.func.add_block();
                    let tag = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                    bc.compare(tag, BinOp::Eq, Operand::Const(ConstValue::U32(1)), exit, span);
                    let elem = self.module.enums[eid.index()].variants[1].payload[0].clone();
                    if let Some((_, pat)) = binders.first() {
                        self.bind_pattern_mir(bc, place.downcast(1).field(0), &elem, pat, span);
                    }
                    bc.loop_stack.push(LoopFrame::new(exit, exit, None));
                    self.lower_block(bc, body);
                    bc.loop_stack.pop();
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(exit));
                    }
                    bc.cur_block = exit;
                    bc.terminated = false;
                }
                Type::Array(elem, _) | Type::Slice { elem, .. } => {
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::Len(place.clone()),
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let mut idx_wb: Option<LoopWriteback> = None;
                    let indexed = binders.len() == 2 && !matches!(elem.as_ref(), Type::Tuple(_));
                    if indexed {
                        let idx = match self.check.pointer_width {
                            PointerWidth::W32 => idx_local,
                            PointerWidth::W64 => {
                                let wide = bc.new_temp(Type::U64, span);
                                let value = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(idx_local), Type::U64, span);
                                bc.emit(Statement::Assign { place: Place::local(wide), rvalue: Rvalue::Use(value), span });
                                wide
                            }
                        };
                        self.bind_pattern_mir(bc, Place::local(idx), &bc.func.locals[idx.index()].ty.clone(), &binders[0].1, span);
                    }
                    let binders = &binders[usize::from(indexed)..];
                    if binders.len() > 1 {
                        if let Type::Tuple(ts) = elem.as_ref() {
                            let row_tmp = bc.new_temp((*elem).clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(row_tmp),
                                rvalue: Rvalue::Use(
                                    self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                ),
                                span,
                            });
                            for (fi, (is_item_mut, pat)) in binders.iter().enumerate() {
                                if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                                    let fty = ts.get(fi).cloned().unwrap_or(Type::Unit);
                                    let ml = bc.func.add_local(
                                        name.clone(),
                                        fty,
                                        *is_item_mut || *is_mut,
                                        span,
                                    );
                                    bc.locals.insert(*local, ml);
                                    let fop = self.read_place_op(
                                        &bc.func,
                                        Place::local(row_tmp).field(fi as u32),
                                    );
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(fop),
                                        span,
                                    });
                                }
                            }
                        }
                    } else if let Some((is_item_mut, pat)) = binders.first() {
                        if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                            let is_m = *is_item_mut || *is_mut;
                            if !is_m && !self.module.is_type_copy(&elem) {
                                let ref_ty = Type::Ref {
                                    mutable: false,
                                    inner: Box::new((*elem).clone()),
                                };
                                let ml = bc.func.add_local(name.clone(), ref_ty.clone(), false, span);
                                bc.locals.insert(*local, ml);
                                bc.is_ref_param.insert(ml, true);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: place.clone().index(idx_local),
                                    },
                                    span,
                                });
                            } else {
                                let ml = bc.func.add_local(name.clone(), (*elem).clone(), is_m, span);
                                bc.locals.insert(*local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(
                                        self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                    ),
                                    span,
                                });
                                if is_m {
                                    idx_wb = Some(LoopWriteback::Index {
                                        target: place,
                                        idx: idx_local,
                                        row: ml,
                                    });
                                }
                            }
                        }
                    }
                    bc.loop_stack.push(LoopFrame::new(exit_bb, step_bb, idx_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = idx_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                Type::Table(etid) => {
                    let elem = self.module.table_types[etid.index()].elem_ty.clone();
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::TableLen { table: place.clone() },
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let tbl_wb = if matches!(source, Ty::Map(..) | Ty::Set(_) | Ty::String | Ty::VecList(_)) {
                        self.bind_collection_row(bc, full_place, idx_local, binders, &source, span)
                    } else {
                        let (_, tid) = self.ensure_table_type(elem.clone());
                        if let Some((_, id_pat)) = binders.first() {
                            if let HirPatternKind::Binding { local, name, .. } = &id_pat.kind {
                                let hl = bc.func.add_local(name.clone(), Type::Handle(tid), false, span);
                                bc.locals.insert(*local, hl);
                                bc.emit(Statement::Assign {
                                    place: Place::local(hl),
                                    rvalue: Rvalue::TableHandleAt {
                                        table: place.clone(),
                                        dense_index: Operand::Copy(Place::local(idx_local)),
                                    },
                                    span,
                                });
                            }
                        }
                        let mut tbl_wb: Option<LoopWriteback> = None;
                        if let Some((is_row_mut, row_pat)) = binders.get(1) {
                            if let HirPatternKind::Binding { local, name, .. } = &row_pat.kind {
                                let rl = bc.func.add_local(name.clone(), elem.clone(), *is_row_mut, span);
                                bc.locals.insert(*local, rl);
                                bc.emit(Statement::Assign {
                                    place: Place::local(rl),
                                    rvalue: Rvalue::TableGetAt {
                                        table: place.clone(),
                                        dense_index: Operand::Copy(Place::local(idx_local)),
                                    },
                                    span,
                                });
                                if *is_row_mut {
                                    tbl_wb = Some(LoopWriteback::Table {
                                        table: place,
                                        idx: idx_local,
                                        row: rl,
                                    });
                                }
                            }
                        }
                        tbl_wb
                    };
                    bc.loop_stack.push(LoopFrame::new(exit_bb, step_bb, tbl_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = tbl_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                Type::Columns(etid) => {
                    let elem = self.module.table_types[etid.index()].elem_ty.clone();
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::ColumnsLen { columns: place.clone() },
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let row_slot = if binders.len() == 2 {
                        if let Some((_, idx_pat)) = binders.first() {
                            if let HirPatternKind::Binding { local, name, .. } = &idx_pat.kind {
                                let il_ty = match self.check.pointer_width {
                                    PointerWidth::W32 => Type::U32,
                                    PointerWidth::W64 => Type::U64,
                                };
                                let il = bc.func.add_local(name.clone(), il_ty, false, span);
                                bc.locals.insert(*local, il);
                                let val = match self.check.pointer_width {
                                    PointerWidth::W32 => Operand::Copy(Place::local(idx_local)),
                                    PointerWidth::W64 => emit_cast(
                                        bc,
                                        CastKind::U32ToU64,
                                        Operand::Copy(Place::local(idx_local)),
                                        Type::U64,
                                        span,
                                    ),
                                };
                                bc.emit(Statement::Assign {
                                    place: Place::local(il),
                                    rvalue: Rvalue::Use(val),
                                    span,
                                });
                            }
                        }
                        binders.get(1)
                    } else {
                        binders.first()
                    };
                    let mut col_wb: Option<LoopWriteback> = None;
                    if let Some((is_row_mut, row_pat)) = row_slot {
                        if let HirPatternKind::Binding { local, name, .. } = &row_pat.kind {
                            let rl = bc.func.add_local(name.clone(), elem.clone(), *is_row_mut, span);
                            bc.locals.insert(*local, rl);
                            bc.emit(Statement::Assign {
                                place: Place::local(rl),
                                rvalue: Rvalue::ColumnsGetAt {
                                    columns: place.clone(),
                                    index: Operand::Copy(Place::local(idx_local)),
                                },
                                span,
                            });
                            if *is_row_mut {
                                col_wb = Some(LoopWriteback::Columns {
                                    columns: place,
                                    idx: idx_local,
                                    row: rl,
                                });
                            }
                        }
                    }
                    bc.loop_stack.push(LoopFrame::new(exit_bb, step_bb, col_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = col_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                _ => self.diagnostics.push(Diagnostic::error("cannot iterate over this value")
                    .with_code("E0322").with_primary(iter.span, "expected a range, array, slice or table")),
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    fn lower_call(
        &mut self,
        bc: &mut BodyCtx,
        callee: &HirExpr,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        if let Some(Ty::Closure { kind, params: p_chk, ret: r_chk }) =
            self.check.expr_types.get(&callee.id).cloned()
        {
            return self.lower_closure_call(
                bc,
                callee,
                t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                args,
                span,
            );
        }
        if let HirExprKind::Path { res: Resolution::Local(id), .. } = &callee.kind {
            if let Some(alias) = bc.template_aliases.get(id).copied() {
                let function = &self.hir.fns[&alias.definition];
                let type_args = self.specialization_args(function, alias.reference, None);
                return self.lower_known_call_instance(bc, function, args, call_hir_id, type_args, span);
            }
            if let Some((fid, captures)) = bc.callbacks.get(id).cloned() {
                return self.lower_callback_call(bc, fid, captures, args, span);
            }
        }
        if !matches!(callee.kind, HirExprKind::Path { res: Resolution::Def(_) | Resolution::Builtin(_), .. }) {
            if let Some(Ty::Fn { needs, .. }) = self.check.expr_types.get(&callee.id) {
                let clock = bc.fixed_clock.filter(|_| needs.iter().any(|cap| cap == "Clock"));
                let target = self.lower_expr(bc, callee);
                return self.lower_indirect_call(bc, target, clock, args, span);
            }
        }
        if let HirExprKind::Path {
            res: Resolution::Builtin(sym),
            ..
        } = &callee.kind
        {
            if matches!(sym, BuiltinSym::FnSwap | BuiltinSym::FnReplace) {
                let Some(left) = self.place_for_access(bc, &args[0].value, true) else {
                    return self.unsupported_value(span, "expected mutable storage");
                };
                if *sym == BuiltinSym::FnReplace {
                    // Evaluate the new owner before touching the destination.
                    // A trapping RHS leaves the old value initialized.
                    let value = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(self.place_ty(&bc.func, &left), span);
                    let slot = Place::local(tmp);
                    bc.emit(Statement::Assign {
                        place: slot.clone(), rvalue: Rvalue::Use(value), span,
                    });
                    bc.emit(Statement::Swap { a: left, b: slot.clone(), span });
                    return self.read_place_op(&bc.func, slot);
                }
                let Some(right) = self.place_for_access(bc, &args[1].value, true) else {
                    return self.unsupported_value(span, "expected mutable storage");
                };
                bc.emit(Statement::Swap { a: left, b: right, span });
                return Operand::Const(ConstValue::Unit);
            }
            if matches!(sym,
                BuiltinSym::FnEmbed | BuiltinSym::FnSqlCheck | BuiltinSym::FnTasks | BuiltinSym::FnParFor | BuiltinSym::FnSpawn
            ) {
                return match sym {
                    BuiltinSym::FnEmbed => self.lower_embed_call(bc, args, span),
                    BuiltinSym::FnSqlCheck => self.lower_sql_check_call(bc, args, span),
                    BuiltinSym::FnTasks => {
                        if let Some(a0) = args.first() {
                            if let HirExprKind::Block(b) = &a0.value.kind {
                                return self.lower_tasks_scope(bc, b, args.get(1).map(|a| &a.value), span);
                            }
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    BuiltinSym::FnSpawn => {
                        if let (Some(scope_ml), Some(a0)) = (bc.active_task_scope, args.first()) {
                            let body = match &a0.value.kind {
                                HirExprKind::Closure { body, .. } => body.as_ref(),
                                _ => &a0.value,
                            };
                            self.lower_dynamic_spawn(bc, scope_ml, body, span);
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    BuiltinSym::FnParFor => {
                        if let Some(a0) = args.first() {
                            return self.lower_par_for(bc, &a0.value, call_hir_id, span);
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    _ => Operand::Const(ConstValue::Unit),
                };
            }
            if unary_float_op(*sym).is_some() || matches!(sym,
                BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp | BuiltinSym::FnLerp
                | BuiltinSym::FnFract | BuiltinSym::FnDivRn | BuiltinSym::FnPow | BuiltinSym::FnExp2
                | BuiltinSym::FnAtan | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot
                | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnSign
                | BuiltinSym::FnSmoothstep | BuiltinSym::FnStep)
            {
                return self.lower_math(bc, *sym, &args[0].value, &args[1..], span);
            }
            match sym {
                BuiltinSym::FnRefract => {
                    let incident = self.lower_expr(bc, &args[0].value);
                    let normal = self.lower_expr(bc, &args[1].value);
                    let eta = self.lower_expr(bc, &args[2].value);
                    let ty = self.operand_ty(&bc.func, &incident);
                    let dot = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::VecDot, lhs: normal.clone(), rhs: incident.clone(),
                    }, span);
                    let dot_sq = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: dot.clone(), rhs: dot.clone() }, span);
                    let one_minus = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: dot_sq }, span);
                    let eta_sq = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta.clone(), rhs: eta.clone() }, span);
                    let eta_term = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta_sq, rhs: one_minus }, span);
                    let k = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::FSub,
                        lhs: Operand::Const(ConstValue::F32(1.0)),
                        rhs: eta_term,
                    }, span);
                    let tir = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: k.clone(), rhs: Operand::Const(ConstValue::F32(0.0)) }, span);
                    return bc.select_operand(
                        ty.clone(),
                        tir,
                        span,
                        |bc| vectors::splat(bc, Operand::Const(ConstValue::F32(0.0)), &ty, span),
                        |bc| {
                            let sqrt_k = bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: k.clone() }, span);
                            let eta_dot = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta.clone(), rhs: dot.clone() }, span);
                            let scale = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: eta_dot, rhs: sqrt_k }, span);
                            let term1 = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecScale, lhs: incident.clone(), rhs: eta.clone() }, span);
                            let term2 = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecScale, lhs: normal.clone(), rhs: scale }, span);
                            bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecSub, lhs: term1, rhs: term2 }, span)
                        },
                    );
                }
                BuiltinSym::FnReflect => {
                    let incident = self.lower_expr(bc, &args[0].value);
                    let normal = self.lower_expr(bc, &args[1].value);
                    let ty = self.operand_ty(&bc.func, &incident);
                    let dot = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::VecDot, lhs: normal.clone(), rhs: incident.clone(),
                    }, span);
                    let scale = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::FAdd, lhs: dot.clone(), rhs: dot,
                    }, span);
                    let offset = bc.value(ty.clone(), Rvalue::BinaryOp {
                        op: BinOp::VecScale, lhs: normal, rhs: scale,
                    }, span);
                    return bc.value(ty, Rvalue::BinaryOp {
                        op: BinOp::VecSub, lhs: incident, rhs: offset,
                    }, span);
                }
                BuiltinSym::FnNormalize => {
                    let operand = self.lower_expr(bc, &args[0].value);
                    let ty = self.operand_ty(&bc.func, &operand);
                    return bc.value(ty, Rvalue::UnaryOp { op: UnOp::VecNormalize, operand }, span);
                }
                BuiltinSym::FnLength => {
                    let operand = self.lower_expr(bc, &args[0].value);
                    return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand }, span);
                }
                BuiltinSym::FnDistance => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let ty = self.operand_ty(&bc.func, &a);
                    let diff = bc.value(ty, Rvalue::BinaryOp { op: BinOp::VecSub, lhs: b, rhs: a }, span);
                    return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand: diff }, span);
                }
                BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u
                | BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u
                | BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => {
                    let ty = self.lower_checked_ty(&Ty::from_builtin(*sym, vec![]).expect("vector type"));
                    return self.construct_vector(bc, ty, args, span);
                }
                BuiltinSym::Some => {
                    let v = self.lower_expr(bc, &args[0].value);
                    let vt = self.operand_ty(&bc.func, &v);
                    let eid = self.ensure_option_enum(vt);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                            operands: vec![v],
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
                BuiltinSym::Ok | BuiltinSym::Err => {
                    let is_ok = *sym == BuiltinSym::Ok;
                    let v = self.lower_expr(bc, &args[0].value);
                    let (ok_ty, err_ty) = match self.check.expr_types.get(&call_hir_id) {
                        Some(Ty::Result(o, e)) => (self.lower_checked_ty(o), self.lower_checked_ty(e)),
                        _ if is_ok => (self.operand_ty(&bc.func, &v), Type::I32),
                        _ => (Type::I32, self.operand_ty(&bc.func, &v)),
                    };
                    let eid = self.ensure_result_enum(ok_ty, err_ty);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: if is_ok { 0 } else { 1 },
                            },
                            operands: vec![v],
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
                BuiltinSym::FnDot => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnCross => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::Vec3, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecCross, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                    let newline = *sym == BuiltinSym::FnPrintln;
                    return self.lower_print_or_println(bc, args, newline, span);
                }
                BuiltinSym::FnDbg => {
                    return self.lower_dbg(bc, args, span);
                }
                BuiltinSym::FnFmtInto => {
                    return self.lower_fmt_into(bc, args, span);
                }
                BuiltinSym::FnSimulate => {
                    let init_op = self.lower_expr(bc, &args[0].value);
                    let tape_op = self.lower_expr(bc, &args[1].value);
                    let ticks_raw = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("ticks"))
                        .or_else(|| args.get(2))
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(0)));
                    let ticks_op = if self.operand_ty(&bc.func, &ticks_raw) == Type::I32 {
                        emit_cast(bc, CastKind::I32ToU32Wrap, ticks_raw, Type::U32, span)
                    } else {
                        ticks_raw
                    };
                    let mut cargs = vec![init_op, tape_op, ticks_op];
                    if let Some(params_arg) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("params"))
                        .or_else(|| args.get(3))
                    {
                        cargs.push(self.lower_expr(bc, &params_arg.value));
                    }
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "simulate".to_owned(),
                        args: cargs,
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                _ => {}
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &callee.kind
        {
            if let Some(hfn) = self.hir.fns.get(did).cloned() {
                if self.hir.def(*did).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                    if let Some(val) = self.lower_extern_call(bc, *did, &hfn, args, call_hir_id, span) {
                        return val;
                    }
                }
                if self.lookup_func(did).is_some() || (callbacks::is_template(&hfn) && hfn.body.is_some()) {
                    return self.lower_known_call(bc, &hfn, args, call_hir_id, span);
                }
            }
        }
        self.unsupported_value(span, "unsupported function call")
    }

    fn lower_indirect_call(
        &mut self,
        bc: &mut BodyCtx,
        target: Operand,
        clock: Option<LocalId>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let ty = self.operand_ty(&bc.func, &target);
        let Type::Func(sig_id) = ty else {
            return self.unsupported_value(span, "expected a function pointer");
        };
        // Select the callee before an argument can reassign it.
        let callee = if clock.is_some() {
            self.dynamic_clock = true;
            Operand::copy_local(fixed_clock::call_target(bc, target, ty, span))
        } else if matches!(&target, Operand::Copy(p) if p.is_plain_local() && !bc.func.locals[p.local.index()].mutable) {
            target
        } else {
            self.freeze_call_operand(bc, target, span)
        };
        let sig = self.module.func_sigs[sig_id.index()].clone();
        let mut values = self.lower_function_arguments(bc, &sig.params, args, span);
        values.extend(clock.map(Operand::copy_local));
        let dst = (sig.ret != Type::Unit).then(|| bc.new_temp(sig.ret, span));
        self.record_call_cleanup(bc, span);
        let next = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee,
            args: values,
            dst: dst.map(Place::local),
            next,
            span,
        });
        bc.cur_block = next;
        dst.map(|id| self.read_place_op(&bc.func, Place::local(id)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    fn lower_function_arguments(
        &mut self,
        bc: &mut BodyCtx,
        params: &[Type],
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Vec<Operand> {
        let mut window_views = HashMap::new();
        self.collect_window_mutability(
            bc,
            args,
            |i, a| callbacks::argument_mode(a.mode, params.get(i)) == ParamMode::Mut,
            &mut window_views,
        );
        let mut values = Vec::with_capacity(args.len());
        let mut pending_borrows = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let expected = params.get(i);
            let mode = callbacks::argument_mode(a.mode, expected);
            if !self.is_pure_deferred_call_arg(a, mode) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
            }
            let (_, op, _) = self.lower_call_operand(
                bc, &a.value, mode, expected, None, &mut window_views, Some(&mut pending_borrows), span,
            );
            values.push(op);
        }
        for stmt in pending_borrows {
            bc.emit(stmt);
        }
        values
    }

    fn lower_callback_call(
        &mut self,
        bc: &mut BodyCtx,
        mut fid: FuncId,
        mut captures: Vec<Operand>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        if let Some(clock) = bc.fixed_clock {
            let callback = &self.module.functions[fid.index()];
            if fixed_clock::has_clock_param(callback) {
                let Some(delta) = captures.last_mut() else {
                    return self.unsupported_value(span, "missing fixed Clock argument on callback");
                };
                *delta = Operand::copy_local(clock);
            } else if callback.needs.contains("Clock") {
                let Some(specialized) = self.rebind_clock_callback(fid) else {
                    return self.unsupported_value(span, "Clock.Fixed requires a statically known Clock callback");
                };
                fid = specialized;
                captures.push(Operand::copy_local(clock));
            }
        }
        let params: Vec<_> = self.module.functions[fid.index()].param_locals()
            .iter().take(args.len()).map(|p| p.ty.clone()).collect();
        let mut values = self.lower_function_arguments(bc, &params, args, span);
        // Keep callback capture slots distinct from explicit argument slots.
        for cap in captures {
            let cap_ty = self.operand_ty(&bc.func, &cap);
            if matches!(cap_ty, Type::Ref { mutable: true, .. }) {
                if let Operand::Copy(p) | Operand::Move(p) = cap {
                    let re = bc.new_temp(cap_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(re),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: p.deref(),
                        },
                        span,
                    });
                    values.push(Operand::Move(Place::local(re)));
                    continue;
                }
            }
            values.push(cap);
        }
        self.emit_direct_call(bc, fid, values, span)
    }

    fn is_pure_place_read(expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::Path { .. } => true,
            HirExprKind::Field { base, .. } => Self::is_pure_place_read(base),
            HirExprKind::Index { base, index } => {
                Self::is_pure_place_read(base)
                    && (matches!(index.kind, HirExprKind::Literal(_))
                        || Self::is_pure_place_read(index))
            }
            _ => false,
        }
    }

    fn is_pure_deferred_call_arg(&self, arg: &HirCallArg, mode: ParamMode) -> bool {
        if !Self::is_pure_place_read(&arg.value) {
            return false;
        }
        if mode == ParamMode::Mut {
            return true;
        }
        self.check.expr_types.get(&arg.value.id).is_some_and(|ty| {
            let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
            matches!(
                concrete,
                Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Mat(_)
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_call_operand(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        param_mode: ParamMode,
        expected_pty: Option<&Type>,
        hir_ty: Option<&HirType>,
        window_views: &mut HashMap<Place, (bool, Option<LocalId>)>,
        pending_borrows: Option<&mut Vec<Statement>>,
        span: MirSpan,
    ) -> (Type, Operand, bool) {
        if let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind {
            if method == "project" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
                let mutable = param_mode == ParamMode::Mut;
                let op = self.lower_columns_project(bc, base, args, mutable, span);
                let ty = self.operand_ty(&bc.func, &op);
                return (ty, op, false);
            }
        }
        if let Some(Ty::Box(inner_chk)) = self
            .check
            .expr_types
            .get(&expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            let inner_ty = self.lower_checked_ty(&inner_chk);
            let hir_is_box = matches!(
                hir_ty.map(|t| &t.kind),
                Some(HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::Box), .. })
            );
            let expected_is_inner = !hir_is_box
                && expected_pty.is_some_and(|t| match t {
                    Type::Ref { inner, .. } => inner.as_ref() == &inner_ty,
                    other => other == &inner_ty,
                });
            let expected_is_box = hir_is_box
                || (!expected_is_inner
                    && expected_pty.is_some_and(|t| match t {
                        Type::Table(_) => true,
                        Type::Ref { inner, .. } => matches!(inner.as_ref(), Type::Table(_)),
                        _ => false,
                    }));
            if expected_is_inner || (!expected_is_box && param_mode != ParamMode::Take) {
                let mutable = param_mode == ParamMode::Mut;
                let box_place = self.materialize_place(bc, expr, mutable, span);
                let view = self.buffer_view(bc, box_place, mutable, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let want_ref = matches!(expected_pty, Some(Type::Ref { .. }))
                    || !self.module.is_type_copy(&inner_ty);
                if want_ref {
                    let ref_ty = Type::Ref { mutable, inner: Box::new(inner_ty) };
                    let op = bc.value(ref_ty.clone(), Rvalue::Borrow { mutable, place: elem_place }, span);
                    return (ref_ty, op, false);
                }
                let op = self.read_place_op(&bc.func, elem_place);
                return (inner_ty, op, false);
            }
        }
        let slice_param = match expected_pty {
            Some(Type::Ref { inner, .. }) => inner.is_slice(),
            Some(ty) => ty.is_slice(),
            None => matches!(hir_ty.map(|t| &t.kind), Some(HirTypeKind::Slice(_))),
        };
        if slice_param
            && matches!(
                self.check.expr_types.get(&expr.id),
                Some(Ty::VecList(_) | Ty::String)
            )
        {
            let mutable = param_mode == ParamMode::Mut;
            let place = self.as_view(bc, expr, mutable, span);
            let ty = self.place_ty(&bc.func, &place);
            if mutable && matches!(expected_pty, None | Some(Type::Ref { .. })) {
                let ref_ty = Type::Ref {
                    mutable,
                    inner: Box::new(ty),
                };
                let tmp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Borrow { mutable, place },
                    span,
                });
                return (ref_ty, Operand::move_local(tmp), false);
            }
            let value = if mutable {
                Operand::Move(place)
            } else {
                bc.value(ty.clone(), Rvalue::Use(Operand::Copy(place)), span)
            };
            return (ty, value, false);
        }
        let borrow = match expected_pty {
            Some(Type::Ref { mutable, .. }) => Some(*mutable),
            None if param_mode == ParamMode::Mut => Some(true),
            // A specialization has no registered signature yet. Preserve
            // ordinary read-mode ownership for collections and records,
            // and reborrow slice parameters backed by arrays.
            None if param_mode == ParamMode::Read
                && (slice_param
                    || self.effective_expr_ty(expr).is_some_and(|ty| {
                        self.read_by_reference(&ty)
                            || (matches!(ty, Ty::Named(..) | Ty::Option(_) | Ty::Array(..)) && !ty.is_copy(self.hir))
                    })) =>
            {
                Some(false)
            }
            _ => None,
        };
        let window = self.range_argument(bc, expr, param_mode == ParamMode::Mut, window_views);
        if matches!(expected_pty, Some(Type::Slice { mutable: true, .. }))
            && param_mode == ParamMode::Mut
        {
            let place = window.clone().unwrap_or_else(|| self.materialize_place(bc, expr, true, span));
            let (base, source) = self.storage_place(&bc.func, place);
            if matches!(source, Type::Array(..) | Type::Slice { mutable: true, .. }) {
                let op = self.full_slice(bc, base, &source, true, span);
                let ty = self.operand_ty(&bc.func, &op);
                return (ty, op, false);
            }
        }
        if let Some(mutable) = borrow {
            if let Some(Type::Ref { inner: exp_inner, .. }) = expected_pty {
                if matches!(self.effective_expr_ty(expr), Some(Ty::View(_) | Ty::MutView(_))) {
                    let op = self.lower_expr(bc, expr);
                    if let Type::Ref { mutable: src_mut, inner: src_inner } =
                        self.operand_ty(&bc.func, &op)
                    {
                        if src_inner == *exp_inner {
                            if mutable == src_mut {
                                return (Type::Ref { mutable, inner: src_inner }, op, false);
                            }
                            if src_mut && !mutable {
                                let tmp = bc.new_temp(
                                    Type::Ref { mutable: true, inner: src_inner.clone() },
                                    span,
                                );
                                bc.emit(Statement::Assign {
                                    place: Place::local(tmp),
                                    rvalue: Rvalue::Use(op),
                                    span,
                                });
                                let ref_ty = Type::Ref { mutable: false, inner: src_inner };
                                let out = bc.value(
                                    ref_ty.clone(),
                                    Rvalue::Borrow {
                                        mutable: false,
                                        place: Place::local(tmp).deref(),
                                    },
                                    span,
                                );
                                return (ref_ty, out, false);
                            }
                        }
                    }
                }
            }
            let is_window = window.is_some();
            let place = window.unwrap_or_else(|| self.materialize_place(bc, expr, mutable, span));
            let inner = self.place_ty(&bc.func, &place);
            // Defer non-window mutable loans across pure scalar projections
            // (put(mut data, data[1])). A slice and its header borrow must
            // become active together, after those projections are evaluated.
            let mut pending = pending_borrows.filter(|_| mutable && !is_window);
            let mut activate = |bc: &mut BodyCtx, stmt| match &mut pending {
                Some(stmts) => stmts.push(stmt),
                None => bc.emit(stmt),
            };
            let mut needs_slice_spec = false;
            let (place, inner) = match (&inner, expected_pty) {
                (Type::Array(_, n), Some(Type::Ref { inner: slice, .. })) if slice.is_slice() => {
                    // A callback has a fixed signature. Only named functions
                    // can specialize on the original array length.
                    if hir_ty.is_some() {
                        needs_slice_spec = true;
                        (place, inner)
                    } else {
                        let view = bc.new_temp((**slice).clone(), span);
                        activate(bc, Statement::Assign {
                            place: Place::local(view),
                            rvalue: Rvalue::Subslice {
                                place,
                                start: Operand::Const(ConstValue::U64(0)),
                                end: Operand::Const(ConstValue::U64((*n).into())),
                                mutable,
                            },
                            span,
                        });
                        (Place::local(view), (**slice).clone())
                    }
                }
                _ => (place, inner),
            };
            let ref_ty = Type::Ref {
                mutable,
                inner: Box::new(inner),
            };
            let ref_tmp = bc.new_temp(ref_ty.clone(), span);
            activate(bc, Statement::Assign {
                place: Place::local(ref_tmp),
                rvalue: Rvalue::Borrow { mutable, place },
                span,
            });
            return (ref_ty, Operand::Move(Place::local(ref_tmp)), needs_slice_spec);
        }
        let is_window = window.is_some();
        let arg_op = match (window, expected_pty) {
            (Some(w), _) => Operand::Copy(w),
            (None, Some(exp)) => self.lower_expr_coerced(bc, expr, exp, span),
            (None, None) => self.lower_expr(bc, expr),
        };
        let arg_ty = self.operand_ty(&bc.func, &arg_op);
        if matches!(expected_pty, Some(Type::Slice { mutable: false, .. })) {
            if let (Type::Slice { mutable: true, .. }, Operand::Move(place)) = (&arg_ty, &arg_op) {
                // Only lend the header for this call. Moving a mutable
                // slice would invalidate subsequent uses by its owner.
                let ty = Type::Ref {
                    mutable: false,
                    inner: Box::new(arg_ty),
                };
                let shared = bc.value(
                    ty.clone(),
                    Rvalue::Borrow {
                        mutable: false,
                        place: place.clone(),
                    },
                    span,
                );
                return (ty, shared, true);
            }
            let needs_slice_spec = matches!(arg_ty, Type::Array(_, _));
            let arg_op = if is_window {
                arg_op
            } else {
                self.freeze_call_operand(bc, arg_op, span)
            };
            return (arg_ty, arg_op, needs_slice_spec);
        }
        // Capture every by-value place now, including plain locals.
        // A later argument may mutate its source before the call.
        let is_conc_arg = matches!(
            self.check.expr_types.get(&expr.id),
            Some(Ty::AtomicU64 | Ty::AtomicBool | Ty::Chan(_) | Ty::Lock(_))
        );
        if param_mode == ParamMode::Take && (t10::t10_owned_contains(&self.module, &arg_ty) || is_conc_arg) {
            t10::mark_moved_expr(bc, expr);
        }
        let arg_op = if is_window {
            arg_op
        } else {
            self.freeze_call_operand(bc, arg_op, span)
        };
        (arg_ty, arg_op, false)
    }

    fn lower_known_call(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        self.lower_known_call_with_recv(bc, hfn, args, call_hir_id, None, span)
    }

    fn lower_known_call_with_recv(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        recv_type_args: Option<&[Ty]>,
        span: MirSpan,
    ) -> Operand {
        let type_args = self.specialization_args(hfn, call_hir_id, recv_type_args);
        self.lower_known_call_instance(bc, hfn, args, call_hir_id, type_args, span)
    }

    fn lower_known_call_instance(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        mut callee_type_args: Vec<Ty>,
        span: MirSpan,
    ) -> Operand {
        let fid = self.lookup_func(&hfn.def_id);
        let mut call_args = Vec::new();
        let mut window_views = HashMap::new();
        let mut needs_slice_spec = false;
        let mut spec_param_tys = Vec::new();
        let mut callbacks = Vec::new();
        let mut slots = Vec::with_capacity(args.len());
        let mut next_positional = 0;
        for a in args {
            let i = if let Some(label) = &a.label {
                hfn.params.iter().position(|p| p.name == *label)
            } else {
                let i = next_positional;
                next_positional += 1;
                Some(i)
            };
            let Some(i) = i.filter(|&i| i < hfn.params.len()) else {
                return self.unsupported_value(Self::mir_span(a.span), "unmatched call argument");
            };
            slots.push(i);
        }
        let mut seen = vec![false; hfn.params.len()];
        for (a, &i) in args.iter().zip(&slots) {
            if seen[i] {
                return self.unsupported_value(Self::mir_span(a.span), "call argument supplied twice");
            }
            seen[i] = true;
        }
        self.collect_window_mutability(
            bc,
            args,
            |idx, _| hfn.params[slots[idx]].mode == ParamMode::Mut,
            &mut window_views,
        );
        let mut evaluated: Vec<Option<(Type, Vec<Operand>)>> = vec![None; hfn.params.len()];
        let mut pending_borrows = Vec::new();
        // Evaluate explicit arguments in source order. Parameter order only
        // determines where the already evaluated values are passed.
        for (a, i) in args.iter().zip(slots) {
            let p = &hfn.params[i];
            // Reflection is expanded after type checking. Resolve a direct generic
            // parameter against this iteration's field before keying its callee.
            if let Some(declared) = &p.ty {
                let actual = match &a.value.kind {
                    HirExprKind::FieldProject { base, field_local, .. } => {
                        self.resolve_comptime_proj(base, *field_local).map(|(_, _, t)| t)
                    }
                    HirExprKind::MethodCall { base, method, args: margs, .. }
                        if method == "as_view" && margs.is_empty() =>
                    {
                        if let HirExprKind::FieldProject { base, field_local, .. } = &base.kind {
                            self.resolve_comptime_proj(base, *field_local).and_then(|(_, _, t)| {
                                match t {
                                    Ty::Option(inner) => Some(Ty::Option(Box::new(Ty::View(inner)))),
                                    _ => None,
                                }
                            })
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(actual) = actual {
                    let declared = slime_check::resolve_hir_type(self.hir, declared);
                    let (mut param, mut field) = (&declared, &actual);
                    loop {
                        match (param, field) {
                            (Ty::VecList(p), Ty::VecList(a))
                            | (Ty::Option(p), Ty::Option(a))
                            | (Ty::Slice(p), Ty::Array(a, _) | Ty::VecList(a) | Ty::Slice(a)) => {
                                (param, field) = (p.as_ref(), a.as_ref());
                            }
                            (Ty::View(p), a) | (Ty::MutView(p), a) => {
                                param = p.as_ref();
                                field = match a {
                                    Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                                    other => other,
                                };
                            }
                            (Ty::Map(pk, p), Ty::Map(ak, a)) if pk == ak => {
                                (param, field) = (p.as_ref(), a.as_ref());
                            }
                            _ => break,
                        }
                    }
                    if let Ty::TypeParam(index, _) = param {
                        let index = *index as usize;
                        if let Some(generic) = hfn.generics.get(index) {
                            if !self.reflected_bounds_ok(generic, field, a.value.span) {
                                return Operand::Const(ConstValue::Unit);
                            }
                        }
                        if let Some(slot) = callee_type_args.get_mut(index) {
                            if matches!(slot, Ty::Infer(_) | Ty::ComptimeProj | Ty::Error) {
                                *slot = field.clone();
                            } else if slot != field && *slot != Ty::Error {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "reflected field has type `{}`, expected `{}`",
                                        field.display(self.hir), slot.display(self.hir)
                                    ))
                                    .with_code("E0301")
                                    .with_primary(a.value.span, "conflicting type argument"),
                                );
                                return Operand::Const(ConstValue::Unit);
                            }
                        }
                    }
                }
            }
            let expected_pty = fid
                .and_then(|id| self.module.functions[id.index()].locals.get(i))
                .map(|l| l.ty.clone());
            if matches!(p.ty.as_ref().map(|t| &t.kind), Some(HirTypeKind::Fn { .. })) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
                if let Some((function, values)) = self.resolve_callback(bc, &a.value) {
                    let captures = values.iter().map(|v| self.operand_ty(&bc.func, v)).collect();
                    callbacks.push(callbacks::Callback { index: i, function, captures });
                    let values = values.into_iter()
                        .map(|value| self.freeze_call_operand(bc, value, span))
                        .collect();
                    evaluated[i] = Some((Type::Unit, values));
                } else {
                    // A runtime selection has a concrete signature but no single target.
                    // Pass the function pointer as a normal parameter, snapshotting it
                    // before later arguments can change the selection.
                    let value = self.lower_expr(bc, &a.value);
                    let ty = self.operand_ty(&bc.func, &value);
                    if !matches!(ty, Type::Func(_)) {
                        return self.unsupported_value(Self::mir_span(a.span), "expected a non-escaping function argument");
                    }
                    evaluated[i] = Some((ty, vec![self.freeze_call_operand(bc, value, span)]));
                }
                continue;
            }
            if !self.is_pure_deferred_call_arg(a, p.mode) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
            }
            let (arg_ty, arg_op, slice_spec) = self.lower_call_operand(
                bc,
                &a.value,
                p.mode,
                expected_pty.as_ref(),
                p.ty.as_ref(),
                &mut window_views,
                Some(&mut pending_borrows),
                span,
            );
            needs_slice_spec |= slice_spec;
            evaluated[i] = Some((arg_ty, vec![arg_op]));
        }
        // Activate deferred exclusive loans before defaults or the call itself.
        for stmt in pending_borrows {
            bc.emit(stmt);
        }
        // Defaults run after explicit source arguments in declaration order, with
        // earlier evaluated parameters bound in a scoped environment.
        let mut saved_locals: Vec<(HirLocalId, Option<LocalId>)> = Vec::new();
        let mut saved_refs: Vec<(LocalId, Option<bool>)> = Vec::new();
        let mut saved_callbacks = Vec::new();
        for (i, p) in hfn.params.iter().enumerate() {
            let need_binding = hfn.params[i + 1..].iter().any(|later| later.default.is_some());
            let (slot_ty, slot_values) = if let Some((ty, values)) = evaluated[i].take() {
                (Some(ty), values)
            } else if let Some(ref def_expr) = p.default {
                let expected_pty = fid
                    .and_then(|id| self.module.functions[id.index()].locals.get(i))
                    .map(|l| l.ty.clone());
                let key = (hfn.def_id, i);
                if self.active_defaults.contains(&key) {
                    let src = SrcSpan::new(
                        slime_diagnostics::FileId(def_expr.span.file.0),
                        def_expr.span.start,
                        def_expr.span.end,
                    );
                    self.diagnostics.push(
                        Diagnostic::error("cyclic default argument expansion")
                            .with_code("E0301")
                            .with_primary(src, "default argument calls itself through an omitted parameter"),
                    );
                    return Operand::Const(ConstValue::Unit);
                }
                let outer_type_args = std::mem::replace(&mut self.type_args, callee_type_args.clone());
                let mut def_windows = HashMap::new();
                self.active_defaults.push(key);
                let (def_ty, def_op, slice_spec) = self.lower_call_operand(
                    bc,
                    def_expr,
                    p.mode,
                    expected_pty.as_ref(),
                    p.ty.as_ref(),
                    &mut def_windows,
                    None,
                    span,
                );
                self.active_defaults.pop();
                self.type_args = outer_type_args;
                needs_slice_spec |= slice_spec;
                (Some(def_ty), vec![def_op])
            } else {
                let expected = fid
                    .and_then(|id| self.module.functions[id.index()].locals.get(i))
                    .map(|local| local.ty.clone());
                (expected, Vec::new())
            };
            if need_binding {
                if let Some(cb) = callbacks.iter().find(|c| c.index == i) {
                    let prev = bc.callbacks.insert(p.local, (cb.function, slot_values.clone()));
                    saved_callbacks.push((p.local, prev));
                } else if let Some(op) = slot_values.first() {
                    let is_ref = slot_ty.as_ref().is_some_and(|t| matches!(t, Type::Ref { .. }));
                    let ml = match op {
                        Operand::Copy(pl) | Operand::Move(pl) if pl.is_plain_local() => pl.local,
                        _ => {
                            let ty = self.operand_ty(&bc.func, op);
                            let tmp = bc.new_temp(ty, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(op.clone()),
                                span,
                            });
                            tmp
                        }
                    };
                    let prev = bc.locals.insert(p.local, ml);
                    saved_locals.push((p.local, prev));
                    if is_ref {
                        let prev_ref = bc.is_ref_param.insert(ml, true);
                        saved_refs.push((ml, prev_ref));
                    }
                }
            }
            if let Some(ty) = slot_ty {
                spec_param_tys.push(ty);
            }
            call_args.extend(slot_values);
        }
        for (ml, prev) in saved_refs.into_iter().rev() {
            match prev {
                Some(v) => { bc.is_ref_param.insert(ml, v); }
                None => { bc.is_ref_param.remove(&ml); }
            }
        }
        for (hl, prev) in saved_locals.into_iter().rev() {
            match prev {
                Some(v) => { bc.locals.insert(hl, v); }
                None => { bc.locals.remove(&hl); }
            }
        }
        for (hl, prev) in saved_callbacks.into_iter().rev() {
            match prev {
                Some(v) => { bc.callbacks.insert(hl, v); }
                None => { bc.callbacks.remove(&hl); }
            }
        }
        callbacks.sort_by_key(|cb| cb.index);
        let clock = self.clock_for(bc, hfn);
        if clock.is_some() && hfn.body.is_none() {
            return self.unsupported_value(span, "cannot provide Clock.Fixed to a foreign function");
        }
        call_args.extend(clock.map(Operand::copy_local));
        let target_fid = match fid {
            Some(id) if (clock.is_none() && !needs_slice_spec) || hfn.body.is_none() => id,
            Some(id) => {
                let ret_ty = if !hfn.generics.is_empty() {
                    self.check
                        .expr_types
                        .get(&call_hir_id)
                        .map(|ty| self.lower_checked_ty(&slime_check::ty::subst_ty(ty, &self.type_args)))
                        .unwrap_or_else(|| self.module.functions[id.index()].ret_ty.clone())
                } else {
                    self.module.functions[id.index()].ret_ty.clone()
                };
                self.monomorphize_fn(hfn, &spec_param_tys, ret_ty, &callbacks, callee_type_args, clock.is_some())
            }
            None => {
                let ret_ty = self.check.expr_types.get(&call_hir_id)
                    .map(|ty| self.lower_checked_ty(ty))
                    .unwrap_or(Type::Unit);
                self.monomorphize_fn(hfn, &spec_param_tys, ret_ty, &callbacks, callee_type_args, clock.is_some())
            }
        };
        // An in-place rebuild cannot change other callers of a cached specialization.
        if self.external_func_map.is_some() && fixed_clock::has_callback_params(&self.module.functions[target_fid.index()]) {
            self.dynamic_clock = true;
        }
        self.emit_direct_call(bc, target_fid, call_args, span)
    }

    fn freeze_call_operand(&self, bc: &mut BodyCtx, value: Operand, span: MirSpan) -> Operand {
        if matches!(value, Operand::Const(_) | Operand::FuncRef(_)) {
            return value;
        }
        let ty = self.operand_ty(&bc.func, &value);
        let temp = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(temp), rvalue: Rvalue::Use(value), span,
        });
        if self.module.is_type_copy(&ty) {
            Operand::Copy(Place::local(temp))
        } else {
            Operand::Move(Place::local(temp))
        }
    }

    fn lower_method_call(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        if method == "clone" && args.is_empty() {
            if let Some(value) = self.lower_derived_clone(bc, base, span) {
                return value;
            }
        }
        if let Some(value) = self.lower_secret_method(bc, base, method, args) {
            return value;
        }
        if let Some(value) = self.lower_t12_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.lower_t10_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Iter(_))) {
            if let Some(value) = self.lower_iter_terminal(bc, base, method, args, call_hir_id, span) {
                return value;
            }
        }
        if let Some(value) = self.comptime_variant_method(bc, base, method, args, span) {
            return value;
        }
        if let Some(value) = self.comptime_field_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.comptime_has_attr(base, method, args) {
            return value;
        }
        if let Some(value) = self.owned_or_span_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        // Embedded `std/` inherent and static methods attached to built-in types (lazily lowered on demand).
        if let Some(recv_chk) = self.check.expr_types.get(&base.id) {
            let concrete = slime_check::ty::subst_ty(recv_chk, &self.type_args);
            let (is_static, owner) = match &concrete {
                Ty::TypeRef(inner) => (true, slime_check::ty::builtin_method_owner(inner)),
                other => (false, slime_check::ty::builtin_method_owner(other)),
            };
            if let Some((sym, recv_args)) = owner {
                if let Some(&mid) = self
                    .hir
                    .builtin_inherent_methods
                    .get(&(sym, method.to_owned()))
                {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        let static_ok = !hfn.params.first().is_some_and(|p| p.name == "self");
                        if hfn.body.is_some() && (!is_static || static_ok) {
                            if is_static {
                                return self.lower_known_call_with_recv(
                                    bc,
                                    &hfn,
                                    args,
                                    call_hir_id,
                                    Some(&recv_args),
                                    span,
                                );
                            }
                            let mut actual = Vec::with_capacity(args.len() + 1);
                            actual.push(HirCallArg {
                                label: None,
                                mode: ArgMode::Normal,
                                value: base.clone(),
                                span: base.span,
                            });
                            actual.extend_from_slice(args);
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                &actual,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }
        if let Some(value) = self.text_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.collection_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Range(_))) && matches!(method, "rev" | "step_by") {
            return self.adapt_range(bc, base, args.first().map(|a| &a.value), span);
        }
        if method == "try_from" && args.len() == 1 {
            if let Some(Ty::Option(dst)) = self.check.expr_types.get(&call_hir_id).cloned() {
                if matches!(*dst, Ty::Int(_)) && matches!(self.check.expr_types.get(&base.id), Some(Ty::TypeRef(_))) {
                    return self.try_integer(bc, &args[0].value, &dst, span);
                }
            }
        }
        if method == "from_bits"
            && args.len() == 1
            && matches!(self.check.expr_types.get(&base.id), Some(Ty::TypeRef(_)))
        {
            match self.check.expr_types.get(&call_hir_id) {
                Some(Ty::Float(FloatTy::F32)) => {
                    let val = self.lower_expr(bc, &args[0].value);
                    return emit_cast(bc, CastKind::BitsToF32, val, Type::F32, span);
                }
                Some(Ty::Float(FloatTy::F64)) => {
                    let val = self.lower_expr(bc, &args[0].value);
                    return emit_cast(bc, CastKind::BitsToF64, val, Type::F64, span);
                }
                _ => {}
            }
        }
        // Target-typed `table.new()` / `table.with_capacity(n)` / `columns.with_capacity(n)`.
        if matches!(method, "new" | "with_capacity") {
            if let HirExprKind::Path {
                res: Resolution::Builtin(sym @ (BuiltinSym::Table | BuiltinSym::Columns)),
                ..
            } = &base.kind
            {
                let call_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                if let Some(Ty::Table(elem_chk)) = call_ty.as_ref().filter(|_| *sym == BuiltinSym::Table) {
                    let elem = self.lower_checked_ty(elem_chk);
                    let (etid, tid) = self.ensure_table_type(elem);
                    let raw_cap = args
                        .first()
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(8)));
                    let cap = self.coerce_u32_index(bc, raw_cap, span);
                    let tmp = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::TableNew { table_id: tid, capacity: cap },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                if let Some(Ty::Columns(elem_chk)) = call_ty.as_ref().filter(|_| *sym == BuiltinSym::Columns) {
                    let elem = self.lower_checked_ty(elem_chk);
                    let (etid, _) = self.ensure_table_type(elem);
                    let raw_cap = args
                        .first()
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(0)));
                    let cap = self.coerce_u32_index(bc, raw_cap, span);
                    let tmp = bc.new_temp(Type::Columns(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: cap },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
            }
        }
        // Static `table.<T>.new()` / `table.<T>.with_capacity(n)`.
        if let HirExprKind::TypeApply { expr, type_args } = &base.kind {
            if matches!(&expr.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Table), .. }) {
                let elem = type_args
                    .first()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Type::Unit);
                let (etid, tid) = self.ensure_table_type(elem);
                let raw_cap = args
                    .first()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .unwrap_or(Operand::Const(ConstValue::U32(8)));
                let cap = match self.operand_ty(&bc.func, &raw_cap) {
                    Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, raw_cap, Type::U32, span),
                    Type::U64 => emit_cast(bc, CastKind::U64ToU32Checked, raw_cap, Type::U32, span),
                    _ => raw_cap,
                };
                let tmp = bc.new_temp(Type::Table(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::TableNew {
                        table_id: tid,
                        capacity: cap,
                    },
                    span,
                });
                return Operand::Move(Place::local(tmp));
            }
            if matches!(&expr.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Columns), .. }) {
                let elem = type_args
                    .first()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Type::Unit);
                let (etid, _) = self.ensure_table_type(elem);
                let raw_cap = args
                    .first()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .unwrap_or(Operand::Const(ConstValue::U32(0)));
                let cap = self.coerce_u32_index(bc, raw_cap, span);
                let tmp = bc.new_temp(Type::Columns(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::ColumnsNew {
                        elem_type: etid,
                        capacity: cap,
                    },
                    span,
                });
                return Operand::Move(Place::local(tmp));
            }
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &expr.kind {
                if let Some(&mid) = self.resolve_method_def_id(*did, method, call_hir_id) {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        if self.lookup_func(&mid).is_some()
                            || (callbacks::is_template(&hfn) && hfn.body.is_some())
                        {
                            let recv_args: Vec<Ty> = type_args
                                .iter()
                                .map(|t| {
                                    slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(self.hir, t),
                                        &self.type_args,
                                    )
                                })
                                .collect();
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                args,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Builtin(sym @ (BuiltinSym::Mat2 | BuiltinSym::Mat3)), ..
        } = &base.kind {
            let n = if *sym == BuiltinSym::Mat2 { 2 } else { 3 };
            return self.small_matrix(bc, n, method, args, span);
        }
        // Static `mat4.identity()` / `mat4.from_cols(...)`.
        if let HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Mat4),
            ..
        } = &base.kind
        {
            if method == "identity" {
                return Operand::Const(ConstValue::Mat4([
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0,
                ]));
            }
            if method == "from_cols" && args.len() == 4 {
                let mut flat = Vec::with_capacity(16);
                for a in args {
                    let op = self.lower_expr(bc, &a.value);
                    let t = bc.new_temp(Type::Vec4, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(t),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    for i in 0..4u32 {
                        flat.push(Operand::Copy(Place::local(t).field(i)));
                    }
                }
                let out = bc.new_temp(Type::Mat4, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Mat4,
                        operands: flat,
                    },
                    span,
                });
                return Operand::Copy(Place::local(out));
            }
        }

        // Static `Tape.generate(len, |tick| ...)` -> `Replay.tape_generate`.
        if matches!(
            &base.kind,
            HirExprKind::Path {
                res: Resolution::Builtin(BuiltinSym::Tape),
                ..
            }
        ) && method == "generate"
        {
            let raw_len = args
                .first()
                .map(|a| self.lower_expr(bc, &a.value))
                .unwrap_or(Operand::Const(ConstValue::U32(0)));
            let len_op = if self.operand_ty(&bc.func, &raw_len) == Type::I32 {
                emit_cast(bc, CastKind::I32ToU32Wrap, raw_len, Type::U32, span)
            } else {
                raw_len
            };
            let mut cargs = vec![len_op];
            if let Some(HirExprKind::Closure { params, body, .. }) =
                args.get(1).map(|a| &a.value.kind)
            {
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&body.id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let (cb_id, extra_args) = self.synthesize_value_callback(
                    bc,
                    "tape_gen_cb",
                    vec![Type::U32],
                    params,
                    ret_ty,
                    body,
                    span,
                );
                cargs.push(Operand::FuncRef(cb_id));
                cargs.extend(extra_args);
            }
            let out = bc.new_temp(Type::U64, span);
            bc.emit(Statement::CapabilityCall {
                cap: "Replay".to_owned(),
                method: "tape_generate".to_owned(),
                args: cargs,
                dst: Some(Place::local(out)),
                span,
            });
            return Operand::Copy(Place::local(out));
        }

        // Instance methods on `Tape<I>`, `Run<W, I>`, and `Branch<W, I, P>` -> `Replay.*`.
        if let Some(base_chk) = self.check.expr_types.get(&base.id).cloned() {
            match base_chk {
                Ty::Tape(_) if method == "shift" => {
                    let recv = self.lower_expr(bc, base);
                    let delta = self.lower_expr(bc, &args[0].value);
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "tape_shift".to_owned(),
                        args: vec![recv, delta],
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                Ty::Run(w_ty, _) => {
                    let world_ty = self.lower_checked_ty(&w_ty);
                    match method {
                        "final_state" => {
                            let recv = self.lower_expr(bc, base);
                            let out = bc.new_temp(world_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_final_state".to_owned(),
                                args: vec![recv],
                                dst: Some(Place::local(out)),
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "at" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = self.lower_expr(bc, &args[0].value);
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let val_tmp = bc.new_temp(world_ty.clone(), span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_at".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(val_tmp)),
                                span,
                            });
                            let eid = self.ensure_result_enum(world_ty, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![val_op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "first" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.first().map(|a| &a.value.kind)
                            {
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_first_cb",
                                    vec![world_ty.clone()],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let tup_ty = Type::Tuple(vec![Type::Bool, Type::U32, world_ty.clone()]);
                            let raw = bc.new_temp(tup_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_first".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let pair_ty = Type::Tuple(vec![Type::U32, world_ty.clone()]);
                            let eid = self.ensure_option_enum(pair_ty.clone());
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let pair_tmp = bc.new_temp(pair_ty, span);
                            let state_op =
                                self.read_place_op(&bc.func, Place::local(raw).field(2));
                            bc.emit(Statement::Assign {
                                place: Place::local(pair_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        state_op,
                                    ],
                                },
                                span,
                            });
                            let pair_op = self.read_place_op(&bc.func, Place::local(pair_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 1,
                                    },
                                    operands: vec![pair_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "branch" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("after"))
                                .or_else(|| args.first())
                                .map(|a| self.lower_expr(bc, &a.value))
                                .unwrap_or(Operand::Const(ConstValue::U32(0)));
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let br = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_branch".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(br)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(br))],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "replay" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(p) = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("params"))
                                .or_else(|| args.first())
                            {
                                cargs.push(self.lower_expr(bc, &p.value));
                            }
                            let nr = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_replay".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(nr)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(nr))],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "diff" => {
                            let recv = self.lower_expr(bc, base);
                            let other = self.lower_expr(bc, &args[0].value);
                            let mut cargs = vec![recv, other];
                            let mut obs_ty = Type::I32;
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.get(1).map(|a| &a.value.kind)
                            {
                                obs_ty = self
                                    .check
                                    .expr_types
                                    .get(&body.id)
                                    .map(|t| self.lower_checked_ty(t))
                                    .unwrap_or(Type::I32);
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_diff_cb",
                                    vec![world_ty],
                                    params,
                                    obs_ty.clone(),
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let raw_ty = Type::Tuple(vec![
                                Type::Bool,
                                Type::U32,
                                obs_ty.clone(),
                                obs_ty.clone(),
                            ]);
                            let raw = bc.new_temp(raw_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_diff".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let wit_ty = Type::Tuple(vec![Type::U32, obs_ty.clone(), obs_ty]);
                            let opt_eid = self.ensure_option_enum(wit_ty.clone());
                            let opt_tmp = bc.new_temp(Type::Enum(opt_eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let wit_tmp = bc.new_temp(wit_ty, span);
                            let l_op = self.read_place_op(&bc.func, Place::local(raw).field(2));
                            let r_op = self.read_place_op(&bc.func, Place::local(raw).field(3));
                            bc.emit(Statement::Assign {
                                place: Place::local(wit_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        l_op,
                                        r_op,
                                    ],
                                },
                                span,
                            });
                            let wit_op = self.read_place_op(&bc.func, Place::local(wit_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 1,
                                    },
                                    operands: vec![wit_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            let res_eid = self.ensure_result_enum(Type::Enum(opt_eid), Type::U32);
                            let out = bc.new_temp(Type::Enum(res_eid), span);
                            let opt_op = self.read_place_op(&bc.func, Place::local(opt_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: res_eid,
                                        variant: 0,
                                    },
                                    operands: vec![opt_op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        _ => {}
                    }
                }
                Ty::Branch(_, _, _) => match method {
                    "set_params" => {
                        let recv = self.lower_expr(bc, base);
                        let p = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_set_params".to_owned(),
                            args: vec![recv, p],
                            dst: None,
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Const(ConstValue::Unit)],
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "run" => {
                        let recv = self.lower_expr(bc, base);
                        let raw_n = args
                            .first()
                            .map(|a| self.lower_expr(bc, &a.value))
                            .unwrap_or(Operand::Const(ConstValue::U32(0)));
                        let n_op = if self.operand_ty(&bc.func, &raw_n) == Type::I32 {
                            emit_cast(bc, CastKind::I32ToU32Wrap, raw_n, Type::U32, span)
                        } else {
                            raw_n
                        };
                        let nr = bc.new_temp(Type::U64, span);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_run".to_owned(),
                            args: vec![recv, n_op],
                            dst: Some(Place::local(nr)),
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::U64, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Copy(Place::local(nr))],
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Static capability call (`Clock.delta_secs()`, `Gpu.draw_instanced(...)`).
        if let HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } = &base.kind
        {
            if let Some(cap) = b.capability_name() {
                if let ("Clock", Some(delta)) = (cap, bc.fixed_clock) {
                    return match method {
                        "delta_secs" => Operand::copy_local(delta),
                        _ => self.unsupported_value(span, &format!("Clock.Fixed does not support Clock.{method}")),
                    };
                }
                let mut cargs = Vec::new();
                for (index, a) in args.iter().enumerate() {
                    // Shader entry points belong to the GPU module. Keep
                    // their host ABI slots without constructing CPU FuncRefs.
                    if cap == "Gpu"
                        && matches!((method, index), ("dispatch", 0) | ("draw_instanced", 0 | 1))
                        && matches!(&a.value.kind, HirExprKind::Path { res: Resolution::Def(id), .. }
                            if self.hir.fns.get(id).is_some_and(|f| f.attrs.gpu_stage.is_some()))
                    {
                        cargs.push(Operand::Const(ConstValue::Unit));
                        continue;
                    }
                    if let Some(place) = self.lower_place(bc, &a.value) {
                        let pty = self.place_ty(&bc.func, &place);
                        if !self.module.is_type_copy(&pty) {
                            let ref_tmp = bc.new_temp(
                                Type::Ref {
                                    mutable: false,
                                    inner: Box::new(pty),
                                },
                                span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_tmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place,
                                },
                                span,
                            });
                            cargs.push(Operand::Copy(Place::local(ref_tmp)));
                            continue;
                        }
                    }
                    cargs.push(self.lower_expr(bc, &a.value));
                }
                if cap == "Net" && method == "wait" && args.len() == 4 {
                    return self.lower_net_wait(bc, args, span);
                }
                if cap == "Clock" && matches!(method, "deadline_after_ns" | "is_expired") {
                    let arg = self.lower_expr(bc, &args[0].value);
                    let arg_u64 = self.coerce_u64(bc, arg, span);
                    let now = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Clock".to_owned(),
                        method: "now_ns".to_owned(),
                        args: Vec::new(),
                        dst: Some(Place::local(now)),
                        span,
                    });
                    return if method == "deadline_after_ns" {
                        bc.value(
                            Type::U64,
                            Rvalue::BinaryOp { op: BinOp::SatAdd, lhs: Operand::Copy(Place::local(now)), rhs: arg_u64 },
                            span,
                        )
                    } else {
                        let not_max = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Ne,
                                lhs: arg_u64.clone(),
                                rhs: Operand::Const(ConstValue::U64(u64::MAX)),
                            },
                            span,
                        );
                        let reached = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::Copy(Place::local(now)), rhs: arg_u64 },
                            span,
                        );
                        bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::And, lhs: not_max, rhs: reached },
                            span,
                        )
                    };
                }
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let dst = if ret_ty != Type::Unit {
                    Some(bc.new_temp(ret_ty, span))
                } else {
                    None
                };
                bc.emit(Statement::CapabilityCall {
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                    args: cargs,
                    dst: dst.map(Place::local),
                    span,
                });
                return dst
                    .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                    .unwrap_or(Operand::Const(ConstValue::Unit));
            }
        }

        // SockAddr / FsMeta value helpers (`SockAddr.loopback(port)`, `SockAddr.new(ip, port)`, `.ip()`, `.port()`, `.size()`, ...).
        if let Some(base_ty) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            match (&base_ty, method) {
                (Ty::TypeRef(inner), "loopback") if matches!(inner.as_ref(), Ty::SockAddr) && args.len() == 1 => {
                    let port = self.lower_expr(bc, &args[0].value);
                    let tmp = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Tuple,
                            operands: vec![Operand::Const(ConstValue::U32(0x7f00_0001)), port],
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::SockAddr) && args.len() == 2 => {
                    let ip = self.lower_expr(bc, &args[0].value);
                    let port = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Tuple,
                            operands: vec![ip, port],
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                (Ty::SockAddr, "ip" | "port") if args.is_empty() => {
                    let idx = if method == "ip" { 0 } else { 1 };
                    let place = self.lower_place(bc, base).unwrap_or_else(|| {
                        let v = self.lower_expr(bc, base);
                        let t = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                        bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(v), span });
                        Place::local(t)
                    });
                    return Operand::Copy(place.field(idx));
                }
                (Ty::FsMeta, "path_hash" | "dev_inode" | "size" | "mtime_ns") if args.is_empty() => {
                    let idx = match method { "path_hash" => 0, "dev_inode" => 1, "size" => 2, _ => 3 };
                    let place = self.lower_place(bc, base).unwrap_or_else(|| {
                        let v = self.lower_expr(bc, base);
                        let t = bc.new_temp(Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]), span);
                        bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(v), span });
                        Place::local(t)
                    });
                    return Operand::Copy(place.field(idx));
                }
                _ => {}
            }
        }

        // Owned linear effect handle calls (`File.read`, `TcpStream.write`, `DbTx.commit`, `DbRows.get_i64`, ...).
        if let Some(Ty::BuiltinHandle(hk)) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            let h = self.lower_expr(bc, base);
            if hk.is_consuming_method(method) {
                t10::mark_moved_expr(bc, base);
            }
            let mut cargs = Vec::with_capacity(args.len() + 1);
            cargs.push(h);
            let consumes_arg0 = matches!(
                (hk.name(), method),
                ("TlsServerCtx", "accept") | ("TlsClientCtx", "connect")
            );
            for (index, a) in args.iter().enumerate() {
                if consumes_arg0 && index == 0 {
                    t10::mark_moved_expr(bc, &a.value);
                }
                if !consumes_arg0 || index != 0 {
                    if let Some(place) = self.lower_place(bc, &a.value) {
                        let pty = self.place_ty(&bc.func, &place);
                        if !self.module.is_type_copy(&pty) {
                            let ref_tmp = bc.new_temp(
                                Type::Ref {
                                    mutable: false,
                                    inner: Box::new(pty),
                                },
                                span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_tmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place,
                                },
                                span,
                            });
                            cargs.push(Operand::Copy(Place::local(ref_tmp)));
                            continue;
                        }
                    }
                }
                cargs.push(self.lower_expr(bc, &a.value));
            }
            let ret_ty = self
                .check
                .expr_types
                .get(&call_hir_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit);
            let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
            bc.emit(Statement::CapabilityCall {
                cap: hk.cap().to_owned(),
                method: format!("{}_{}", hk.name().to_lowercase(), method),
                args: cargs,
                dst: dst.map(Place::local),
                span,
            });
            return dst
                .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                .unwrap_or(Operand::Const(ConstValue::Unit));
        }

        // Static enum tuple variant constructor `Shape.Circle(r)` OR static user associated fn (`Arena.new(...)`, `SynthState.new(...)`).
        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &base.kind
        {
            if let Some(vidx) = self.hir.enums.get(did)
                .and_then(|decl| decl.variants.iter().position(|v| v.name == method))
            {
                if let Some(eid) = self.enum_for_expr(call_hir_id) {
                    let ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: vidx as u32,
                            },
                            operands: ops,
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            if let Some(&mid) = self.resolve_method_def_id(*did, method, call_hir_id) {
                if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                    if self.lookup_func(&mid).is_some()
                        || (callbacks::is_template(&hfn) && hfn.body.is_some())
                    {
                        return self.lower_known_call(bc, &hfn, args, call_hir_id, span);
                    }
                }
            }
        }

        // Static trait-bounded associated calls (`T.default()` inside generic functions).
        if let HirExprKind::Path {
            res: Resolution::TypeParam(idx, _),
            ..
        } = &base.kind
        {
            if let Some(Ty::Named(did, recv_args)) = self
                .type_args
                .get(*idx as usize)
                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            {
                if let Some(&mid) = self.resolve_method_def_id(did, method, call_hir_id) {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        if self.lookup_func(&mid).is_some()
                            || (callbacks::is_template(&hfn) && hfn.body.is_some())
                        {
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                args,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }

        // User-defined inherent or trait impl methods (including generic trait bounds `T: Trait`).
        if let Some(Ty::Named(did, recv_args)) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|ty| {
                let mut concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                while let Ty::View(inner) | Ty::MutView(inner) = concrete {
                    concrete = *inner;
                }
                concrete
            })
        {
            if let Some(&mid) = self.resolve_method_def_id(did, method, call_hir_id) {
                if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                    if self.lookup_func(&mid).is_some()
                        || (callbacks::is_template(&hfn) && hfn.body.is_some())
                    {
                        let mut actual = Vec::with_capacity(args.len() + 1);
                        actual.push(HirCallArg {
                            label: None,
                            mode: ArgMode::Normal,
                            value: base.clone(),
                            span: base.span,
                        });
                        actual.extend_from_slice(args);
                        return self.lower_known_call_with_recv(
                            bc,
                            &hfn,
                            &actual,
                            call_hir_id,
                            Some(&recv_args),
                            span,
                        );
                    }
                }
            }
        }

        // SoA `table<T>` and array/slice instance methods on places.
        let receiver = match self.check.expr_types.get(&base.id) {
            Some(Ty::Array(..) | Ty::Slice(_) | Ty::Str) => Some(self.slice_source(bc, base, span)),
            _ => self.lower_place(bc, base),
        };
        if let Some(place) = receiver {
            let bty = self.place_ty(&bc.func, &place);
            if let Type::Array(elem, _) | Type::Slice { elem, .. } = &bty {
                if matches!(method, "as_slice" | "as_mut_slice") {
                    return self.full_slice(bc, place, &bty, method == "as_mut_slice", span);
                }
                if matches!(method, "swap" | "fill" | "copy_from") {
                    self.lower_slice_write(bc, place, *elem.clone(), method, args, span);
                    return Operand::Const(ConstValue::Unit);
                }
                if matches!(method, "split_at" | "split_at_mut" | "get") {
                    return self.lower_checked_slice_access(bc, place, *elem.clone(), method, &args[0].value, span);
                }
                if method == "sort_by" {
                    self.lower_slice_sort_by(bc, place, *elem.clone(), args, span);
                    return Operand::Const(ConstValue::Unit);
                }
            }
            if method == "as_bytes" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Str)) {
                return Operand::Copy(place);
            }
            if matches!(method, "len" | "is_empty") && matches!(bty, Type::Array(_, _) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }) {
                let len = match bty {
                    Type::Table(_) => Rvalue::TableLen { table: place },
                    Type::Columns(_) => Rvalue::ColumnsLen { columns: place },
                    Type::ColumnsView { .. } => Rvalue::ColumnsViewLen { view: place },
                    _ => Rvalue::Len(place),
                };
                let value = bc.value(Type::U32, len, span);
                if method == "is_empty" {
                    return bc.value(Type::Bool, Rvalue::BinaryOp {
                        op: BinOp::Eq, lhs: value, rhs: Operand::Const(ConstValue::U32(0)),
                    }, span);
                }
                return match self.check.pointer_width {
                    PointerWidth::W32 => value,
                    PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, value, Type::U64, span),
                };
            }
            if let Type::Table(etid) = bty {
                match method {
                    "insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let tmp = bc.new_temp(Type::Handle(tid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableInsert {
                                table: place,
                                value: val,
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    "try_insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Handle(tid), Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::TableTryInsert {
                                table: place,
                                value: val,
                                result_enum: eid,
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "get" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(val_tmp),
                            rvalue: Rvalue::TableGet {
                                table: place,
                                handle: h,
                            },
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "remove" => {
                        let h = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::TableRemove {
                            table: place,
                            handle: h,
                            dst: None,
                            span,
                        });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "swap_remove" => {
                        let h = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::TableSwapRemove {
                            table: place,
                            handle: h,
                            dst: None,
                            span,
                        });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "retain_cb",
                                    vec![Type::Ref {
                                        mutable: true,
                                        inner: Box::new(elem),
                                    }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableRetainMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "for_each_pair_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                let r = Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                };
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "pair_cb",
                                    vec![r.clone(), r],
                                    params,
                                    Type::Unit,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableForEachPairMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "into_columns" => {
                        let tmp = bc.new_temp(Type::Columns(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableIntoColumns { table: place },
                            span,
                        });
                        return Operand::Move(Place::local(tmp));
                    }
                    _ => {}
                }
            }
            if let Type::Columns(etid) = bty {
                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                match method {
                    "capacity" => {
                        let cap = bc.value(Type::U32, Rvalue::ColumnsCap { columns: place }, span);
                        return match self.check.pointer_width {
                            PointerWidth::W32 => cap,
                            PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, cap, Type::U64, span),
                        };
                    }
                    "reserve" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let additional = self.coerce_u32_index(bc, raw, span);
                        bc.emit(Statement::ColumnsReserve { columns: place, additional, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "clear" => {
                        bc.emit(Statement::ColumnsClear { columns: place, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::ColumnsPush { columns: place, value, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "try_push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::ColumnsTryPush { columns: place, value, result_enum: eid },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "get" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_op = bc.value(elem, Rvalue::ColumnsGetAt { columns: place, index: idx }, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "set" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let value = self.lower_expr(bc, &args[1].value);
                        bc.emit(Statement::ColumnsSetAt { columns: place, index: idx, value, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "pop" => {
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Gt, lhs: len, rhs: Operand::Const(ConstValue::U32(0)) },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::ColumnsPop { columns: place, dst: Some(Place::local(val_tmp)), span });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "remove" | "swap_remove" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        let stmt = if method == "remove" {
                            Statement::ColumnsRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        } else {
                            Statement::ColumnsSwapRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        };
                        bc.emit(stmt);
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "col_retain_cb",
                                    vec![Type::Ref { mutable: true, inner: Box::new(elem) }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::ColumnsRetainMut {
                                columns: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "project" => {
                        return self.lower_columns_project(bc, base, args, false, span);
                    }
                    "into_table" => {
                        let (_, tid) = self.ensure_table_type(elem);
                        let tmp = bc.new_temp(Type::Table(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsIntoTable { columns: place, table_id: tid },
                            span,
                        });
                        return Operand::Move(Place::local(tmp));
                    }
                    _ => {}
                }
            }
        }

        // Vector, wrapping, saturating, checked, math, and Option/Result instance methods.
        // Share comparison semantics and left-to-right evaluation with the
        // free functions, including when a later argument mutates the receiver.
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Int(_) | Ty::Float(_))) {
            if let Some(sym @ (BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp
                | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnAtan
                | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot | BuiltinSym::FnFract)) = BuiltinSym::from_name(method)
            {
                return self.lower_math(bc, sym, base, args, span);
            }
        }
        let recv = self.lower_expr(bc, base);
        let rty = self.operand_ty(&bc.func, &recv);
        if rty.is_float() && args.is_empty() {
            if let Some(op) = BuiltinSym::from_name(method).and_then(unary_float_op) {
                return bc.value(rty, Rvalue::UnaryOp { op, operand: recv }, span);
            }
        }
        if rty.is_int() && args.is_empty() {
            if let Some((dst, mode)) = IntTy::conversion(method) {
                let target = self.lower_checked_ty(&Ty::Int(dst));
                return numeric::integer_cast(bc, recv, rty, target, dst, mode, span);
            }
        }
        match (method, &rty) {
            ("to_u32", Type::F32) => return emit_cast(bc, CastKind::F32ToU32Checked, recv, Type::U32, span),
            ("to_u32", Type::F64) => return emit_cast(bc, CastKind::F64ToU32Checked, recv, Type::U32, span),
            ("to_u32", Type::Bool) => return emit_cast(bc, CastKind::BoolToU32, recv, Type::U32, span),
            ("to_u32", Type::Enum(_)) => {
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(recv), span });
                return bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
            }
            ("to_bits", Type::F32) => return emit_cast(bc, CastKind::F32ToBits, recv, Type::U32, span),
            ("to_bits", Type::F64) => return emit_cast(bc, CastKind::F64ToBits, recv, Type::U64, span),
            ("wrap_u8" | "clamp_u8", t) if t.is_int() || t.is_float() => {
                return numeric::byte(bc, rty, recv, method == "clamp_u8", span);
            }
            ("count_ones" | "leading_zeros" | "trailing_zeros" | "rotate_left" | "rotate_right", t) if t.is_int() => {
                let x = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let k = args.first().map(|a| self.lower_expr(bc, &a.value));
                return numeric::bits(bc, method, self.check.expr_types.get(&base.id), rty, x, k, span);
            }
            ("pow", t) if t.is_int() && args.len() == 1 => {
                let source = self.check.expr_types.get(&base.id);
                let exp = self.lower_expr(bc, &args[0].value);
                let one = match rty {
                    Type::I64 => ConstValue::I64(1),
                    Type::U64 => ConstValue::U64(1),
                    Type::U32 => ConstValue::U32(1),
                    _ => ConstValue::I32(1),
                };
                let b_ml = bc.value_local(recv, rty.clone(), span);
                let e_ml = bc.value_local(exp, Type::U32, span);
                let acc_ml = bc.value_local(Operand::Const(one), rty.clone(), span);
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let odd = bc.func.add_block();
                let shift = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let nz = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                bc.fork(nz, body, done, span);
                bc.cur_block = body;
                let bit = bc.value(Type::U32, Rvalue::BinaryOp {
                    op: BinOp::BitAnd, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(1)),
                }, span);
                let is_odd = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: bit, rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                bc.fork(is_odd, odd, shift, span);
                bc.cur_block = odd;
                let next_acc = emit_source_binary(
                    bc, rty.clone(), source, BinOp::CheckedMul,
                    Operand::copy_local(acc_ml), Operand::copy_local(b_ml), span,
                );
                bc.emit(Statement::Assign { place: Place::local(acc_ml), rvalue: Rvalue::Use(next_acc), span });
                bc.jumps(shift);
                bc.cur_block = shift;
                let next_e = bc.value(Type::U32, Rvalue::BinaryOp {
                    op: BinOp::Shr, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(1)),
                }, span);
                bc.emit(Statement::Assign { place: Place::local(e_ml), rvalue: Rvalue::Use(next_e), span });
                let more = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                let sq_bb = bc.func.add_block();
                bc.fork(more, sq_bb, done, span);
                bc.cur_block = sq_bb;
                let next_b = emit_source_binary(
                    bc, rty, source, BinOp::CheckedMul,
                    Operand::copy_local(b_ml), Operand::copy_local(b_ml), span,
                );
                bc.emit(Statement::Assign { place: Place::local(b_ml), rvalue: Rvalue::Use(next_b), span });
                bc.jumps(head);
                bc.cur_block = done;
                return Operand::copy_local(acc_ml);
            }
            ("pow", Type::F32 | Type::F64) if args.len() == 1 => {
                let recv = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::FPow, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("dot", t) if t.is_vec() && args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len_sq", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::VecDot,
                        lhs: recv.clone(),
                        rhs: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len" | "length", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecLen,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("distance", t) if t.is_vec() && args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let diff = bc.value(rty, Rvalue::BinaryOp { op: BinOp::VecSub, lhs: rhs, rhs: recv }, span);
                return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand: diff }, span);
            }
            ("normalize", t) if t.is_vec() => {
                let tmp = bc.new_temp(rty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecNormalize,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub" | "saturating_mul", t) if t.is_int() => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let op = match method {
                    "wrapping_add" => BinOp::WrapAdd,
                    "wrapping_sub" => BinOp::WrapSub,
                    "wrapping_mul" => BinOp::WrapMul,
                    "saturating_add" => BinOp::SatAdd,
                    "saturating_sub" => BinOp::SatSub,
                    _ => BinOp::SatMul,
                };
                let result = bc.value(rty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span);
                let source = self.check.expr_types.get(&base.id);
                if method.starts_with("wrapping_") {
                    return wrap_to_source_width(bc, source, result, span);
                }
                let (min, max) = match source {
                    Some(Ty::Int(IntTy::U8)) => (ConstValue::U32(0), ConstValue::U32(u8::MAX.into())),
                    Some(Ty::Int(IntTy::U16)) => (ConstValue::U32(0), ConstValue::U32(u16::MAX.into())),
                    Some(Ty::Int(IntTy::I8)) => (ConstValue::I32(i8::MIN.into()), ConstValue::I32(i8::MAX.into())),
                    Some(Ty::Int(IntTy::I16)) => (ConstValue::I32(i16::MIN.into()), ConstValue::I32(i16::MAX.into())),
                    _ => return result,
                };
                return emit_clamp(bc, rty, result, Operand::Const(min), Operand::Const(max), span);
            }
            ("wrapping_shl" | "wrapping_shr", t) if t.is_int() => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let count = self.lower_expr(bc, &args[0].value);
                let source = self.check.expr_types.get(&base.id);
                let bits = narrow_width(source).unwrap_or_else(|| rty.int_bit_width().expect("integer"));
                let masked = bc.value(Type::U32, Rvalue::BinaryOp {
                    op: BinOp::BitAnd, lhs: count, rhs: Operand::Const(ConstValue::U32(bits - 1)),
                }, span);
                let op = if method == "wrapping_shl" { BinOp::Shl } else { BinOp::Shr };
                let result = bc.value(rty.clone(), Rvalue::BinaryOp { op, lhs, rhs: masked }, span);
                return wrap_to_source_width(bc, source, result, span);
            }
            ("wrapping_neg", t) if t.is_int() => {
                let result = bc.value(rty, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: recv }, span);
                return wrap_to_source_width(bc, self.check.expr_types.get(&base.id), result, span);
            }
            ("checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem", t) if t.is_int() => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let eid = self.ensure_option_enum(rty.clone());
                let source = self.check.expr_types.get(&base.id);
                let (value, invalid) = emit_fallible_integer(bc, method, rty, source, lhs, rhs, span);
                let narrow = wrap_to_source_width(bc, source, value.clone(), span);
                let invalid = if narrow == value {
                    invalid
                } else {
                    bc.select_operand(Type::Bool, invalid, span,
                        |_| Operand::Const(ConstValue::Bool(true)),
                        |bc| bc.value(Type::Bool, Rvalue::BinaryOp {
                            op: BinOp::Ne, lhs: narrow, rhs: value.clone(),
                        }, span))
                };
                return bc.select_operand(Type::Enum(eid), invalid, span,
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![],
                    }, span),
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![value],
                    }, span));
            }
            ("abs", ty) if ty.is_int() => return emit_int_abs(bc, rty, self.check.expr_types.get(&base.id), recv, span),
            ("to_char", Type::U32) => return recv,
            ("to_string", Type::F32 | Type::F64) => {
                if let Some(ty) = self.effective_expr_ty(base) {
                    let inner = match ty {
                        Ty::View(t) | Ty::MutView(t) => *t,
                        t => t,
                    };
                    return self.lower_display_value(bc, recv, rty, &inner, span);
                }
            }
            ("to_f32", Type::F32) | ("to_f64", Type::F64) => return recv,
            ("to_f64", Type::I32) => return emit_cast(bc, CastKind::I32ToF64, recv, Type::F64, span),
            ("to_f32", Type::I64) => return emit_cast(bc, CastKind::I64ToF32, recv, Type::F32, span),
            ("to_f32", Type::U64) => return emit_cast(bc, CastKind::U64ToF32, recv, Type::F32, span),
            ("to_f64", Type::U64) => return emit_cast(bc, CastKind::U64ToF64, recv, Type::F64, span),
            ("to_f64", Type::I64) => return emit_cast(bc, CastKind::I64ToF64, recv, Type::F64, span),
            ("to_f64", Type::U32) => return emit_cast(bc, CastKind::U32ToF64, recv, Type::F64, span),
            ("to_i64" | "trunc_i64", Type::F64) => return emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span),
            ("trunc_i64" | "to_i64", Type::F32) => {
                let wide = emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span);
                return emit_cast(bc, CastKind::F64ToI64Checked, wide, Type::I64, span);
            }
            ("trunc_i32" | "round_i32" | "ceil_i32" | "floor_i32", Type::F64) => {
                let recv = match method {
                    "round_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FRound, operand: recv }, span),
                    "ceil_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FCeil, operand: recv }, span),
                    "floor_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FFloor, operand: recv }, span),
                    _ => recv,
                };
                let wide = emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span);
                return emit_cast(bc, CastKind::I64ToI32Checked, wide, Type::I32, span);
            }
            ("to_f32", Type::I32) => return emit_cast(bc, CastKind::I32ToF32, recv, Type::F32, span),
            ("to_f32", Type::U32) => return emit_cast(bc, CastKind::U32ToF32, recv, Type::F32, span),
            ("to_f64", Type::F32) => return emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span),
            ("to_f32", Type::F64) => return emit_cast(bc, CastKind::F64ToF32, recv, Type::F32, span),
            ("trunc_i32" | "round_i32" | "ceil_i32" | "floor_i32", Type::F32) => {
                let recv = match method {
                    "round_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FRound, operand: recv }, span),
                    "ceil_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FCeil, operand: recv }, span),
                    "floor_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FFloor, operand: recv }, span),
                    _ => recv,
                };
                return emit_cast(bc, CastKind::F32ToI32Checked, recv, Type::I32, span);
            }
            ("is_some" | "is_none" | "is_ok" | "is_err", Type::Enum(_)) if args.is_empty() => {
                let tag = u32::from(matches!(method, "is_some" | "is_err"));
                return enum_tag_is(bc, recv, tag, span);
            }
            ("unwrap_or", Type::Enum(eid)) if args.len() == 1 => {
                let success = u32::from(matches!(self.check.expr_types.get(&base.id), Some(Ty::Option(_))));
                let elem = self.module.enums[eid.index()].variants[success as usize].payload[0].clone();
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(recv), span });
                let default = self.lower_expr(bc, &args[0].value);
                let fallback = bc.new_temp(elem.clone(), span);
                bc.emit(Statement::Assign { place: Place::local(fallback), rvalue: Rvalue::Use(default), span });
                let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
                let cond = bc.value(Type::Bool, Rvalue::BinaryOp {
                    lhs: tag, op: BinOp::Eq, rhs: Operand::Const(ConstValue::U32(success)),
                }, span);
                return bc.select_operand(elem, cond, span,
                    |bc| self.read_place_op(&bc.func, Place::local(tmp).downcast(success).field(0)),
                    |bc| self.read_place_op(&bc.func, Place::local(fallback)));
            }
            ("expect" | "unwrap", Type::Enum(eid)) => {
                let eid = *eid;
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(recv),
                    span,
                });
                let is_res = self.module.enums[eid.index()]
                    .variants
                    .first()
                    .is_some_and(|v| v.name == "Ok");
                let ok_tag = if is_res { 0u32 } else { 1u32 };
                let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(Type::Unit);
                let tag = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tag),
                    rvalue: Rvalue::EnumTag(Place::local(tmp)),
                    span,
                });
                let ok_bb = bc.func.add_block();
                let trap_bb = bc.func.add_block();
                let out = bc.new_temp(ok_ty, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag)),
                    targets: vec![(ok_tag as u64, ok_bb)],
                    otherwise: trap_bb,
                    span,
                });
                bc.cur_block = trap_bb;
                self.panic_with_cleanup(bc, span);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, Place::local(tmp).downcast(ok_tag).field(0))),
                    span,
                });
                return self.read_place_op(&bc.func, Place::local(out));
            }
            _ => {}
        }

        self.unsupported_value(span, &format!("unsupported method `{method}`"))
    }

    fn resolve_method_def_id(&self, did: DefId, method: &str, call_hir_id: HirId) -> Option<&DefId> {
        if let Some(&trait_id) = self.check.call_trait_ids.get(&call_hir_id) {
            if let Some(cands) = self.hir.all_trait_impl_methods.get(&(did, method.to_owned())) {
                if let Some(c) = cands.iter().find(|c| c.trait_id == trait_id) {
                    return Some(&c.fn_id);
                }
            }
        }
        self.hir
            .inherent_methods
            .get(&(did, method.to_owned()))
            .or_else(|| {
                self.hir
                    .trait_impl_methods
                    .get(&(did, method.to_owned()))
                    .map(|(_, f)| f)
            })
    }

    fn specialization_args(
        &self,
        hfn: &HirFn,
        call_id: HirId,
        recv_type_args: Option<&[Ty]>,
    ) -> Vec<Ty> {
        let mut type_args: Vec<Ty> = if let Some(recv) = recv_type_args {
            if hfn.impl_generics_count > 0 && recv.len() >= hfn.impl_generics_count {
                let mut combined = recv[..hfn.impl_generics_count].to_vec();
                if let Some(call_args) = self.check.call_type_args.get(&call_id) {
                    let start = if self.check.call_trait_ids.contains_key(&call_id) {
                        0
                    } else {
                        hfn.impl_generics_count.min(call_args.len())
                    };
                    for t in &call_args[start..] {
                        combined.push(slime_check::ty::subst_ty(t, &self.type_args));
                    }
                }
                combined
            } else {
                self.check
                    .call_type_args
                    .get(&call_id)
                    .into_iter()
                    .flatten()
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
                    .collect()
            }
        } else {
            self.check
                .call_type_args
                .get(&call_id)
                .into_iter()
                .flatten()
                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
                .collect()
        };
        if type_args.len() < hfn.generics.len() {
            type_args.resize(hfn.generics.len(), Ty::Error);
        }
        type_args
    }

    fn monomorphize_fn(
        &mut self,
        hfn: &HirFn,
        param_tys: &[Type],
        ret_ty: Type,
        callbacks: &[callbacks::Callback],
        type_args: Vec<Ty>,
        fixed_clock: bool,
    ) -> FuncId {
        let key = callbacks::Specialization {
            type_args: type_args.clone(),
            definition: hfn.def_id, parameters: param_tys.to_vec(),
            result: ret_ty.clone(), callbacks: callbacks.to_vec(),
            fixed_clock,
        };
        if let Some(&id) = self.specializations.get(&key) {
            return id;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let prior = self.specialization_time;
        let name = format!("__{}_mono_{}", hfn.name, self.synth_counter);
        self.synth_counter += 1;
        let span = Self::mir_span(hfn.span);
        let ret_ty = match (&ret_ty, hfn.ret.as_ref()) {
            (Type::Array(_, 0), Some(rty)) if !hfn.generics.is_empty() => {
                let saved = std::mem::replace(&mut self.type_args, type_args.clone());
                let resolved = self.lower_hir_type(rty);
                self.type_args = saved;
                resolved
            }
            _ => ret_ty,
        };
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.needs = self.function_needs(hfn);
        func.is_no_alloc = hfn.attrs.is_no_alloc;
        let loans = slime_check::infer_fn_return_loans(self.hir, hfn);
        func.return_loan_shared_mask = loans.shared_mask;
        func.return_loan_mut_mask = loans.mut_mask;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            float_scratch: None,
            locals: HashMap::new(),
            selectors: HashMap::new(),
            callbacks: HashMap::new(),
            template_aliases: HashMap::new(),
            row_overrides: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            task_worker: false,
            active_task_scope: None,
            fixed_clock: None,
            temp_counter: 0,
            owned_scopes: vec![Vec::new()],
            moved_owned: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
        };
        for (i, p) in hfn.params.iter().enumerate() {
            if let Some(cb) = callbacks.iter().find(|c| c.index == i) {
                let captures = cb.captures.iter().enumerate().map(|(j, ty)| {
                    let id = bc.func.add_param(format!("_capture_{i}_{j}"), ty.clone(), false, span);
                    Operand::copy_local(id)
                }).collect();
                bc.callbacks.insert(p.local, (cb.function, captures));
                continue;
            }
            let pty = param_tys.get(i).cloned().unwrap_or(Type::Unit);
            let is_ref = matches!(pty, Type::Ref { .. });
            let ml = bc.func.add_param(p.name.clone(), pty, p.mode == ParamMode::Mut, span);
            // A generic slice's stride comes from this specialization, even
            // when MIR widens its element to u32 or i32 for arithmetic.
            let width = p.ty.as_ref().and_then(|ty| self.view_bits(ty).or_else(|| {
                match slime_check::resolve_hir_type(self.hir, ty) {
                    Ty::Array(elem, _) | Ty::Slice(elem) =>
                        narrow_width(Some(&slime_check::ty::subst_ty(&elem, &type_args))),
                    _ => None,
                }
            }));
            if let Some(bits) = width {
                bc.func.narrow_views.insert(ml, bits);
            }
            bc.locals.insert(p.local, ml);
            if is_ref {
                bc.is_ref_param.insert(ml, true);
            }
        }
        if fixed_clock {
            fixed_clock::add_clock_param(&mut bc, span);
        }
        fixed_clock::reserve_callback_slot(&self.module, &mut bc.func);
        // Generic `std/` combinators (e.g. `Result<T, E>.map`, `Option<T>.ok_or`) may be
        // instantiated with borrowed views like `str`; propagate shared-borrow loan bits
        // from concrete view-carrying parameters when HIR had unsubstituted type params.
        if hfn.builtin_owner.is_some()
            && bc.func.return_loan_shared_mask == 0
            && bc.func.return_loan_mut_mask == 0
            && slime_mir::verify::contains_borrow(&self.module, &bc.func.ret_ty)
        {
            for i in 0..bc.func.param_count.min(64) {
                if slime_mir::verify::contains_borrow(&self.module, &bc.func.locals[i].ty) {
                    bc.func.return_loan_shared_mask |= 1u64 << i;
                }
            }
        }
        // Reserve the concrete signature before lowering recursive calls.
        let id = self.module.add_function(bc.func.clone());
        bc.func.id = id;
        self.specializations.insert(key, id);
        let outer_args = std::mem::replace(&mut self.type_args, type_args);
        let outer_in_std = std::mem::replace(&mut self.in_std_fn, hfn.from_std);
        let tail_op = hfn.body.as_ref().and_then(|b| {
            self.lower_block_coerced(&mut bc, b, (ret_ty != Type::Unit).then_some(&ret_ty))
        });
        self.in_std_fn = outer_in_std;
        let concrete_args = std::mem::replace(&mut self.type_args, outer_args);
        if !bc.terminated {
            let val = if ret_ty == Type::Unit {
                Operand::Const(ConstValue::Unit)
            } else {
                tail_op.unwrap_or_else(|| default_const_for_type(&ret_ty))
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span,
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed = started.elapsed();
        #[cfg(target_arch = "wasm32")]
        let elapsed = std::time::Duration::ZERO;
        let lowering = elapsed.saturating_sub(self.specialization_time - prior);
        self.specialization_time = prior + elapsed;
        self.module.specializations.insert(bc.func.name.clone(), slime_mir::ir::SpecializationCost {
            template: hfn.name.clone(),
            arguments: concrete_args.iter().map(|t| t.display(self.hir)).collect(),
            callbacks: callbacks.iter().map(|cb| self.module.functions[cb.function.index()].name.clone()).collect(),
            lowering,
        });
        self.module.functions[id.index()] = bc.func;
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_table_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        let by_refs = vec![true; param_tys.len()];
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, &by_refs, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_value_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        let by_refs = vec![false; param_tys.len()];
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, &by_refs, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_closure_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
        by_refs: &[bool],
        freeze_copy_caps: bool,
    ) -> (FuncId, Vec<Operand>) {
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, by_refs, freeze_copy_caps)
    }

    fn reborrow_callback_extras(
        &self,
        bc: &mut BodyCtx,
        captures: Vec<Operand>,
        span: MirSpan,
    ) -> Vec<Operand> {
        let mut out = Vec::with_capacity(captures.len());
        for cap in captures {
            let cap_ty = self.operand_ty(&bc.func, &cap);
            if matches!(cap_ty, Type::Ref { mutable: true, .. }) {
                if let Operand::Copy(p) | Operand::Move(p) = cap {
                    let re = bc.new_temp(cap_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(re),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: p.deref(),
                        },
                        span,
                    });
                    out.push(Operand::Move(Place::local(re)));
                    continue;
                }
            }
            out.push(cap);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_callback_inner(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
        by_refs: &[bool],
        freeze_copy_caps: bool,
    ) -> (FuncId, Vec<Operand>) {
        let mut bound: Vec<HirLocalId> = Vec::new();
        for (_, pat, _) in params {
            collect_pattern_locals(pat, &mut bound);
        }
        let mut free_hls: Vec<HirLocalId> = Vec::new();
        collect_free_locals_expr(body, &bound, &mut free_hls);
        let mut mut_free_hls: Vec<HirLocalId> = Vec::new();
        collect_mut_free_locals_expr(body, &bound, &mut mut_free_hls);

        let name = format!("__{prefix}_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.is_no_alloc = outer_bc.func.is_no_alloc;
        func.needs = outer_bc.func.needs.clone();
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx::empty(func, entry);
        for (i, pty) in param_tys.into_iter().enumerate() {
            let by_ref = by_refs.get(i).copied().unwrap_or(false);
            let pname = params
                .get(i)
                .and_then(|(_, p, _)| match &p.kind {
                    HirPatternKind::Binding { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("_p{i}"));
            let ml = bc.func.add_param(pname, pty, by_ref, span);
            if by_ref {
                bc.is_ref_param.insert(ml, true);
            }
            if let Some((_, pat, _)) = params.get(i) {
                if let HirPatternKind::Binding { local, .. } = &pat.kind {
                    bc.locals.insert(*local, ml);
                }
            }
        }
        // Forward captured outer locals via `extra_args`:
        // - Mutated outer locals borrow exclusively (`&mut`) under the Law of Exclusivity.
        // - Unmutated non-Copy locals borrow shared (`&`).
        // - Unmutated Copy locals are captured by value (snapshotted for `let` closures).
        let mut extra_args = Vec::new();
        for hl in free_hls {
            if let Some(alias) = outer_bc.template_aliases.get(&hl).copied() {
                bc.template_aliases.insert(hl, alias);
                continue;
            }
            if let Some((fid, caps)) = outer_bc.callbacks.get(&hl).cloned() {
                if !caps.is_empty() {
                    let mut forwarded = Vec::with_capacity(caps.len());
                    for cap in caps {
                        let cty = self.operand_ty(&outer_bc.func, &cap);
                        let is_mut_ref = matches!(cty, Type::Ref { mutable: true, .. });
                        let cml = bc.func.add_param(format!("_cap_cb_{}", hl.0), cty.clone(), false, span);
                        if is_mut_ref {
                            if let Operand::Copy(p) | Operand::Move(p) = cap {
                                let re = outer_bc.new_temp(cty, span);
                                outer_bc.emit(Statement::Assign {
                                    place: Place::local(re),
                                    rvalue: Rvalue::Borrow {
                                        mutable: true,
                                        place: p.deref(),
                                    },
                                    span,
                                });
                                extra_args.push(Operand::Move(Place::local(re)));
                            } else {
                                extra_args.push(cap);
                            }
                        } else {
                            extra_args.push(cap);
                        }
                        forwarded.push(Operand::Copy(Place::local(cml)));
                    }
                    bc.callbacks.insert(hl, (fid, forwarded));
                    continue;
                }
                bc.callbacks.insert(hl, (fid, Vec::new()));
            }
            if let Some(&outer_ml) = outer_bc.locals.get(&hl) {
                let mut outer_place = Place::local(outer_ml);
                if outer_bc.is_ref_param.get(&outer_ml).copied().unwrap_or(false) {
                    outer_place = outer_place.deref();
                }
                let ty = self.place_ty(&outer_bc.func, &outer_place);
                let is_mut_cap = mut_free_hls.contains(&hl);
                if is_mut_cap {
                    let cname = format!("_cap_mut_{}", hl.0);
                    let ref_ty = Type::Ref {
                        mutable: true,
                        inner: Box::new(ty),
                    };
                    let ref_tmp = outer_bc.new_temp(ref_ty.clone(), span);
                    outer_bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: outer_place,
                        },
                        span,
                    });
                    let cap_ml = bc.func.add_param(cname, ref_ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    bc.is_ref_param.insert(cap_ml, true);
                    extra_args.push(Operand::Move(Place::local(ref_tmp)));
                } else if self.module.is_type_copy(&ty) {
                    let cname = format!("_cap_{}", hl.0);
                    let cap_ml = bc.func.add_param(cname, ty.clone(), false, span);
                    bc.locals.insert(hl, cap_ml);
                    if freeze_copy_caps {
                        let snap = outer_bc.new_temp(ty, span);
                        outer_bc.emit(Statement::Assign {
                            place: Place::local(snap),
                            rvalue: Rvalue::Use(Operand::Copy(outer_place)),
                            span,
                        });
                        extra_args.push(Operand::Copy(Place::local(snap)));
                    } else {
                        extra_args.push(Operand::Copy(outer_place));
                    }
                } else {
                    let cname = format!("_cap_ref_{}", hl.0);
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(ty),
                    };
                    let ref_tmp = outer_bc.new_temp(ref_ty.clone(), span);
                    outer_bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: outer_place,
                        },
                        span,
                    });
                    let cap_ml = bc.func.add_param(cname, ref_ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    bc.is_ref_param.insert(cap_ml, true);
                    extra_args.push(Operand::Copy(Place::local(ref_tmp)));
                }
            }
        }
        if let Some(clock) = outer_bc.fixed_clock {
            fixed_clock::add_clock_param(&mut bc, span);
            extra_args.push(Operand::copy_local(clock));
        }
        let val = self.lower_expr(&mut bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    val
                },
                span,
            });
        }
        let sig = slime_mir::FuncSig {
            params: bc.func.locals[..bc.func.param_count]
                .iter()
                .map(|l| l.ty.clone())
                .collect(),
            ret: bc.func.ret_ty.clone(),
        };
        let _ = self.module.intern_sig(sig);
        bc.func.needs = self.helper_needs(&bc.func);
        (self.module.add_function(bc.func), extra_args)
    }

    fn operand_ty(&self, func: &Function, op: &Operand) -> Type {
        match op {
            Operand::Const(c) => c.ty(),
            Operand::Copy(p) | Operand::Move(p) => self.place_ty(func, p),
            Operand::FuncRef(_) => Type::Unit,
        }
    }

    fn read_place_op(&self, func: &Function, place: Place) -> Operand {
        let ty = self.place_ty(func, &place);
        if self.module.is_type_copy(&ty) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    fn emit_loop_writeback(&self, bc: &mut BodyCtx, wb: &LoopWriteback, span: MirSpan) {
        match wb {
            LoopWriteback::Map { table, idx, row, value } => {
                bc.emit(Statement::Assign {
                    place: Place::local(*row).field(1),
                    rvalue: Rvalue::Use(Operand::copy_local(*value)), span,
                });
                bc.emit(Statement::TableSetAt {
                    table: table.clone(), dense_index: Operand::copy_local(*idx),
                    value: Operand::copy_local(*row), span,
                });
            }
            LoopWriteback::Table { table, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::TableSetAt {
                    table: table.clone(),
                    dense_index: Operand::Copy(Place::local(*idx)),
                    value: val,
                    span,
                });
            }
            LoopWriteback::Columns { columns, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::ColumnsSetAt {
                    columns: columns.clone(),
                    index: Operand::Copy(Place::local(*idx)),
                    value: val,
                    span,
                });
            }
            LoopWriteback::Index { target, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::Assign {
                    place: target.clone().index(*idx),
                    rvalue: Rvalue::Use(val),
                    span,
                });
            }
        }
    }

    fn place_ty(&self, func: &Function, place: &Place) -> Type {
        let mut ty = func
            .locals
            .get(place.local.index())
            .map(|l| l.ty.clone())
            .unwrap_or(Type::Unit);
        let mut downcast: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                }
                Projection::Downcast(v) => downcast = Some(*v),
                Projection::Field(idx) => {
                    ty = match (&ty, downcast.take()) {
                        (Type::Struct(sid), _) => self.module.structs[sid.index()]
                            .fields
                            .get(*idx as usize)
                            .map(|f| f.ty.clone())
                            .unwrap_or(Type::Unit),
                        (Type::Enum(eid), Some(v)) => self.module.enums[eid.index()]
                            .variants
                            .get(v as usize)
                            .and_then(|vd| vd.payload.get(*idx as usize))
                            .cloned()
                            .unwrap_or(Type::Unit),
                        (Type::Tuple(ts), _) => ts.get(*idx as usize).cloned().unwrap_or(Type::Unit),
                        (Type::Vec2 | Type::Vec3 | Type::Vec4, _) => Type::F32,
                        _ => Type::Unit,
                    };
                }
                Projection::Index(_) => {
                    ty = match ty {
                        Type::Array(el, _) | Type::Slice { elem: el, .. } => *el,
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => Type::F32,
                        _ => Type::Unit,
                    };
                }
            }
        }
        ty
    }
}

#[derive(Clone)]
struct LoopFrame {
    exit: BlockId,
    resume: BlockId,
    writeback: Option<LoopWriteback>,
    result: Option<LocalId>,
}

impl LoopFrame {
    fn new(exit: BlockId, resume: BlockId, writeback: Option<LoopWriteback>) -> Self {
        Self { exit, resume, writeback, result: None }
    }
}

#[derive(Clone)]
enum LoopWriteback {
    Map { table: Place, idx: LocalId, row: LocalId, value: LocalId },
    Table {
        table: Place,
        idx: LocalId,
        row: LocalId,
    },
    Columns {
        columns: Place,
        idx: LocalId,
        row: LocalId,
    },
    Index {
        target: Place,
        idx: LocalId,
        row: LocalId,
    },
}

struct BodyCtx {
    func: Function,
    cur_block: BlockId,
    float_scratch: Option<LocalId>,
    locals: HashMap<HirLocalId, LocalId>,
    selectors: HashMap<HirId, LocalId>,
    callbacks: HashMap<HirLocalId, (FuncId, Vec<Operand>)>,
    template_aliases: HashMap<HirLocalId, callbacks::TemplateAlias>,
    row_overrides: HashMap<HirId, LocalId>,
    is_ref_param: HashMap<LocalId, bool>,
    loop_stack: Vec<LoopFrame>,
    terminated: bool,
    task_worker: bool,
    active_task_scope: Option<LocalId>,
    fixed_clock: Option<LocalId>,
    temp_counter: u32,
    owned_scopes: Vec<Vec<LocalId>>,
    moved_owned: std::collections::HashSet<LocalId>,
    conc_locals: HashMap<LocalId, t12::ConcKind>,
}

impl BodyCtx {
    fn empty(func: Function, cur_block: BlockId) -> Self {
        Self {
            func,
            cur_block,
            float_scratch: None,
            locals: HashMap::new(),
            selectors: HashMap::new(),
            callbacks: HashMap::new(),
            template_aliases: HashMap::new(),
            row_overrides: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            task_worker: false,
            active_task_scope: None,
            fixed_clock: None,
            temp_counter: 0,
            owned_scopes: Vec::new(),
            moved_owned: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
        }
    }
    fn new_temp(&mut self, ty: Type, span: MirSpan) -> LocalId {
        let name = format!("_t{}", self.temp_counter);
        self.temp_counter += 1;
        let id = self.func.add_local(name, ty, true, span);
        self.func.locals[id.index()].is_temporary = true;
        id
    }

    fn value(&mut self, ty: Type, rvalue: Rvalue, span: MirSpan) -> Operand {
        let tmp = self.new_temp(ty, span);
        self.emit(Statement::Assign { place: Place::local(tmp), rvalue, span });
        Operand::copy_local(tmp)
    }

    fn value_local(&mut self, operand: Operand, ty: Type, span: MirSpan) -> LocalId {
        let tmp = self.new_temp(ty, span);
        self.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(operand),
            span,
        });
        tmp
    }

    fn select_operand(
        &mut self, ty: Type, cond: Operand, span: MirSpan,
        yes: impl FnOnce(&mut Self) -> Operand,
        no: impl FnOnce(&mut Self) -> Operand,
    ) -> Operand {
        let dst = self.new_temp(ty, span);
        let then_block = self.func.add_block();
        let else_block = self.func.add_block();
        let join = self.func.add_block();
        self.func.block_mut(self.cur_block).set_term(Terminator::Branch {
            cond, then_block, else_block, span,
        });
        self.cur_block = then_block;
        let a = yes(self);
        self.emit(Statement::Assign { place: Place::local(dst), rvalue: Rvalue::Use(a), span });
        self.func.block_mut(self.cur_block).set_term(Terminator::Goto(join));
        self.cur_block = else_block;
        let b = no(self);
        self.emit(Statement::Assign { place: Place::local(dst), rvalue: Rvalue::Use(b), span });
        self.func.block_mut(self.cur_block).set_term(Terminator::Goto(join));
        self.cur_block = join;
        Operand::copy_local(dst)
    }

    fn emit(&mut self, stmt: Statement) {
        self.func.block_mut(self.cur_block).push(stmt);
    }
}

fn emit_cast(bc: &mut BodyCtx, kind: CastKind, operand: Operand, out_ty: Type, span: MirSpan) -> Operand {
    let tmp = bc.new_temp(out_ty, span);
    bc.emit(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Cast { kind, operand },
        span,
    });
    Operand::Copy(Place::local(tmp))
}

fn unary_float_op(sym: BuiltinSym) -> Option<UnOp> {
    Some(match sym {
        BuiltinSym::FnSqrt => UnOp::FSqrt,
        BuiltinSym::FnAbs => UnOp::FAbs,
        BuiltinSym::FnFloor => UnOp::FFloor,
        BuiltinSym::FnCeil => UnOp::FCeil,
        BuiltinSym::FnRound => UnOp::FRound,
        BuiltinSym::FnExp => UnOp::FExp,
        BuiltinSym::FnLog => UnOp::FLog,
        BuiltinSym::FnLog2 => UnOp::FLog2,
        BuiltinSym::FnTan => UnOp::FTan,
        BuiltinSym::FnCos => UnOp::FCos,
        BuiltinSym::FnSin => UnOp::FSin,
        _ => return None,
    })
}

fn float_const(ty: &Type, n: f64) -> Operand {
    Operand::Const(if *ty == Type::F64 { ConstValue::F64(n) } else { ConstValue::F32(n as f32) })
}

fn emit_step(bc: &mut BodyCtx, ty: Type, edge: Operand, x: Operand, span: MirSpan) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Ge, lhs: x, rhs: edge };
    let cond = bc.value(Type::Bool, test, span);
    bc.select_operand(ty.clone(), cond, span, |_| float_const(&ty, 1.0), |_| float_const(&ty, 0.0))
}

fn emit_smoothstep(
    bc: &mut BodyCtx, ty: Type, low: Operand, high: Operand, x: Operand, span: MirSpan,
) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Eq, lhs: low.clone(), rhs: high.clone() };
    let equal = bc.value(Type::Bool, test, span);
    bc.select_operand(ty.clone(), equal, span,
        |bc| emit_step(bc, ty.clone(), high.clone(), x.clone(), span),
        |bc| {
            let bin = |bc: &mut BodyCtx, op, lhs, rhs| {
                bc.value(ty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span)
            };
            let width = bin(bc, BinOp::FSub, high.clone(), low.clone());
            let delta = bin(bc, BinOp::FSub, x.clone(), low.clone());
            let ratio = bin(bc, BinOp::FDiv, delta, width);
            let t = emit_clamp(bc, ty.clone(), ratio, float_const(&ty, 0.0), float_const(&ty, 1.0), span);
            let square = bin(bc, BinOp::FMul, t.clone(), t.clone());
            let twice = bin(bc, BinOp::FMul, float_const(&ty, 2.0), t);
            let slope = bin(bc, BinOp::FSub, float_const(&ty, 3.0), twice);
            bin(bc, BinOp::FMul, square, slope)
        })
}

// Narrow words use 32-bit MIR carriers. The declared width still governs
// overflow, the maximum shift count and which bits survive a left shift.
fn narrow_width(source: Option<&Ty>) -> Option<u32> {
    match source {
        Some(Ty::Int(IntTy::I8 | IntTy::U8)) => Some(8),
        Some(Ty::Int(IntTy::I16 | IntTy::U16)) => Some(16),
        _ => None,
    }
}

fn trap_on_overflow(bc: &mut BodyCtx, cond: Operand, span: MirSpan) {
    let fail = bc.func.add_block();
    let ok = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond, then_block: fail, else_block: ok, span,
    });
    bc.func.trap_cleanup.insert(fail, fail);
    bc.func.block_mut(fail).set_term(Terminator::Trap { code: TrapCode::IntegerOverflow, span });
    bc.cur_block = ok;
}

fn check_source_width(bc: &mut BodyCtx, source: Option<&Ty>, value: Operand, span: MirSpan) -> Operand {
    if narrow_width(source).is_some() {
        let narrow = wrap_to_source_width(bc, source, value.clone(), span);
        let overflow = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Ne, lhs: value.clone(), rhs: narrow,
        }, span);
        trap_on_overflow(bc, overflow, span);
    }
    value
}

fn emit_source_binary(
    bc: &mut BodyCtx, ty: Type, source: Option<&Ty>, op: BinOp, lhs: Operand, rhs: Operand, span: MirSpan,
) -> Operand {
    if let (Type::Array(elem, n), Some(Ty::Vec(..))) = (&ty, source) {
        return vectors::binary(bc, *elem.clone(), *n, op, (lhs, ty.clone()), (rhs, ty), span);
    }
    let Some(bits) = narrow_width(source) else {
        return bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
    };
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        let invalid = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Ge, lhs: rhs.clone(), rhs: Operand::Const(ConstValue::U32(bits)),
        }, span);
        trap_on_overflow(bc, invalid, span);
    } else if op == BinOp::CheckedRem && ty.is_signed_int() {
        // MIN % -1 yields zero on the wider carrier. Checking only the
        // result would miss the overflow of the corresponding quotient.
        let min = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: lhs.clone(), rhs: Operand::Const(ConstValue::I32(-(1 << (bits - 1)))),
        }, span);
        let neg_one = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: rhs.clone(), rhs: Operand::Const(ConstValue::I32(-1)),
        }, span);
        let overflow = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::And, lhs: min, rhs: neg_one,
        }, span);
        trap_on_overflow(bc, overflow, span);
    }
    let result = bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
    match op {
        BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul | BinOp::CheckedDiv =>
            check_source_width(bc, source, result, span),
        BinOp::Shl => wrap_to_source_width(bc, source, result, span),
        _ => result,
    }
}

// Mask unsigned results, and sign-extend signed results from the declared width.
fn wrap_to_source_width(bc: &mut BodyCtx, ty: Option<&Ty>, x: Operand, span: MirSpan) -> Operand {
    let Some(bits) = narrow_width(ty) else { return x };
    let signed = matches!(ty, Some(Ty::Int(IntTy::I8 | IntTy::I16)));
    if signed {
        let rhs = Operand::Const(ConstValue::U32(32 - bits));
        let lhs = bc.value(Type::I32, Rvalue::BinaryOp {
            op: BinOp::Shl, lhs: x, rhs: rhs.clone(),
        }, span);
        bc.value(Type::I32, Rvalue::BinaryOp { op: BinOp::Shr, lhs, rhs }, span)
    } else {
        bc.value(Type::U32, Rvalue::BinaryOp {
            op: BinOp::BitAnd, lhs: x, rhs: Operand::Const(ConstValue::U32((1 << bits) - 1)),
        }, span)
    }
}

// Return (candidate, invalid). Division must be guarded before execution:
// both division by zero and signed MIN / -1 trap, even for remainder.
fn emit_fallible_integer(
    bc: &mut BodyCtx, method: &str, ty: Type, source: Option<&Ty>, x: Operand, y: Operand, span: MirSpan,
) -> (Operand, Operand) {
    let binary = |bc: &mut BodyCtx, ty, op, lhs, rhs| {
        bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span)
    };
    let zero = default_const_for_type(&ty);
    if matches!(method, "checked_add" | "checked_sub") {
        // For addition and subtraction only, a wrapped overflow always
        // lands on the opposite side of the saturated endpoint.
        let (wrap, sat) = if method == "checked_add" {
            (BinOp::WrapAdd, BinOp::SatAdd)
        } else {
            (BinOp::WrapSub, BinOp::SatSub)
        };
        let result = binary(bc, ty.clone(), wrap, x.clone(), y.clone());
        let clamped = binary(bc, ty, sat, x, y);
        let invalid = binary(bc, Type::Bool, BinOp::Ne, result.clone(), clamped);
        return (result, invalid);
    }

    let mul = method == "checked_mul";
    let (dividend, divisor) = if mul {
        // For nonzero x, x*y fits iff dividing the wrapped product by x
        // recovers y. The division itself can overflow for -1 * MIN.
        (binary(bc, ty.clone(), BinOp::WrapMul, x.clone(), y.clone()), x)
    } else {
        (x, y.clone())
    };
    let by_zero = binary(bc, Type::Bool, BinOp::Eq, divisor.clone(), zero.clone());
    let overflow = if ty.is_signed_int() {
        // MIN % -1 must yield None even though the remainder fits. Use
        // the source minimum for division and the carrier for the product check.
        let (min, neg_one) = match (source, mul) {
            (Some(Ty::Int(IntTy::I8)), false) => (ConstValue::I32(i8::MIN.into()), ConstValue::I32(-1)),
            (Some(Ty::Int(IntTy::I16)), false) => (ConstValue::I32(i16::MIN.into()), ConstValue::I32(-1)),
            _ if ty == Type::I64 => (ConstValue::I64(i64::MIN), ConstValue::I64(-1)),
            _ => (ConstValue::I32(i32::MIN), ConstValue::I32(-1)),
        };
        let neg = binary(bc, Type::Bool, BinOp::Eq, divisor.clone(), Operand::Const(neg_one));
        bc.select_operand(Type::Bool, neg, span,
            |bc| binary(bc, Type::Bool, BinOp::Eq, dividend.clone(), Operand::Const(min)),
            |_| Operand::Const(ConstValue::Bool(false)))
    } else {
        Operand::Const(ConstValue::Bool(false))
    };
    let unsafe_division = bc.select_operand(Type::Bool, by_zero, span,
        |_| Operand::Const(ConstValue::Bool(true)), |_| overflow.clone());
    let op = if method == "checked_rem" { BinOp::CheckedRem } else { BinOp::CheckedDiv };
    if mul {
        let invalid = bc.select_operand(Type::Bool, unsafe_division, span,
            |_| overflow,
            |bc| {
                let quotient = binary(bc, ty, op, dividend.clone(), divisor);
                binary(bc, Type::Bool, BinOp::Ne, quotient, y)
            });
        (dividend, invalid)
    } else {
        let result = bc.select_operand(ty.clone(), unsafe_division.clone(), span,
            |_| zero, |bc| binary(bc, ty, op, dividend, divisor));
        (result, unsafe_division)
    }
}

fn scalar_unary(bc: &mut BodyCtx, ty: Type, op: UnOp, operand: Operand, span: MirSpan) -> Operand {
    if op == UnOp::CheckedNeg && ty.is_unsigned_int() {
        // CheckedNeg is signed only. Unsigned negation is checked 0 - x.
        let lhs = default_const_for_type(&ty);
        return bc.value(
            ty,
            Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs,
                rhs: operand,
            },
            span,
        );
    }
    bc.value(ty, Rvalue::UnaryOp { op, operand }, span)
}

fn emit_int_abs(bc: &mut BodyCtx, ty: Type, source: Option<&Ty>, x: Operand, span: MirSpan) -> Operand {
    if matches!(ty, Type::U32 | Type::U64) {
        return x;
    }
    let zero = if ty == Type::I64 {
        ConstValue::I64(0)
    } else {
        ConstValue::I32(0)
    };
    let cond = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: Operand::Const(zero) },
        span,
    });
    let out = bc.new_temp(ty, span);
    let neg_bb = bc.func.add_block();
    let pos_bb = bc.func.add_block();
    let join_bb = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: neg_bb,
        else_block: pos_bb,
        span,
    });
    bc.cur_block = neg_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::CheckedNeg,
            operand: x.clone(),
        },
        span,
    });
    bc.func.block_mut(neg_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = pos_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(x),
        span,
    });
    bc.func.block_mut(pos_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = join_bb;
    check_source_width(bc, source, Operand::copy_local(out), span)
}

fn enum_tag_is(bc: &mut BodyCtx, value: Operand, expected: u32, span: MirSpan) -> Operand {
    let place = match value {
        Operand::Copy(place) | Operand::Move(place) => place,
        _ => unreachable!("enum values are always stored in places"),
    };
    let lhs = bc.value(Type::U32, Rvalue::EnumTag(place), span);
    bc.value(Type::Bool, Rvalue::BinaryOp {
        lhs, op: BinOp::Eq, rhs: Operand::Const(ConstValue::U32(expected)),
    }, span)
}

fn emit_clamp(bc: &mut BodyCtx, ty: Type, x: Operand, lo: Operand, hi: Operand, span: MirSpan) -> Operand {
    if ty.is_float() {
        let t1 = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(t1),
            rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: x, rhs: lo },
            span,
        });
        let t2 = bc.new_temp(ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(t2),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMin,
                lhs: Operand::Copy(Place::local(t1)),
                rhs: hi,
            },
            span,
        });
        Operand::Copy(Place::local(t2))
    } else {
        let out = bc.new_temp(ty, span);
        let c_lo = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_lo),
            rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: lo.clone() },
            span,
        });
        let lo_bb = bc.func.add_block();
        let chk_hi_bb = bc.func.add_block();
        let hi_bb = bc.func.add_block();
        let ok_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_lo)),
            then_block: lo_bb,
            else_block: chk_hi_bb,
            span,
        });
        bc.cur_block = lo_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(lo), span });
        bc.func.block_mut(lo_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = chk_hi_bb;
        let c_hi = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_hi),
            rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: x.clone(), rhs: hi.clone() },
            span,
        });
        bc.func.block_mut(chk_hi_bb).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_hi)),
            then_block: hi_bb,
            else_block: ok_bb,
            span,
        });
        bc.cur_block = hi_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(hi), span });
        bc.func.block_mut(hi_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = ok_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(x), span });
        bc.func.block_mut(ok_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = join_bb;
        Operand::Copy(Place::local(out))
    }
}

fn short_ty_name(ty: &Type) -> String {
    match ty {
        Type::Unit => "unit".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::I32 => "i32".to_owned(),
        Type::I64 => "i64".to_owned(),
        Type::U32 => "u32".to_owned(),
        Type::U64 => "u64".to_owned(),
        Type::F32 => "f32".to_owned(),
        Type::F64 => "f64".to_owned(),
        Type::Vec2 => "vec2".to_owned(),
        Type::Vec3 => "vec3".to_owned(),
        Type::Vec4 => "vec4".to_owned(),
        Type::Mat4 => "mat4".to_owned(),
        Type::Struct(s) => format!("s{}", s.0),
        Type::Enum(e) => format!("e{}", e.0),
        Type::Ref { mutable: false, inner } => format!("view_{}", short_ty_name(inner)),
        Type::Ref { mutable: true, inner } => format!("mut_{}", short_ty_name(inner)),
        Type::Slice { mutable: false, elem } => format!("slice_{}", short_ty_name(elem)),
        Type::Slice { mutable: true, elem } => format!("mutslice_{}", short_ty_name(elem)),
        Type::Tuple(ts) => {
            let parts: Vec<String> = ts.iter().map(short_ty_name).collect();
            format!("tup_{}", parts.join("_"))
        }
        _ => "t".to_owned(),
    }
}

fn default_const_for_type(ty: &Type) -> Operand {
    Operand::Const(match ty {
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        Type::Vec2 => ConstValue::Vec2([0.0; 2]),
        Type::Vec3 => ConstValue::Vec3([0.0; 3]),
        Type::Vec4 => ConstValue::Vec4([0.0; 4]),
        _ => ConstValue::Unit,
    })
}

fn binop_for_types(op: BinaryOp, lty: &Type) -> BinOp {
    match op {
        BinaryOp::Add if lty.is_float() => BinOp::FAdd,
        BinaryOp::Add if lty.is_vec() => BinOp::VecAdd,
        BinaryOp::Add => BinOp::CheckedAdd,
        BinaryOp::Sub if lty.is_float() => BinOp::FSub,
        BinaryOp::Sub if lty.is_vec() => BinOp::VecSub,
        BinaryOp::Sub => BinOp::CheckedSub,
        BinaryOp::Mul if lty.is_float() => BinOp::FMul,
        BinaryOp::Mul if lty.is_vec() => BinOp::VecMul,
        BinaryOp::Mul => BinOp::CheckedMul,
        BinaryOp::Div if lty.is_float() => BinOp::FDiv,
        BinaryOp::Div if lty.is_vec() => BinOp::VecDiv,
        BinaryOp::Div => BinOp::CheckedDiv,
        BinaryOp::Rem if lty.is_float() => BinOp::FRem,
        BinaryOp::Rem => BinOp::CheckedRem,
        BinaryOp::BitAnd => BinOp::BitAnd,
        BinaryOp::BitOr => BinOp::BitOr,
        BinaryOp::BitXor => BinOp::BitXor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        BinaryOp::And => BinOp::And,
        BinaryOp::Or => BinOp::Or,
        BinaryOp::Eq => BinOp::Eq,
        BinaryOp::Ne => BinOp::Ne,
        BinaryOp::Lt => BinOp::Lt,
        BinaryOp::Le => BinOp::Le,
        BinaryOp::Gt => BinOp::Gt,
        BinaryOp::Ge => BinOp::Ge,
    }
}

fn swizzle_lane(component: char) -> u32 {
    match component {
        'x' | 'r' => 0,
        'y' | 'g' => 1,
        'z' | 'b' => 2,
        'w' | 'a' => 3,
        _ => unreachable!("checked swizzle component"),
    }
}

fn text_type() -> Type {
    Type::Slice { mutable: false, elem: Box::new(Type::U32) }
}

fn vector_shape(n: usize) -> (AggregateKind, Type) {
    match n {
        2 => (AggregateKind::Vec2, Type::Vec2),
        3 => (AggregateKind::Vec3, Type::Vec3),
        4 => (AggregateKind::Vec4, Type::Vec4),
        _ => unreachable!("checked vector width"),
    }
}

fn assign_op_to_binop(op: AssignOp, lty: &Type, rty: &Type) -> BinOp {
    if op == AssignOp::MulAssign && lty.is_vec() && rty.is_float() {
        return BinOp::VecScale;
    }
    match op {
        AssignOp::AddAssign => binop_for_types(BinaryOp::Add, lty),
        AssignOp::SubAssign => binop_for_types(BinaryOp::Sub, lty),
        AssignOp::MulAssign => binop_for_types(BinaryOp::Mul, lty),
        AssignOp::DivAssign => binop_for_types(BinaryOp::Div, lty),
        AssignOp::RemAssign => binop_for_types(BinaryOp::Rem, lty),
        AssignOp::BitAndAssign => BinOp::BitAnd,
        AssignOp::BitOrAssign => BinOp::BitOr,
        AssignOp::BitXorAssign => BinOp::BitXor,
        AssignOp::ShlAssign => BinOp::Shl,
        AssignOp::ShrAssign => BinOp::Shr,
        AssignOp::Assign => BinOp::Eq,
    }
}

fn collect_pattern_locals(pat: &HirPattern, out: &mut Vec<HirLocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            if !out.contains(local) {
                out.push(*local);
            }
            if let Some(sub) = subpattern {
                collect_pattern_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for p in ps {
                collect_pattern_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. }
        | HirPatternKind::EnumShorthand { payload: HirEnumPatPayload::Struct { fields, .. }, .. } => {
            for f in fields {
                if let Some(id) = f.shorthand_local { out.push(id); }
                if let Some(inner) = &f.pattern { collect_pattern_locals(inner, out); }
            }
        }
        HirPatternKind::EnumShorthand { payload: HirEnumPatPayload::Tuple(fields), .. } |
        HirPatternKind::TupleStruct { fields, .. } => {
            for p in fields {
                collect_pattern_locals(p, out);
            }
        }
        _ => {}
    }
}

fn collect_free_locals_block(block: &HirBlock, bound: &mut Vec<HirLocalId>, out: &mut Vec<HirLocalId>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, init, else_branch, .. } => {
                collect_free_locals_expr(init, bound, out);
                if let Some(block) = else_branch { collect_free_locals_block(block, &mut bound.clone(), out); }
                collect_pattern_locals(pattern, bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_free_locals_expr(target, bound, out);
                collect_free_locals_expr(value, bound, out);
            }
            HirStmtKind::Expr { expr, .. } => collect_free_locals_expr(expr, bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_free_locals_expr(tail, bound, out);
    }
}

fn collect_free_locals_expr(expr: &HirExpr, bound: &[HirLocalId], out: &mut Vec<HirLocalId>) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(hl),
            ..
        } => {
            if !bound.contains(hl) && !out.contains(hl) {
                out.push(*hl);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => {
            let mut inner = bound.to_vec();
            collect_free_locals_block(b, &mut inner, out);
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            collect_free_locals_expr(lhs, bound, out);
            collect_free_locals_expr(rhs, bound, out);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_free_locals_expr(e, bound, out),
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    collect_free_locals_expr(expr, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut inner = bound.to_vec();
            inner.push(*binder);
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Index { base, index } => {
            collect_free_locals_expr(base, bound, out);
            collect_free_locals_expr(index, bound, out);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_free_locals_expr(s, bound, out);
            }
            if let Some(e) = end {
                collect_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_free_locals_expr(value, bound, out);
            collect_free_locals_expr(count, bound, out);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_free_locals_expr(k, bound, out);
                collect_free_locals_expr(v, bound, out);
            }
        }
        HirExprKind::For { binders, iter, body } => {
            collect_free_locals_expr(iter, bound, out);
            let mut inner = bound.to_vec();
            for (_, p) in binders {
                collect_pattern_locals(p, &mut inner);
            }
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_free_locals_expr(scrutinee, bound, out);
            for a in arms {
                let mut inner = bound.to_vec();
                collect_pattern_locals(&a.pattern, &mut inner);
                if let Some(ref g) = a.guard {
                    collect_free_locals_expr(g, &inner, out);
                }
                collect_free_locals_expr(&a.body, &inner, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut inner = bound.to_vec();
            for (_, p, _) in params {
                collect_pattern_locals(p, &mut inner);
            }
            collect_free_locals_expr(body, &inner, out);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_free_locals_expr(p, bound, out);
            }
            let mut inner = bound.to_vec();
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_free_locals_expr(e, bound, out);
            }
            if let Some(r) = rest {
                collect_free_locals_expr(r, bound, out);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_free_locals_expr(callee, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_free_locals_expr(base, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
            collect_free_locals_expr(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_free_locals_expr(cond, bound, out);
            if let Some(m) = message {
                collect_free_locals_expr(m, bound, out);
            }
        }
        _ => {}
    }
}

fn root_local_in_expr(expr: &HirExpr) -> Option<HirLocalId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => Some(*lid),
        HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
            root_local_in_expr(base)
        }
        _ => None,
    }
}

fn record_mut_local(lid: HirLocalId, bound: &[HirLocalId], out: &mut Vec<HirLocalId>) {
    if !bound.contains(&lid) && !out.contains(&lid) {
        out.push(lid);
    }
}

fn collect_mut_free_locals_block(
    block: &HirBlock,
    bound: &mut Vec<HirLocalId>,
    out: &mut Vec<HirLocalId>,
) {
    let saved = bound.len();
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                collect_mut_free_locals_expr(init, bound, out);
                if let Some(eb) = else_branch {
                    let mut inner = bound.clone();
                    collect_mut_free_locals_block(eb, &mut inner, out);
                }
                collect_pattern_locals(pattern, bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some(lid) = root_local_in_expr(target) {
                    record_mut_local(lid, bound, out);
                }
                collect_mut_free_locals_expr(target, bound, out);
                collect_mut_free_locals_expr(value, bound, out);
            }
            HirStmtKind::Expr { expr, .. } => collect_mut_free_locals_expr(expr, bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_mut_free_locals_expr(tail, bound, out);
    }
    bound.truncate(saved);
}

fn collect_mut_free_locals_expr(
    expr: &HirExpr,
    bound: &[HirLocalId],
    out: &mut Vec<HirLocalId>,
) {
    match &expr.kind {
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_mut_free_locals_expr(e, bound, out),
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    collect_mut_free_locals_expr(expr, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut inner = bound.to_vec();
            inner.push(*binder);
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_mut_free_locals_expr(lhs, bound, out);
            collect_mut_free_locals_expr(rhs, bound, out);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_mut_free_locals_expr(s, bound, out);
            }
            if let Some(e) = end {
                collect_mut_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_mut_free_locals_expr(value, bound, out);
            collect_mut_free_locals_expr(count, bound, out);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_mut_free_locals_expr(k, bound, out);
                collect_mut_free_locals_expr(v, bound, out);
            }
        }
        HirExprKind::For { binders, iter, body } => {
            collect_mut_free_locals_expr(iter, bound, out);
            let mut inner = bound.to_vec();
            for (_, p) in binders {
                collect_pattern_locals(p, &mut inner);
            }
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_mut_free_locals_expr(scrutinee, bound, out);
            for a in arms {
                let mut inner = bound.to_vec();
                collect_pattern_locals(&a.pattern, &mut inner);
                if let Some(ref g) = a.guard {
                    collect_mut_free_locals_expr(g, &inner, out);
                }
                collect_mut_free_locals_expr(&a.body, &inner, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut inner = bound.to_vec();
            for (_, p, _) in params {
                collect_pattern_locals(p, &mut inner);
            }
            collect_mut_free_locals_expr(body, &inner, out);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_mut_free_locals_expr(p, bound, out);
            }
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_mut_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_mut_free_locals_expr(e, bound, out);
            }
            if let Some(r) = rest {
                collect_mut_free_locals_expr(r, bound, out);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_mut_free_locals_expr(callee, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall {
            base, method, args, ..
        } => {
            if matches!(
                method.as_str(),
                "push"
                    | "push_str"
                    | "push_scalar"
                    | "pop"
                    | "next"
                    | "clear"
                    | "reserve"
                    | "insert"
                    | "try_insert"
                    | "remove"
                    | "swap_remove"
                    | "set"
                    | "retain_mut"
                    | "retain_id_mut"
                    | "for_each_pair_mut"
                    | "pair_mut"
                    | "refill"
                    | "reset"
                    | "write"
                    | "write_all"
                    | "swap"
                    | "fill"
                    | "copy_from"
                    | "sort_by"
            ) {
                if let Some(lid) = root_local_in_expr(base) {
                    record_mut_local(lid, bound, out);
                }
            }
            collect_mut_free_locals_expr(base, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_mut_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_mut_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_mut_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => {
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(b, &mut inner, out);
        }
        HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
            collect_mut_free_locals_expr(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_mut_free_locals_expr(cond, bound, out);
            if let Some(m) = message {
                collect_mut_free_locals_expr(m, bound, out);
            }
        }
        _ => {}
    }
}

impl MirLowerCtx<'_> {
    /// Emits a zero-alloc, `@no_alloc`-safe in-place insertion sort on `place`
    /// invoking comparator closure `args[0]` (`fn(T, T) -> bool`, returning `true` when `a < b`).
    fn lower_slice_sort_by(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        elem: Type,
        args: &[HirCallArg],
        span: MirSpan,
    ) {
        let is_copy = self.module.is_type_copy(&elem);
        let (cb_params, by_refs) = if is_copy {
            (vec![elem.clone(), elem.clone()], vec![false, false])
        } else {
            let ref_ty = Type::Ref {
                mutable: false,
                inner: Box::new(elem.clone()),
            };
            (vec![ref_ty.clone(), ref_ty], vec![true, true])
        };
        let resolved = match args.first().map(|a| &a.value.kind) {
            Some(HirExprKind::Closure { params, body, .. }) => {
                Some(self.synthesize_closure_callback(
                    bc,
                    "sort_cmp_cb",
                    cb_params,
                    params,
                    Type::Bool,
                    body,
                    span,
                    &by_refs,
                    false,
                ))
            }
            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                bc.callbacks.get(id).cloned()
            }
            _ => None,
        };
        let Some((cb_id, extra_args)) = resolved else {
            return;
        };
        let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
        let len = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
        let i = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
            span,
        });
        let outer_hdr = bc.func.add_block();
        let outer_body = bc.func.add_block();
        let inner_hdr = bc.func.add_block();
        let inner_cmp = bc.func.add_block();
        let inner_shift = bc.func.add_block();
        let outer_store = bc.func.add_block();
        let done = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(outer_hdr));

        bc.cur_block = outer_hdr;
        let i_ok = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: len,
            },
            span,
        );
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: i_ok,
            then_block: outer_body,
            else_block: done,
            span,
        });

        bc.cur_block = outer_body;
        let key = is_copy.then(|| {
            let k = bc.new_temp(elem.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(k),
                rvalue: Rvalue::Use(Operand::Copy(place.clone().index(i))),
                span,
            });
            k
        });
        let j = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(j),
            rvalue: Rvalue::Use(Operand::copy_local(i)),
            span,
        });
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(inner_hdr));

        bc.cur_block = inner_hdr;
        let j_gt = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Gt,
                lhs: Operand::copy_local(j),
                rhs: Operand::Const(ConstValue::U32(0)),
            },
            span,
        );
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: j_gt,
            then_block: inner_cmp,
            else_block: outer_store,
            span,
        });

        bc.cur_block = inner_cmp;
        let prev = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(prev),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(j),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        });
        let prev_val = Operand::Copy(place.clone().index(prev));
        let mut call_args = Vec::with_capacity(2 + extra_args.len());
        if let Some(k) = key {
            call_args.push(Operand::Copy(Place::local(k)));
            call_args.push(prev_val.clone());
        } else {
            let ref_ty = Type::Ref {
                mutable: false,
                inner: Box::new(elem),
            };
            let lhs_ref = bc.value(
                ref_ty.clone(),
                Rvalue::Borrow {
                    mutable: false,
                    place: place.clone().index(j),
                },
                span,
            );
            let rhs_ref = bc.value(
                ref_ty,
                Rvalue::Borrow {
                    mutable: false,
                    place: place.clone().index(prev),
                },
                span,
            );
            call_args.push(lhs_ref);
            call_args.push(rhs_ref);
        }
        for ea in &extra_args {
            let ea_ty = self.operand_ty(&bc.func, ea);
            if matches!(ea_ty, Type::Ref { mutable: true, .. }) {
                if let Operand::Copy(p) | Operand::Move(p) = ea {
                    let re = bc.new_temp(ea_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(re),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: p.clone().deref(),
                        },
                        span,
                    });
                    call_args.push(Operand::Move(Place::local(re)));
                    continue;
                }
            }
            call_args.push(ea.clone());
        }
        let less = self.emit_direct_call(bc, cb_id, call_args, span);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: less,
            then_block: inner_shift,
            else_block: outer_store,
            span,
        });

        bc.cur_block = inner_shift;
        if key.is_some() {
            bc.emit(Statement::Assign {
                place: place.clone().index(j),
                rvalue: Rvalue::Use(prev_val),
                span,
            });
        } else {
            bc.emit(Statement::Swap {
                a: place.clone().index(j),
                b: place.clone().index(prev),
                span,
            });
        }
        bc.emit(Statement::Assign {
            place: Place::local(j),
            rvalue: Rvalue::Use(Operand::copy_local(prev)),
            span,
        });
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(inner_hdr));

        bc.cur_block = outer_store;
        if let Some(k) = key {
            bc.emit(Statement::Assign {
                place: place.index(j),
                rvalue: Rvalue::Use(Operand::Copy(Place::local(k))),
                span,
            });
        }
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        });
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(outer_hdr));

        bc.cur_block = done;
    }
}

fn collect_provided_caps_block(block: &HirBlock, caps: &mut CapabilitySet) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            collect_provided_caps_expr(expr, caps);
        }
    }
    if let Some(ref tail) = block.tail {
        collect_provided_caps_expr(tail, caps);
    }
}

fn collect_provided_caps_expr(expr: &HirExpr, caps: &mut CapabilitySet) {
    match &expr.kind {
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                if let Some(name) = extract_cap_name(p) {
                    caps.insert(name);
                }
            }
            collect_provided_caps_block(body, caps);
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => collect_provided_caps_block(b, caps),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_provided_caps_block(then_branch, caps);
            if let Some(eb) = else_branch {
                collect_provided_caps_expr(eb, caps);
            }
        }
        _ => {}
    }
}

fn extract_cap_name(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_cap_name(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

fn block_uses_host_replay(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, else_branch, .. } => expr_uses_host_replay(init) || else_branch.as_deref().is_some_and(block_uses_host_replay),
        HirStmtKind::Assign { target, value, .. } => {
            expr_uses_host_replay(target) || expr_uses_host_replay(value)
        }
        HirStmtKind::Expr { expr, .. } => expr_uses_host_replay(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(expr_uses_host_replay)
}

fn expr_uses_host_replay(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Tape | BuiltinSym::FnSimulate | BuiltinSym::FnReplay | BuiltinSym::FnLoadTape),
            ..
        } => true,
        HirExprKind::Try(e) | HirExprKind::Unary { expr: e, .. } | HirExprKind::Field { base: e, .. } => {
            expr_uses_host_replay(e)
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            expr_uses_host_replay(lhs) || expr_uses_host_replay(rhs)
        }
        HirExprKind::Call { callee, args, .. } => {
            expr_uses_host_replay(callee) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_uses_host_replay(base) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => block_uses_host_replay(b),
        HirExprKind::For { iter, body, .. } => {
            expr_uses_host_replay(iter) || block_uses_host_replay(body)
        }
        HirExprKind::While { cond, body } => {
            expr_uses_host_replay(cond) || block_uses_host_replay(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_uses_host_replay(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_uses_host_replay)
                        || expr_uses_host_replay(&a.body)
                })
        }
        HirExprKind::Assert { cond, message } => {
            expr_uses_host_replay(cond) || message.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_uses_host_replay),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_uses_host_replay(e))
                || rest.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_uses_host_replay(cond)
                || block_uses_host_replay(then_branch)
                || else_branch.as_deref().is_some_and(expr_uses_host_replay)
        }
        _ => false,
    }
}

#[cfg(test)]
mod same_bindings_tests {
    use super::*;
    use slime_check::{check_module_for_target, PointerWidth};
    use slime_diagnostics::FileId;
    use slime_hir::{lower_module, ModuleId};
    use slime_syntax::parse;

    #[test]
    fn editing_a_private_factory_or_its_callback_rebuilds_clock_variants() {
        let source = r#"
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 1.0f32 }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
fn pick() -> fn(i32) -> f32 uses { Clock } { full }
pub fn main() -> f32 {
    let f = pick()
    with { Clock.Fixed(0.5f32) } { f(1i32) }
}
"#;
        let lower = |text: &str| {
            let parsed = slime_syntax::parse_with_edition(FileId(0), text, slime_syntax::Edition::V05);
            assert!(!parsed.diagnostics.has_errors());
            let hir = lower_module(ModuleId(0), &parsed.module);
            let check = check_module_for_target(&hir, PointerWidth::W64);
            assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
            (hir, check)
        };
        let (hir, check) = lower(source);
        let (previous, _) = lower_to_mir_reusing_owned("clock", &hir, &check, BuildProfile::Dev, None)
            .expect("lower private factory");
        let index = build_mir_fn_index(&hir, &check.shader_only, true).expect("function index");
        for (name, edit) in [("pick", source.replace("{ full }", "{ half }")), ("full", source.replace("1.0f32", "2.0f32"))] {
            let original = hir.fns.values().find(|f| f.name == name).expect("function");
            let (edited, checked) = lower(&edit);
            let same = MirSameBindings {
                previous: previous.clone(),
                definitions: &BTreeSet::new(),
                edit_old_range: original.span.start..original.span.end,
                byte_delta: 0,
                unique_names: true,
            };
            let outcome = lower_to_mir_in_place_same_bindings(
                "clock", &edited, &checked, same, &index, &[original.def_id],
            );
            assert!(matches!(outcome, InPlaceMirOutcome::Fallback(_)), "{name}");
        }
    }

    #[test]
    fn editing_alias_constructors_reuses_the_existing_nominal_maps() {
        let src = "@copy struct Point { x: u32 }\ntype P = Point\nfn read() -> u32 { P { x: 3u32 }.x }\n";
        let edited = src.replace("3u32", "4u32");
        let (h0, c0) = crate::compile_source(src).expect("initial alias source");
        let (previous, _) = lower_to_mir_reusing_owned("m", &h0, &c0, BuildProfile::Dev, None).expect("initial MIR");
        let index = build_mir_fn_index(&h0, &c0.shader_only, true).expect("function index");
        let read = h0.fns.values().find(|f| f.name == "read").expect("read function");
        let same = MirSameBindings {
            previous,
            definitions: &BTreeSet::new(),
            edit_old_range: read.span.start..read.span.end,
            byte_delta: 0,
            unique_names: true,
        };
        let (hir, check) = crate::compile_source(&edited).expect("edited alias source");
        let InPlaceMirOutcome::Updated(actual, _) =
            lower_to_mir_in_place_same_bindings("m", &hir, &check, same, &index, &[read.def_id])
        else {
            panic!("unchanged nominal aliases should permit incremental lowering");
        };
        let (clean, _) = lower_to_mir_reusing_owned("m", &hir, &check, BuildProfile::Dev, None).expect("clean MIR");
        assert_eq!(actual.functions, clean.functions);
        assert_eq!(actual.structs, clean.structs);
    }

    #[test]
    fn in_place_fallback_does_not_shift_earlier_suffix_functions() {
        let src = "fn first() -> i32 { 1 }\nfn mid() -> i32 { 2 }\nfn last() -> i32 { 3 }\n";
        let edited = "fn first() -> i32 { 100 }\nfn mid() -> i32 { 2 }\nfn last() -> i32 { 3 }\n";
        let p0 = parse(FileId(0), src);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        let (mut m0, _) = lower_to_mir_reusing_owned("m", &h0, &c0, BuildProfile::Dev, None)
            .expect("initial lower");
        let fn_idx =
            build_mir_fn_index(&h0, &c0.shader_only, has_unique_fn_keys(&h0)).expect("fn index");
        // Corrupt a location inside the second suffix function (`last`).
        let last_idx = m0
            .functions
            .iter()
            .position(|f| f.name == "last")
            .expect("last");
        let mid_idx = m0
            .functions
            .iter()
            .position(|f| f.name == "mid")
            .expect("mid");
        let first_old_span = h0
            .fns
            .values()
            .find(|f| f.name == "first")
            .expect("first")
            .span;
        let first_id = h0
            .fns
            .values()
            .find(|f| f.name == "first")
            .expect("first")
            .def_id;
        let mid_before = m0.functions[mid_idx].span;
        m0.functions[last_idx].add_local("bad", Type::I32, false, MirSpan::new(0, 0, 1));

        let p1 = parse(FileId(0), edited);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let c1 = check_module_for_target(&h1, PointerWidth::W64);
        let same = MirSameBindings {
            previous: m0,
            definitions: &BTreeSet::new(),
            edit_old_range: first_old_span.start..first_old_span.end,
            byte_delta: 2,
            unique_names: true,
        };
        let InPlaceMirOutcome::Fallback(returned) =
            lower_to_mir_in_place_same_bindings("m", &h1, &c1, same, &fn_idx, &[first_id])
        else {
            panic!("expected fallback when later suffix function fails relocation preflight");
        };
        assert_eq!(returned.functions[mid_idx].span, mid_before);
    }
}
