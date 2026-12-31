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

#[path = "generic_sharing.rs"]
pub(crate) mod generic_sharing;
#[path = "generic_structs.rs"]
mod generic_structs;
#[path = "iter/ranges.rs"]
mod ranges;
#[path = "numeric/mod.rs"]
mod numeric;
#[path = "temporary.rs"]
mod temporary;
#[path = "slices.rs"]
mod slices;
#[path = "collections/mod.rs"]
mod collections;
#[path = "sort.rs"]
mod sort;
#[path = "derive.rs"]
mod derive;
#[path = "text/owned.rs"]
mod owned;
#[path = "comptime.rs"]
mod comptime;
#[path = "comptime_block.rs"]
mod comptime_block;
#[path = "text/fmt/mod.rs"]
mod fmt;
#[path = "text/mod.rs"]
mod text;
#[path = "numeric/vectors.rs"]
mod vectors;
#[path = "patterns/mod.rs"]
mod patterns;
#[path = "callbacks/mod.rs"]
mod callbacks;
#[path = "fixed_clock.rs"]
mod fixed_clock;
#[path = "grad.rs"]
mod grad;
#[path = "numeric/matrices.rs"]
mod matrices;
#[path = "t10.rs"]
mod t10;
#[path = "conc/mod.rs"]
mod conc;
#[path = "t13_t20_t21.rs"]
mod t13_t20_t21;
#[path = "iter/mod.rs"]
mod iter;
#[path = "core/mod.rs"]
mod core;
#[path = "calls/mod.rs"]
mod calls;

pub(crate) use numeric::ops::*;
pub(crate) use patterns::collect::*;
pub(crate) use core::caps::*;


/// Lowers checked Slime HIR into a [`slime_mir::Module`] under [`BuildProfile::Dev`].
pub fn lower_to_mir(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<Module, Vec<Diagnostic>> {
    lower_to_mir_with_profile(name, hir, check, BuildProfile::Dev)
}

/// Lowers checked Slime HIR into a [`slime_mir::Module`], returning its [`generic_sharing::SizeLedger`]
/// and [`generic_sharing::DispatchReport`]. When `share_generics` is `true`, generic instantiations
/// with identical layout and MIR behavior share one compiled body (except `@specialize` functions).
pub fn lower_to_mir_with_sharing(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    share_generics: bool,
) -> Result<(Module, generic_sharing::SizeLedger, generic_sharing::DispatchReport), Vec<Diagnostic>> {
    let (module, _, ledger, dispatch) =
        lower_to_mir_reusing_inner(name, hir, check, profile, None, None, Some(share_generics))?;
    Ok((
        module,
        ledger.expect("ledger requested"),
        dispatch.expect("dispatch report requested"),
    ))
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
    let share = std::env::var_os("SLIME_NO_GENERIC_SHARING").is_none();
    lower_to_mir_reusing_inner(name, hir, check, profile, None, None, Some(share))
        .map(|(module, _, _, _)| module)
}

/// Lowers checked Slime HIR into a [`slime_mir::Module`] with an explicit package root for `embed(...)`.
pub fn lower_to_mir_with_embed_root(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    embed_root: Option<std::path::PathBuf>,
) -> Result<Module, Vec<Diagnostic>> {
    let share = std::env::var_os("SLIME_NO_GENERIC_SHARING").is_none();
    lower_to_mir_reusing_inner(name, hir, check, profile, None, embed_root, Some(share))
        .map(|(module, _, _, _)| module)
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
    ctx.register_drop_impls();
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
    ctx.finish_grads();
    ctx.attach_specialization_contracts();
    ctx.module.carried_type_transfer = slime_check::infer_type_transfer(hir);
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
            if !ctx.is_def_active(did) {
                continue;
            }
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
    ctx.register_drop_impls();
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
    ctx.finish_grads();
    ctx.attach_specialization_contracts();
    ctx.module.carried_type_transfer = slime_check::infer_type_transfer(hir);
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

pub(crate) enum MirFunctionIdsMeta {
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
    lower_to_mir_reusing_inner(name, hir, check, profile, reuse, None, None)
        .map(|(module, reused, _, _)| (module, reused))
}

#[allow(clippy::type_complexity)]
fn lower_to_mir_reusing_inner(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
    reuse: Option<&MirReuse<'_>>,
    embed_root: Option<std::path::PathBuf>,
    share_generics: Option<bool>,
) -> Result<
    (
        Module,
        Vec<FuncId>,
        Option<generic_sharing::SizeLedger>,
        Option<generic_sharing::DispatchReport>,
    ),
    Vec<Diagnostic>,
> {
    let mut ctx = MirLowerCtx::new(name, hir, check);
    ctx.profile = profile;
    ctx.embed_root = embed_root;
    if profile == BuildProfile::Release {
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            if !ctx.is_def_active(did) {
                continue;
            }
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
    ctx.register_drop_impls();
    let mut reused = Vec::new();
    let reuse = reuse.filter(|old| registered_contracts_match(&ctx.module, old.previous));
    let function_ids = reuse.and_then(|old| registered_function_ids(&ctx.module, old.previous, hir, old.previous_hir));
    ctx.lower_all_bodies(reuse.zip(function_ids.as_ref()), &mut reused);
    if profile == BuildProfile::Dev {
        ctx.lower_tests();
    }
    ctx.finish_clock_callbacks();
    ctx.finish_grads();
    ctx.attach_specialization_contracts();
    ctx.module.carried_type_transfer = slime_check::infer_type_transfer(hir);
    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }
    if let Some(enabled) = share_generics {
        let specialized_fids: std::collections::HashSet<FuncId> = ctx
            .specializations
            .iter()
            .filter(|(spec, _)| {
                hir.fns
                    .get(&spec.definition)
                    .is_some_and(|f| f.attrs.is_specialize)
            })
            .map(|(_, &fid)| fid)
            .collect();
        let ledger = generic_sharing::share_generic_bodies_for_hir(&mut ctx.module, hir, &ctx.func_map, &specialized_fids, enabled);
        let dispatch = generic_sharing::report_call_dispatch(&ctx.module);
        return Ok((ctx.module, reused, Some(ledger), Some(dispatch)));
    }
    Ok((ctx.module, reused, None, None))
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
        && previous.narrow_field_shapes == registered.narrow_field_shapes
        && previous.narrow_buffer_shapes == registered.narrow_buffer_shapes
        && previous.linear_structs == registered.linear_structs
        && previous.view_structs == registered.view_structs
        && previous.owned_structs == registered.owned_structs
        && previous.linear_enums == registered.linear_enums
        && previous.user_drops.struct_drops.keys().eq(registered.user_drops.struct_drops.keys())
        && previous.user_drops.enum_drops.keys().eq(registered.user_drops.enum_drops.keys())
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
pub(crate) struct MirFunctionIds<'a> {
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

impl<'a> MirLowerCtx<'a> {
    fn attach_specialization_contracts(&mut self) {
        // Populate specialized functions' source `take` modes and Send/Sync obligations
        // after lowering finishes so specialization metadata stays outside `specialize.rs`.
        for (spec, &fid) in &self.specializations {
            let Some(hfn) = self.hir.fns.get(&spec.definition) else {
                continue;
            };
            let Some(func) = self.module.functions.get_mut(fid.index()) else {
                continue;
            };
            if func.carried_transfer.is_empty() {
                func.carried_transfer = slime_check::transfer_obligations_for_hir_fn(
                    self.hir,
                    hfn,
                    &spec.type_args,
                );
            }
            if func.param_takes.is_empty() && func.param_count > 0 {
                let mut takes = Vec::with_capacity(func.param_count);
                for (i, p) in hfn.params.iter().enumerate() {
                    if let Some(cb) = spec.callbacks.iter().find(|c| c.index == i) {
                        takes.resize(takes.len() + cb.captures.len(), false);
                    } else {
                        takes.push(p.mode == ParamMode::Take);
                    }
                }
                if spec.fixed_clock {
                    takes.push(false);
                }
                func.param_takes = takes;
            }
        }
    }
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
        && previous.param_takes == registered.param_takes
        && previous.carried_transfer.len() == registered.carried_transfer.len()
        && previous
            .carried_transfer
            .iter()
            .zip(&registered.carried_transfer)
            .all(|(a, b)| (&a.value, a.certainty, a.origin) == (&b.value, b.certainty, b.origin))
        && previous.narrow_views == registered.narrow_views
        && previous.narrow_local_shapes == registered.narrow_local_shapes
        && previous.secret_locals == registered.secret_locals
        && previous.ret_ty == registered.ret_ty
        && previous.gpu_io == registered.gpu_io
        && previous.return_loan_shared_mask == registered.return_loan_shared_mask
        && previous.return_loan_mut_mask == registered.return_loan_mut_mask
        && previous.param_locals().iter().zip(registered.param_locals()).all(|(a, b)| {
            a.id == b.id && a.is_temporary == b.is_temporary && a.name == b.name
                && a.ty == b.ty && a.mutable == b.mutable
        })
}

pub(crate) struct MirLowerCtx<'a> {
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
    comptime_depth: usize,
    comptime_trace: Vec<String>,
    t10: t10::T10State,
    t12: conc::T12State,
    math_stubs: HashMap<(BuiltinSym, bool, bool), FuncId>,
    grad_stubs: HashMap<FuncId, FuncId>,
    pending_grads: Vec<(FuncId, FuncId, MirSpan)>,
    extern_call_stubs: HashMap<(slime_mir::ExternFnId, Vec<slime_mir::ExternArgMode>), FuncId>,
    embed_root: Option<std::path::PathBuf>,
    embed_sites: HashMap<MirSpan, (String, SrcSpan)>,
    in_std_fn: bool,
    target_ctx: slime_syntax::targets::TargetContext,
    cond_redirects: HashMap<DefId, DefId>,
}

#[derive(Clone)]
pub(crate) struct LoopFrame {
    label: Option<String>,
    exit: BlockId,
    resume: BlockId,
    writeback: Option<LoopWriteback>,
    result: Option<LocalId>,
}

impl LoopFrame {
    fn new(label: Option<String>, exit: BlockId, resume: BlockId, writeback: Option<LoopWriteback>) -> Self {
        Self { label, exit, resume, writeback, result: None }
    }
}

#[derive(Clone)]
pub(crate) enum LoopWriteback {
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

pub(crate) struct BodyCtx {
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
    scope_drop_locals: Vec<(usize, Vec<LocalId>)>,
    moved_owned: std::collections::HashSet<LocalId>,
    secret_hir_locals: std::collections::HashSet<HirLocalId>,
    conc_locals: HashMap<LocalId, conc::ConcKind>,
    yield_stub: Option<FuncId>,
    yield_defers: Vec<(BlockId, Vec<HirExpr>)>,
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
            scope_drop_locals: Vec::new(),
            moved_owned: std::collections::HashSet::new(),
            secret_hir_locals: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
            yield_stub: None,
            yield_defers: Vec::new(),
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
