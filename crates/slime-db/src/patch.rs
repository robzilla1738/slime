//! Fine-grained single-file incremental patching for `sig`, `field_add`, and `variant_add` edits.
//!
//! When a clean single-file edit touches a small contiguous slice of `struct`, `enum`,
//! or `fn` items (plus their direct dependents), this module lowers, checks, and MIR-lowers
//! only that slice plus minimal callee stubs, shifts suffix IDs/spans in place, and verifies
//! the patched functions via `slime_lower::verify_mir_reusing`. Any edit outside these
//! invariants returns `None` and falls back cleanly to the general incremental path.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use slime_check::{check_module_for_target, CheckResult, HirIdMap, Ty};
use slime_diagnostics::{DiagnosticBag, FileId, Span};
use slime_hir::{
    lower_module_for_target, DefId, HirBlock, HirEnum, HirEnumPatPayload, HirExpr, HirExprKind,
    HirField, HirFn, HirId, HirItem, HirModule, HirPattern, HirPatternKind, HirStmt, HirStmtKind,
    HirStruct, HirStructPatField, HirType, HirTypeKind, HirVariantKind, LocalId, ModuleId,
    Resolution,
};
use slime_lower::{lower_to_mir_with_profile, verify_mir_reusing, BuildProfile};
use slime_mir::{EnumId, FuncId, Module as MirModule, Span as MirSpan, StructId, Type as MirType};
use slime_pkg::TargetKind;
use slime_syntax::{ast, ReparseEdit};

use crate::hash::{fn_key, FileFingerprints};
use crate::index::FileIndex;

/// Output of a successful in-place patch.
pub(crate) struct PatchOutcome {
    pub new_text: String,
    pub new_ast: ast::Module,
    pub hir: HirModule,
    pub check: CheckResult,
    pub verified: Option<MirModule>,
    pub index: FileIndex,
    pub fingerprints: FileFingerprints,
    pub changed_sigs: Vec<String>,
    pub changed_bodies: Vec<String>,
    pub rechecked_defs: Vec<String>,
    pub reused_defs: Vec<String>,
    pub mir_reused_functions: usize,
    pub navigation_reused_functions: usize,
    pub edit_new_items: (usize, usize),
    pub is_error: bool,
    pub restore_saved_clean: Option<(String, HirModule, CheckResult, MirModule, FileFingerprints)>,
}

/// Inputs moved from the previous clean `FileEntry`.
pub(crate) struct PatchInput {
    pub fid: FileId,
    pub path: String,
    pub old_text: String,
    pub new_text: String,
    pub target: TargetKind,
    pub new_ast: ast::Module,
    pub edit: ReparseEdit,
    pub hir: HirModule,
    pub check: CheckResult,
    pub verified: MirModule,
    pub index: FileIndex,
    pub fingerprints: FileFingerprints,
}

const MAX_PATCH_ITEMS: usize = 32;
const MAX_STUB_ITEMS: usize = 16;

/// Returns `true` when `hir` and `verified` qualify for fast mini-module splicing.
pub(crate) fn can_attempt_patch(hir: &HirModule, verified: &MirModule) -> bool {
    hir.diagnostics.is_empty()
        && hir.traits.is_empty()
        && hir.impls.is_empty()
        && hir.capabilities.is_empty()
        && hir.type_aliases.is_empty()
        && hir.consts.is_empty()
        && hir.imports.is_empty()
        && hir.tests.is_empty()
        && !hir.has_shader_operations
        && !hir.has_secrets
        && hir.structs.values().all(|s| s.generics.is_empty() && !s.attrs.is_linear)
        && hir.enums.values().all(|e| e.generics.is_empty() && !e.attrs.is_linear)
        && hir.fns.values().all(|f| {
            f.generics.is_empty()
                && f.owner.is_none()
                && f.trait_id.is_none()
                && f.attrs.gpu_stage.is_none()
                && f.body.is_some()
        })
        && verified.table_types.is_empty()
        && verified.tables.is_empty()
        && verified.globals.is_empty()
        && verified.specializations.is_empty()
        && verified.assertion_messages.is_empty()
        && !verified.has_linear_types()
        && verified.func_sigs.is_empty()
}

/// Checks if a `ReparseEdit` replaces a small set of matching `Struct`/`Enum`/`Fn` items.
pub(crate) fn edit_matches_patch_shape(module: &ast::Module, edit: &ReparseEdit) -> bool {
    !edit.old_items.is_empty()
        && edit.old_items.len() == edit.new_item_count
        && edit.old_items.len() <= 8
        && module
            .items
            .get(edit.old_items.start..edit.old_items.start + edit.new_item_count)
            .is_some_and(|slice| {
                slice.iter().all(|it| {
                    matches!(
                        it.kind,
                        ast::ItemKind::Struct(_) | ast::ItemKind::Enum(_) | ast::ItemKind::Fn(_)
                    )
                })
            })
}

/// Attempts to patch a clean single-file edit (`sig`, `field_add`, `variant_add`, or `clean -> err`)
/// in place. Returns `Err(input)` with all owned buffers intact if any precondition fails.
pub(crate) fn try_patch_single_file(mut input: Box<PatchInput>) -> Result<PatchOutcome, Box<PatchInput>> {
    if !can_attempt_patch(&input.hir, &input.verified)
        || !edit_matches_patch_shape(&input.new_ast, &input.edit)
        || input.new_ast.items.len() != input.hir.items.len()
    {
        return Err(input);
    }
    let Some(range) = compute_patch_range(&input) else {
        return Err(input);
    };
    let (lo, hi) = (range.start, range.end);
    if hi - lo > MAX_PATCH_ITEMS {
        return Err(input);
    }
    // Check item kinds & names match 1-to-1 across `lo..hi`.
    let mut old_slice_defs: Vec<DefId> = Vec::new();
    let mut patch_keys: BTreeSet<String> = BTreeSet::new();
    let mut patch_fn_ids: Vec<DefId> = Vec::new();
    let mut old_hir_ranges: Vec<Range<u32>> = Vec::new();
    let mut old_local_ranges: Vec<Range<u32>> = Vec::new();
    let mut old_excluded_spans: Vec<Span> = Vec::new();
    let mut old_item_keys: Vec<String> = Vec::new();

    for idx in lo..hi {
        let new_item = &input.new_ast.items[idx];
        match (&input.hir.items[idx], &new_item.kind) {
            (HirItem::Struct(did), ast::ItemKind::Struct(ns)) => {
                let s = &input.hir.structs[did];
                if s.name != ns.name.name || !ns.generics.is_empty() {
                    return Err(input);
                }
                old_slice_defs.push(*did);
                let k = format!("struct:{}", s.name);
                patch_keys.insert(k.clone());
                old_item_keys.push(k);
                old_excluded_spans.push(s.span);
                let bounds = struct_hir_bounds(s);
                if bounds.0 != u32::MAX {
                    old_hir_ranges.push(bounds.0..bounds.1);
                }
                // Reject field refinements/defaults that allocate locals outside fn ranges.
                if s.fields.iter().any(|f| f.refinement.is_some() || f.default.is_some())
                    && has_non_empty_local_range(&input.hir, s.span)
                {
                    return Err(input);
                }
            }
            (HirItem::Enum(did), ast::ItemKind::Enum(ne)) => {
                let e = &input.hir.enums[did];
                if e.name != ne.name.name || !ne.generics.is_empty() {
                    return Err(input);
                }
                old_slice_defs.push(*did);
                for v in &e.variants {
                    old_slice_defs.push(v.def_id);
                }
                let k = format!("enum:{}", e.name);
                patch_keys.insert(k.clone());
                old_item_keys.push(k);
                old_excluded_spans.push(e.span);
                let bounds = enum_hir_bounds(e);
                if bounds.0 != u32::MAX {
                    old_hir_ranges.push(bounds.0..bounds.1);
                }
            }
            (HirItem::Fn(did), ast::ItemKind::Fn(nf)) => {
                let f = &input.hir.fns[did];
                if f.name != nf.name.name || !nf.generics.is_empty() {
                    return Err(input);
                }
                old_slice_defs.push(*did);
                patch_fn_ids.push(*did);
                let k = fn_key(&input.hir, f);
                patch_keys.insert(k.clone());
                old_item_keys.push(k);
                old_excluded_spans.push(f.span);
                if f.node_ids.start < f.node_ids.end {
                    old_hir_ranges.push(f.node_ids.clone());
                }
                if f.local_ids.start < f.local_ids.end {
                    old_local_ranges.push(f.local_ids.clone());
                }
            }
            _ => return Err(input),
        }
    }
    if old_slice_defs.is_empty() {
        return Err(input);
    }
    old_slice_defs.sort_unstable();

    // Verify no function/struct/enum OUTSIDE `lo..hi` depends on anything in `patch_keys`
    // (including fine-grained `struct_shape:`/`enum_variants:`/`field:`/`variant:` projections).
    for k in &patch_keys {
        if let Some(deps) = input.index.rev_deps.get(k) {
            if deps.iter().any(|d| !patch_keys.contains(d)) {
                return Err(input);
            }
        }
        if let Some(name) = k.strip_prefix("struct:") {
            let meta = format!("struct_meta:{name}");
            let shape = format!("struct_shape:{name}");
            let field_prefix = format!("field:{name}.");
            for pk in [meta.as_str(), shape.as_str()] {
                if input
                    .index
                    .rev_proj_deps
                    .get(pk)
                    .is_some_and(|ds| ds.iter().any(|d| !patch_keys.contains(d)))
                {
                    return Err(input);
                }
            }
            if input
                .index
                .rev_proj_deps
                .range(field_prefix.clone()..)
                .take_while(|(pk, _)| pk.starts_with(&field_prefix))
                .any(|(_, ds)| ds.iter().any(|d| !patch_keys.contains(d)))
            {
                return Err(input);
            }
        } else if let Some(name) = k.strip_prefix("enum:") {
            let meta = format!("enum_meta:{name}");
            let variants = format!("enum_variants:{name}");
            let variant_prefix = format!("variant:{name}.");
            for pk in [meta.as_str(), variants.as_str()] {
                if input
                    .index
                    .rev_proj_deps
                    .get(pk)
                    .is_some_and(|ds| ds.iter().any(|d| !patch_keys.contains(d)))
                {
                    return Err(input);
                }
            }
            if input
                .index
                .rev_proj_deps
                .range(variant_prefix.clone()..)
                .take_while(|(pk, _)| pk.starts_with(&variant_prefix))
                .any(|(_, ds)| ds.iter().any(|d| !patch_keys.contains(d)))
            {
                return Err(input);
            }
        }
    }

    // Also verify no `lo..hi` item relies on unpatchable items outside `lo..hi`.
    // Gather external `Struct`, `Enum`, and `Fn` dependencies as stubs (transitive, capped at MAX_STUB_ITEMS).
    let stub_indices = match collect_stub_callees(
        &input.hir,
        &input.index,
        &patch_keys,
        lo..hi,
    ) {
        Some(res) => res,
        None => return Err(input),
    };

    old_hir_ranges = coalesce_ranges(old_hir_ranges);
    old_local_ranges = coalesce_ranges(old_local_ranges);

    // Build tiny mini-AST: `new_ast.items[lo..hi]` + stub callees appended after.
    let mut mini_items = Vec::with_capacity((hi - lo) + stub_indices.len());
    for item in &input.new_ast.items[lo..hi] {
        mini_items.push(item.clone());
    }
    for &si in &stub_indices {
        mini_items.push(input.new_ast.items[si].clone());
    }
    let mini_ast = ast::Module {
        edition: input.new_ast.edition,
        inner_docs: Vec::new(),
        attrs: Vec::new(),
        items: mini_items,
        span: input.new_ast.span,
    };

    let width = input.target.pointer_width();
    let mini_hir = lower_module_for_target(ModuleId(input.fid.0), &mini_ast, width);
    if mini_hir.has_secrets {
        return Err(input);
    }
    if !mini_hir.diagnostics.is_empty() {
        // Pure clean -> syntax/HIR error path: keep clean `old` snapshot without cloning.
        let bad_hir = mini_hir;
        let bad_check = check_module_for_target(&bad_hir, width);
        return Ok(make_error_outcome(input, bad_hir, bad_check, lo..hi));
    }

    let mini_check = check_module_for_target(&mini_hir, width);
    if !mini_check.diagnostics.is_empty() {
        return Ok(make_error_outcome(input, mini_hir, mini_check, lo..hi));
    }

    // Also lower `mini_hir` through the real `slime-lower` pipeline.
    let mini_mir = match lower_to_mir_with_profile(
        &input.path,
        &mini_hir,
        &mini_check,
        BuildProfile::Dev,
    ) {
        Ok(m) => m,
        Err(_) => return Err(input),
    };
    if !mini_mir.table_types.is_empty()
        || !mini_mir.tables.is_empty()
        || !mini_mir.globals.is_empty()
        || !mini_mir.specializations.is_empty()
        || !mini_mir.assertion_messages.is_empty()
        || mini_mir.has_linear_types()
        || !mini_mir.func_sigs.is_empty()
    {
        return Err(input);
    }

    // Compute exact slice counts for `lo..hi` inside `mini_hir`.
    let patch_item_count = hi - lo;
    let mut new_slice_def_end = 0u32;
    let mut new_hir_end_mini = 0u32;
    let mut new_local_end_mini = 0u32;
    let mut stub_mini_defs: Vec<(DefId, DefId)> = Vec::with_capacity(stub_indices.len());

    for (mi, item) in mini_hir.items.iter().enumerate() {
        if mi < patch_item_count {
            match *item {
                HirItem::Struct(did) => {
                    new_slice_def_end = new_slice_def_end.max(did.0 + 1);
                    let b = struct_hir_bounds(&mini_hir.structs[&did]);
                    if b.1 > 0 {
                        new_hir_end_mini = new_hir_end_mini.max(b.1);
                    }
                }
                HirItem::Enum(did) => {
                    let e = &mini_hir.enums[&did];
                    new_slice_def_end = new_slice_def_end.max(did.0 + 1);
                    for v in &e.variants {
                        new_slice_def_end = new_slice_def_end.max(v.def_id.0 + 1);
                    }
                    let b = enum_hir_bounds(e);
                    if b.1 > 0 {
                        new_hir_end_mini = new_hir_end_mini.max(b.1);
                    }
                }
                HirItem::Fn(did) => {
                    let f = &mini_hir.fns[&did];
                    new_slice_def_end = new_slice_def_end.max(did.0 + 1);
                    new_hir_end_mini = new_hir_end_mini.max(f.node_ids.end);
                    new_local_end_mini = new_local_end_mini.max(f.local_ids.end);
                }
                _ => return Err(input),
            }
        } else {
            let old_idx = stub_indices[mi - patch_item_count];
            match (item, &input.hir.items[old_idx]) {
                (HirItem::Struct(mini_did), HirItem::Struct(old_did))
                | (HirItem::Fn(mini_did), HirItem::Fn(old_did)) => {
                    stub_mini_defs.push((*mini_did, *old_did));
                }
                (HirItem::Enum(mini_did), HirItem::Enum(old_did)) => {
                    let mini_e = &mini_hir.enums[mini_did];
                    let old_e = &input.hir.enums[old_did];
                    if mini_e.variants.len() != old_e.variants.len() {
                        return Err(input);
                    }
                    stub_mini_defs.push((*mini_did, *old_did));
                    for (mv, ov) in mini_e.variants.iter().zip(&old_e.variants) {
                        stub_mini_defs.push((mv.def_id, ov.def_id));
                    }
                }
                _ => return Err(input),
            }
        }
    }

    let byte_delta = input.new_text.len() as i64 - input.old_text.len() as i64;
    let edit_old_end = input.edit.old_range.end;

    // Map mini StructId/EnumId/FuncId -> full-module IDs with zero string clones.
    let needed_structs: HashMap<&str, StructId> = mini_mir
        .structs
        .iter()
        .map(|s| (s.name.as_str(), s.id))
        .collect();
    let mut struct_remap: HashMap<StructId, StructId> = HashMap::with_capacity(needed_structs.len());
    if !needed_structs.is_empty() {
        for s in &input.verified.structs {
            if let Some(&mid) = needed_structs.get(s.name.as_str()) {
                struct_remap.insert(mid, s.id);
                if struct_remap.len() == needed_structs.len() {
                    break;
                }
            }
        }
        if struct_remap.len() != needed_structs.len() {
            return Err(input);
        }
    }
    let needed_enums: HashMap<&str, EnumId> = mini_mir
        .enums
        .iter()
        .map(|e| (e.name.as_str(), e.id))
        .collect();
    let mut enum_remap: HashMap<EnumId, EnumId> = HashMap::with_capacity(needed_enums.len());
    if !needed_enums.is_empty() {
        for e in &input.verified.enums {
            if let Some(&mid) = needed_enums.get(e.name.as_str()) {
                enum_remap.insert(mid, e.id);
                if enum_remap.len() == needed_enums.len() {
                    break;
                }
            }
        }
        if enum_remap.len() != needed_enums.len() {
            return Err(input);
        }
    }
    let needed_fns: HashMap<&str, FuncId> = mini_mir
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f.id))
        .collect();
    let patch_fn_names: HashSet<&str> = patch_fn_ids
        .iter()
        .map(|did| input.hir.fns[did].name.as_str())
        .collect();
    let mut func_remap: HashMap<FuncId, FuncId> = HashMap::with_capacity(needed_fns.len());
    let mut patched_fids: BTreeSet<FuncId> = BTreeSet::new();
    if !needed_fns.is_empty() {
        for f in &input.verified.functions {
            if let Some(&mid) = needed_fns.get(f.name.as_str()) {
                func_remap.insert(mid, f.id);
                if patch_fn_names.contains(f.name.as_str()) {
                    patched_fids.insert(f.id);
                }
                if func_remap.len() == needed_fns.len() {
                    break;
                }
            }
        }
        if func_remap.len() != needed_fns.len() {
            return Err(input);
        }
    }
    // Safety: no untouched function in `old_mir` may reference any changed StructId/EnumId.
    let changed_struct_fids: HashSet<StructId> = mini_mir
        .structs
        .iter()
        .filter(|s| patch_keys.contains(&format!("struct:{}", s.name)))
        .filter_map(|s| {
            let full = struct_remap[&s.id];
            let mut remapped = s.clone();
            remapped.id = full;
            for field in &mut remapped.fields {
                remap_mir_type(&mut field.ty, &struct_remap, &enum_remap);
            }
            (input.verified.structs[full.index()] != remapped).then_some(full)
        })
        .collect();
    let changed_enum_fids: HashSet<EnumId> = mini_mir
        .enums
        .iter()
        .filter(|e| patch_keys.contains(&format!("enum:{}", e.name)))
        .filter_map(|e| {
            let full = enum_remap[&e.id];
            let mut remapped = e.clone();
            remapped.id = full;
            for v in &mut remapped.variants {
                for ty in &mut v.payload {
                    remap_mir_type(ty, &struct_remap, &enum_remap);
                }
            }
            (input.verified.enums[full.index()] != remapped).then_some(full)
        })
        .collect();
    for f in &input.verified.functions {
        if patched_fids.contains(&f.id) {
            continue;
        }
        if func_references_types(f, &changed_struct_fids, &changed_enum_fids) {
            return Err(input);
        }
    }

    // Remap patched functions before mutating `input.verified` so any missing callee ID
    // bails out cleanly with the previous MIR completely intact.
    let mut remapped_fns: Vec<(FuncId, slime_mir::Function)> =
        Vec::with_capacity(patch_fn_names.len());
    for new_f in mini_mir
        .functions
        .iter()
        .filter(|f| patch_fn_names.contains(f.name.as_str()))
    {
        let full_fid = func_remap[&new_f.id];
        let mut remapped_fn = new_f.clone();
        remapped_fn.id = full_fid;
        if remap_mir_function(&mut remapped_fn, &struct_remap, &enum_remap, &func_remap).is_none() {
            return Err(input);
        }
        remapped_fns.push((full_fid, remapped_fn));
    }

    // --- 1. Shift & splice `input.verified` (MIR) in place ---
    let mut mir = input.verified;
    for s in &mini_mir.structs {
        if !patch_keys.contains(&format!("struct:{}", s.name)) {
            continue;
        }
        let full = struct_remap[&s.id];
        let mut remapped = s.clone();
        remapped.id = full;
        for field in &mut remapped.fields {
            remap_mir_type(&mut field.ty, &struct_remap, &enum_remap);
        }
        mir.structs[full.index()] = remapped;
    }
    for e in &mini_mir.enums {
        if !patch_keys.contains(&format!("enum:{}", e.name)) {
            continue;
        }
        let full = enum_remap[&e.id];
        let mut remapped = e.clone();
        remapped.id = full;
        for v in &mut remapped.variants {
            for ty in &mut v.payload {
                remap_mir_type(ty, &struct_remap, &enum_remap);
            }
        }
        mir.enums[full.index()] = remapped;
    }
    // Check no function outside `patched_fids` calls a patched function whose signature changed.
    let mut changed_sig_fids: BTreeSet<FuncId> = BTreeSet::new();
    for (full_fid, remapped_fn) in remapped_fns {
        let old_f = &mir.functions[full_fid.index()];
        let same_sig = old_f.ret_ty == remapped_fn.ret_ty
            && old_f.param_count == remapped_fn.param_count
            && old_f
                .locals
                .iter()
                .take(old_f.param_count)
                .zip(remapped_fn.locals.iter().take(remapped_fn.param_count))
                .all(|(a, b)| a.ty == b.ty && a.mutable == b.mutable);
        if !same_sig {
            changed_sig_fids.insert(full_fid);
        }
        mir.functions[full_fid.index()] = remapped_fn;
    }
    let mut reused_fids: Vec<FuncId> = Vec::with_capacity(mir.functions.len());
    for f in &mut mir.functions {
        if patched_fids.contains(&f.id) {
            continue;
        }
        if !changed_sig_fids.is_empty() && f.references_any_func(&changed_sig_fids) {
            // Unexpected caller outside patch range; bail out cleanly? Wait — we already mutated `mir`.
            // Actually `rev_deps` already guaranteed no caller outside `lo..hi` exists, so this is unreachable.
            input.verified = mir;
            return Err(input);
        }
        if byte_delta != 0 && f.span.start >= edit_old_end {
            shift_mir_function_spans(f, edit_old_end, byte_delta);
        }
        reused_fids.push(f.id);
    }
    let mir_reused_functions = reused_fids.len();
    if verify_mir_reusing(&mut mir, &reused_fids).is_err() {
        input.verified = mir;
        return Err(input);
    }

    // --- 2. Sparse in-place splice of `input.hir` (untouched DefId/LocalId/HirId stay fixed) ---
    let mut hir = input.hir;
    // Periodically compact via fallback if sparse tombstones accumulate.
    if hir.defs.len() > hir.fns.len() + hir.structs.len() + hir.enums.len() + hir.enums.values().map(|e| e.variants.len()).sum::<usize>() + 256 {
        input.hir = hir;
        input.verified = mir;
        return Err(input);
    }
    let mut def_map_mini_to_full: HashMap<DefId, DefId> = HashMap::with_capacity(
        new_slice_def_end as usize + stub_mini_defs.len(),
    );
    let mut next_def_id = hir.defs.len() as u32;
    let mut new_defs_iter = mini_hir
        .defs
        .into_iter()
        .take(new_slice_def_end as usize);
    let mut reused_def_count = 0usize;
    for d in 0..new_slice_def_end {
        let mut info = new_defs_iter.next().expect("mini defs present");
        let target_did = if (d as usize) < old_slice_defs.len() {
            reused_def_count += 1;
            old_slice_defs[d as usize]
        } else {
            let id = DefId(next_def_id);
            next_def_id += 1;
            id
        };
        info.id = target_did;
        def_map_mini_to_full.insert(DefId(d), target_did);
        if (target_did.0 as usize) < hir.defs.len() {
            hir.defs[target_did.0 as usize] = info;
        } else {
            hir.defs.push(info);
        }
    }
    // Clear unused old def slots (and pop contiguous tail slots).
    for &unused in old_slice_defs[reused_def_count..].iter().rev() {
        let idx = unused.0 as usize;
        if idx + 1 == hir.defs.len() {
            hir.defs.pop();
        } else {
            hir.defs[idx].name.clear();
        }
    }
    for (mini_did, old_did) in stub_mini_defs {
        def_map_mini_to_full.insert(mini_did, old_did);
    }

    // Allocate contiguous `LocalId` slice for `lo..hi`: reuse existing slice if it fits, else append.
    let new_local_off = if old_local_ranges.len() == 1
        && (old_local_ranges[0].end - old_local_ranges[0].start) >= new_local_end_mini
    {
        let r = &old_local_ranges[0];
        let base = r.start;
        if r.end as usize == hir.locals.len() {
            hir.locals.truncate((base + new_local_end_mini) as usize);
        }
        base
    } else if old_local_ranges.len() == 1 && old_local_ranges[0].end as usize == hir.locals.len() {
        old_local_ranges[0].start
    } else {
        hir.locals.len() as u32
    };
    for (i, mut li) in mini_hir
        .locals
        .into_iter()
        .take(new_local_end_mini as usize)
        .enumerate()
    {
        let slot = (new_local_off + i as u32) as usize;
        li.id = LocalId(slot as u32);
        if slot < hir.locals.len() {
            hir.locals[slot] = li;
        } else {
            hir.locals.push(li);
        }
    }

    // Allocate non-overlapping `HirId` offset for `lo..hi`: reuse if a single old range fits, else bump past max.
    let new_hir_off = if old_hir_ranges.len() == 1
        && (old_hir_ranges[0].end - old_hir_ranges[0].start) >= new_hir_end_mini
    {
        old_hir_ranges[0].start
    } else {
        let mut max_hid = 0u32;
        for f in hir.fns.values() {
            max_hid = max_hid.max(f.node_ids.end);
        }
        for s in hir.structs.values() {
            let b = struct_hir_bounds(s);
            if b.1 > max_hid {
                max_hid = b.1;
            }
        }
        for e in hir.enums.values() {
            let b = enum_hir_bounds(e);
            if b.1 > max_hid {
                max_hid = b.1;
            }
        }
        max_hid
    };

    // Remove old patched items before shifting untouched spans and inserting patched replacements.
    for &old_did in &old_slice_defs {
        hir.fns.remove(&old_did);
        hir.structs.remove(&old_did);
        hir.enums.remove(&old_did);
    }
    if byte_delta != 0 {
        shift_hir_spans(&mut hir, edit_old_end, byte_delta);
    }

    let mut changed_defs_full: Vec<DefId> = Vec::with_capacity(patch_item_count);
    let mut reindex_fn_ids: Vec<DefId> = Vec::new();
    for (mi, item) in mini_hir.items.into_iter().take(patch_item_count).enumerate() {
        let full_idx = lo + mi;
        match item {
            HirItem::Struct(mdid) => {
                let mut s = mini_hir.structs[&mdid].clone();
                remap_hir_struct(&mut s, &def_map_mini_to_full, new_hir_off, new_local_off);
                let ndid = s.def_id;
                hir.symbols.insert(s.name.clone(), ndid);
                hir.structs.insert(ndid, s);
                hir.items[full_idx] = HirItem::Struct(ndid);
                changed_defs_full.push(ndid);
            }
            HirItem::Enum(mdid) => {
                let mut e = mini_hir.enums[&mdid].clone();
                remap_hir_enum(&mut e, &def_map_mini_to_full, new_hir_off, new_local_off);
                let ndid = e.def_id;
                hir.symbols.insert(e.name.clone(), ndid);
                hir.enums.insert(ndid, e);
                hir.items[full_idx] = HirItem::Enum(ndid);
                changed_defs_full.push(ndid);
            }
            HirItem::Fn(mdid) => {
                let mut f = mini_hir.fns[&mdid].clone();
                remap_hir_fn(&mut f, &def_map_mini_to_full, new_hir_off, new_local_off);
                let ndid = f.def_id;
                hir.symbols.insert(f.name.clone(), ndid);
                hir.fns.insert(ndid, f);
                hir.items[full_idx] = HirItem::Fn(ndid);
                changed_defs_full.push(ndid);
                reindex_fn_ids.push(ndid);
            }
            _ => unreachable!("validated above"),
        }
    }

    // --- 3. O(|patched|) splice of `input.check` (untouched entries never move or rehash) ---
    let mut check = input.check;
    for id in &old_slice_defs {
        check.inferred_caps.remove(id);
    }
    for (mini_id, caps) in mini_check.inferred_caps {
        let full_id = def_map_mini_to_full[&mini_id];
        if reindex_fn_ids.contains(&full_id) {
            check.inferred_caps.insert(full_id, caps);
        }
    }
    for r in &old_hir_ranges {
        for h in r.start..r.end {
            let hid = HirId(h);
            check.expr_types.remove(&hid);
            check.call_type_args.remove(&hid);
            check.call_trait_ids.remove(&hid);
        }
    }
    for (hid, ty) in mini_check.expr_types {
        if hid.0 < new_hir_end_mini {
            check.expr_types.insert(
                HirId(new_hir_off + hid.0),
                remap_ty(ty, &def_map_mini_to_full),
            );
        }
    }
    for (hid, args) in mini_check.call_type_args {
        if hid.0 < new_hir_end_mini {
            check.call_type_args.insert(
                HirId(new_hir_off + hid.0),
                args.into_iter()
                    .map(|t| remap_ty(t, &def_map_mini_to_full))
                    .collect(),
            );
        }
    }
    for (hid, tid) in mini_check.call_trait_ids {
        if hid.0 < new_hir_end_mini {
            let mapped = def_map_mini_to_full.get(&tid).copied().unwrap_or(tid);
            check.call_trait_ids.insert(HirId(new_hir_off + hid.0), mapped);
        }
    }

    // --- 4. Update fingerprints for patched items only ---
    let mut fingerprints = input.fingerprints;
    let fresh_fp_mini = crate::hash::compute_def_fingerprints_subset(&hir, &changed_defs_full);
    let mut changed_sigs = BTreeSet::new();
    let mut changed_bodies = BTreeSet::new();
    for (k, new_dfp) in fresh_fp_mini.defs {
        match fingerprints.defs.get(&k).copied() {
            Some(old_dfp) if old_dfp == new_dfp => {}
            Some(old_dfp) => {
                if old_dfp.sig_hash == new_dfp.sig_hash {
                    changed_bodies.insert(k.clone());
                } else {
                    changed_sigs.insert(k.clone());
                }
                fingerprints.defs.insert(k, new_dfp);
            }
            None => {
                changed_sigs.insert(k.clone());
                fingerprints.defs.insert(k, new_dfp);
            }
        }
    }
    for (k, v) in fresh_fp_mini.effects {
        fingerprints.effects.insert(k, v);
    }
    let prefixes: Vec<String> = patch_keys
        .iter()
        .filter_map(|k| {
            k.strip_prefix("struct:")
                .map(|sn| format!("field:{sn}."))
                .or_else(|| k.strip_prefix("enum:").map(|en| format!("variant:{en}.")))
        })
        .collect();
    if !prefixes.is_empty() {
        fingerprints.projections.retain(|pk, _| {
            !prefixes.iter().any(|pref| pk.starts_with(pref.as_str()))
                || fresh_fp_mini.projections.contains_key(pk)
        });
    }
    for (k, v) in fresh_fp_mini.projections {
        fingerprints.projections.insert(k, v);
    }
    fingerprints.recompute_combined();

    // --- 5. Update `FileIndex` incrementally (never scanning unchanged rule_* fns) ---
    let (index, navigation_reused_functions) = FileIndex::refresh_patched(
        &hir,
        &check,
        input.index,
        input.edit.old_range.clone(),
        byte_delta,
        &old_excluded_spans,
        &old_item_keys,
        &changed_defs_full,
        &reindex_fn_ids,
    );

    let rechecked_set: BTreeSet<String> = changed_sigs
        .iter()
        .chain(changed_bodies.iter())
        .chain(patch_keys.iter())
        .cloned()
        .collect();
    let reused_defs: Vec<String> = fingerprints
        .defs
        .keys()
        .filter(|k| !rechecked_set.contains(*k))
        .cloned()
        .collect();
    let rechecked_defs: Vec<String> = rechecked_set.into_iter().collect();

    let edit_new_items = (
        input.edit.old_items.start,
        input.edit.old_items.start + input.edit.new_item_count,
    );

    Ok(PatchOutcome {
        new_text: input.new_text,
        new_ast: input.new_ast,
        hir,
        check,
        verified: Some(mir),
        index,
        fingerprints,
        changed_sigs: changed_sigs.into_iter().collect(),
        changed_bodies: changed_bodies.into_iter().collect(),
        rechecked_defs,
        reused_defs,
        mir_reused_functions,
        navigation_reused_functions,
        edit_new_items,
        is_error: false,
        restore_saved_clean: None,
    })
}

fn make_error_outcome(
    input: Box<PatchInput>,
    bad_hir: HirModule,
    bad_check: CheckResult,
    _range: Range<usize>,
) -> PatchOutcome {
    let edit_new_items = (
        input.edit.old_items.start,
        input.edit.old_items.start + input.edit.new_item_count,
    );
    let saved = (
        input.old_text,
        input.hir,
        input.check,
        input.verified,
        input.fingerprints.clone(),
    );
    let mut bad_check_diags = DiagnosticBag::new();
    bad_check_diags.extend(bad_check.diagnostics.as_slice().iter().cloned());
    let empty_check = CheckResult {
        embed_requests: Default::default(),
        pointer_width: bad_check.pointer_width,
        shader_only: HashSet::new(),
        expr_types: HirIdMap::default(),
        call_type_args: HirIdMap::default(),
        call_trait_ids: HirIdMap::default(),
        diagnostics: bad_check_diags,
        gpu_dispatches: Vec::new(),
        coerced_string_literals: None,
        coerced_vec_literals: None,
        inferred_caps: Default::default(),
        transfers: Default::default(),
        try_from_impls: None,
        extern_lends: None,
        opaque_returns: None,
    };
    let mut bad_hir_diags = DiagnosticBag::new();
    bad_hir_diags.extend(bad_hir.diagnostics.as_slice().iter().cloned());
    let empty_hir = HirModule {
        std_module: None,
        edition: input.new_ast.edition,
        source_roots: HashMap::new(),
        source_editions: HashMap::new(),
        constant_scopes: Default::default(),
        has_shader_operations: false,
        has_secrets: false,
        id: ModuleId(input.fid.0),
        attrs: slime_hir::ValidatedAttrs::default(),
        items: Vec::new(),
        defs: Vec::new(),
        symbols: HashMap::new(),
        imports: Vec::new(),
        structs: HashMap::new(),
        enums: HashMap::new(),
        fns: HashMap::new(),
        traits: HashMap::new(),
        impls: Vec::new(),
        capabilities: HashMap::new(),
        type_aliases: HashMap::new(),
        consts: HashMap::new(),
        tests: Vec::new(),
        inherent_methods: HashMap::new(),
        builtin_inherent_methods: HashMap::new(),
        trait_impl_methods: HashMap::new(),
        all_trait_impl_methods: HashMap::new(),
        trait_impls_by_pair: HashMap::new(),
        duplicate_inherent_methods: Vec::new(),
        locals: Vec::new(),
        array_const_params: HashMap::new(),
        array_const_exprs: HashMap::new(),
        const_generic_args: HashMap::new(),
        cond_groups: HashMap::new(),
        target_context: None,
        file_target_contexts: HashMap::new(),
        diagnostics: bad_hir_diags,
    };
    PatchOutcome {
        new_text: input.new_text,
        new_ast: input.new_ast,
        hir: empty_hir,
        check: empty_check,
        verified: None,
        index: input.index,
        fingerprints: input.fingerprints,
        changed_sigs: Vec::new(),
        changed_bodies: Vec::new(),
        rechecked_defs: Vec::new(),
        reused_defs: Vec::new(),
        mir_reused_functions: 0,
        navigation_reused_functions: 0,
        edit_new_items,
        is_error: true,
        restore_saved_clean: Some(saved),
    }
}

fn compute_patch_range(input: &PatchInput) -> Option<Range<usize>> {
    let mut name_to_idx: HashMap<&str, usize> = HashMap::new();
    let mut scanned = 0usize;
    let items = &input.new_ast.items;
    let mut lookup_idx = |name: &str| -> Option<usize> {
        if let Some(&i) = name_to_idx.get(name) {
            return Some(i);
        }
        while scanned < items.len() {
            let i = scanned;
            scanned += 1;
            let item_name = match &items[i].kind {
                ast::ItemKind::Struct(s) => s.name.name.as_str(),
                ast::ItemKind::Enum(e) => e.name.name.as_str(),
                ast::ItemKind::Fn(f) => f.name.name.as_str(),
                _ => continue,
            };
            name_to_idx.insert(item_name, i);
            if item_name == name {
                return Some(i);
            }
        }
        None
    };
    let mut lo = input.edit.old_items.start;
    let mut hi = input.edit.old_items.start + input.edit.new_item_count;
    let mut queue: Vec<String> = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    for item in &items[lo..hi] {
        let key = match &item.kind {
            ast::ItemKind::Struct(s) => format!("struct:{}", s.name.name),
            ast::ItemKind::Enum(e) => format!("enum:{}", e.name.name),
            ast::ItemKind::Fn(f) => format!("fn:{}", f.name.name),
            _ => return None,
        };
        if visited.insert(key.clone()) {
            queue.push(key);
        }
    }
    while let Some(k) = queue.pop() {
        if let Some(deps) = input.index.rev_deps.get(&k) {
            for dep in deps {
                let name = dep
                    .strip_prefix("fn:")
                    .or_else(|| dep.strip_prefix("struct:"))
                    .or_else(|| dep.strip_prefix("enum:"))?;
                let didx = lookup_idx(name)?;
                lo = lo.min(didx);
                hi = hi.max(didx + 1);
                if hi - lo > MAX_PATCH_ITEMS {
                    return None;
                }
                if visited.insert(dep.clone()) {
                    queue.push(dep.clone());
                }
            }
        }
    }
    Some(lo..hi)
}

fn collect_stub_callees(
    hir: &HirModule,
    index: &FileIndex,
    patch_keys: &BTreeSet<String>,
    range: Range<usize>,
) -> Option<Vec<usize>> {
    let mut key_to_item_idx: HashMap<String, usize> = HashMap::new();
    for (idx, item) in hir.items.iter().enumerate() {
        match *item {
            HirItem::Struct(did) => {
                key_to_item_idx.insert(format!("struct:{}", hir.structs[&did].name), idx);
            }
            HirItem::Enum(did) => {
                key_to_item_idx.insert(format!("enum:{}", hir.enums[&did].name), idx);
            }
            HirItem::Fn(did) => {
                let f = &hir.fns[&did];
                key_to_item_idx.insert(fn_key(hir, f), idx);
            }
            _ => {}
        }
    }
    let mut stub_set: BTreeSet<usize> = BTreeSet::new();
    let mut queue: Vec<String> = patch_keys.iter().cloned().collect();
    let mut seen: BTreeSet<String> = patch_keys.clone();
    while let Some(k) = queue.pop() {
        let Some(deps) = index.deps.get(&k) else {
            continue;
        };
        for dep in deps {
            if seen.contains(dep) {
                continue;
            }
            if dep.starts_with("fn:") || dep.starts_with("struct:") || dep.starts_with("enum:") {
                let &idx = key_to_item_idx.get(dep)?;
                if !range.contains(&idx) {
                    stub_set.insert(idx);
                    if stub_set.len() > MAX_STUB_ITEMS {
                        return None;
                    }
                    seen.insert(dep.clone());
                    queue.push(dep.clone());
                }
            }
        }
    }
    Some(stub_set.into_iter().collect())
}

fn has_non_empty_local_range(hir: &HirModule, span: Span) -> bool {
    hir.locals.iter().any(|l| l.span.start >= span.start && l.span.end <= span.end)
}

fn field_hir_bounds(f: &HirField, lo: &mut u32, hi: &mut u32) {
    let lo_c = std::cell::Cell::new(*lo);
    let hi_c = std::cell::Cell::new(*hi);
    let touch_h = |h: &mut HirId| {
        lo_c.set(lo_c.get().min(h.0));
        hi_c.set(hi_c.get().max(h.0 + 1));
    };
    let mut field_clone = f.clone();
    shift_hir_field(&mut field_clone, &|_| {}, &touch_h, &|_| {}, &|_| {});
    *lo = lo_c.get();
    *hi = hi_c.get();
}

fn struct_hir_bounds(s: &HirStruct) -> (u32, u32) {
    let mut lo = u32::MAX;
    let mut hi = 0u32;
    for f in &s.fields {
        field_hir_bounds(f, &mut lo, &mut hi);
    }
    (lo, hi)
}

fn enum_hir_bounds(e: &HirEnum) -> (u32, u32) {
    let mut lo = u32::MAX;
    let mut hi = 0u32;
    for v in &e.variants {
        match &v.kind {
            HirVariantKind::Unit => {}
            HirVariantKind::Tuple(ts) => {
                for t in ts {
                    touch_type_id(t, &mut lo, &mut hi);
                }
            }
            HirVariantKind::Struct(fs) => {
                for f in fs {
                    field_hir_bounds(f, &mut lo, &mut hi);
                }
            }
        }
    }
    (lo, hi)
}

fn touch_type_id(ty: &HirType, lo: &mut u32, hi: &mut u32) {
    *lo = (*lo).min(ty.id.0);
    *hi = (*hi).max(ty.id.0 + 1);
    match &ty.kind {
        HirTypeKind::Named { args, .. } => {
            for a in args {
                touch_type_id(a, lo, hi);
            }
        }
        HirTypeKind::Tuple(ts) => {
            for t in ts {
                touch_type_id(t, lo, hi);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => touch_type_id(elem, lo, hi),
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                touch_type_id(p, lo, hi);
            }
            touch_type_id(ret, lo, hi);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

fn coalesce_ranges(mut ranges: Vec<Range<u32>>) -> Vec<Range<u32>> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<u32>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = out.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        out.push(r);
    }
    out
}

fn shift_hir_spans(hir: &mut HirModule, edit_old_end: u32, byte_delta: i64) {
    let shift_sp = |sp: &mut Span| {
        if sp.start >= edit_old_end {
            sp.start = (i64::from(sp.start) + byte_delta) as u32;
            sp.end = (i64::from(sp.end) + byte_delta) as u32;
        }
    };
    let noop_def = |_: &mut DefId| {};
    let noop_hid = |_: &mut HirId| {};
    let noop_lid = |_: &mut LocalId| {};
    for info in &mut hir.defs {
        if !info.name.is_empty() {
            shift_sp(&mut info.span);
        }
    }
    for li in &mut hir.locals {
        shift_sp(&mut li.span);
    }
    for f in hir.fns.values_mut() {
        if f.span.start >= edit_old_end {
            shift_hir_fn(f, &noop_def, &noop_hid, &noop_lid, &shift_sp);
        }
    }
    for s in hir.structs.values_mut() {
        if s.span.start >= edit_old_end {
            shift_sp(&mut s.span);
            for field in &mut s.fields {
                shift_hir_field(field, &noop_def, &noop_hid, &noop_lid, &shift_sp);
            }
        }
    }
    for e in hir.enums.values_mut() {
        if e.span.start >= edit_old_end {
            shift_sp(&mut e.span);
            for v in &mut e.variants {
                shift_sp(&mut v.span);
                match &mut v.kind {
                    HirVariantKind::Unit => {}
                    HirVariantKind::Tuple(ts) => {
                        for t in ts {
                            shift_hir_type(t, &noop_def, &noop_hid, &shift_sp);
                        }
                    }
                    HirVariantKind::Struct(fs) => {
                        for f in fs {
                            shift_hir_field(f, &noop_def, &noop_hid, &noop_lid, &shift_sp);
                        }
                    }
                }
            }
        }
    }
}

fn shift_hir_fn(
    f: &mut HirFn,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_def(&mut f.def_id);
    if let Some(o) = f.owner.as_mut() {
        shift_def(o);
    }
    if let Some(t) = f.trait_id.as_mut() {
        shift_def(t);
    }
    shift_sp(&mut f.span);
    let mut ns = HirId(f.node_ids.start);
    let mut ne = HirId(f.node_ids.end);
    shift_hid(&mut ns);
    shift_hid(&mut ne);
    f.node_ids = ns.0..ne.0;
    let mut ls = LocalId(f.local_ids.start);
    let mut le = LocalId(f.local_ids.end);
    shift_lid(&mut ls);
    shift_lid(&mut le);
    f.local_ids = ls.0..le.0;
    for p in &mut f.params {
        shift_lid(&mut p.local);
        shift_sp(&mut p.span);
        if let Some(ty) = p.ty.as_mut() {
            shift_hir_type(ty, shift_def, shift_hid, shift_sp);
        }
        if let Some(r) = p.refinement.as_mut() {
            shift_hir_expr(r, shift_def, shift_hid, shift_lid, shift_sp);
        }
        if let Some(d) = p.default.as_mut() {
            shift_hir_expr(d, shift_def, shift_hid, shift_lid, shift_sp);
        }
    }
    if let Some(rt) = f.ret.as_mut() {
        shift_hir_type(rt, shift_def, shift_hid, shift_sp);
    }
    if let Some(body) = f.body.as_mut() {
        shift_hir_block(body, shift_def, shift_hid, shift_lid, shift_sp);
    }
}

fn shift_hir_field(
    field: &mut HirField,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_sp(&mut field.span);
    shift_hir_type(&mut field.ty, shift_def, shift_hid, shift_sp);
    if let Some(r) = field.refinement.as_mut() {
        shift_hir_expr(r, shift_def, shift_hid, shift_lid, shift_sp);
    }
    if let Some(d) = field.default.as_mut() {
        shift_hir_expr(d, shift_def, shift_hid, shift_lid, shift_sp);
    }
}

fn shift_res(res: &mut Resolution, shift_def: &impl Fn(&mut DefId), shift_lid: &impl Fn(&mut LocalId)) {
    match res {
        Resolution::Def(d) | Resolution::Variant(d, _) => shift_def(d),
        Resolution::SelfType(Some(d)) => shift_def(d),
        Resolution::Local(l) => shift_lid(l),
        Resolution::SelfType(None)
        | Resolution::TypeParam(..)
        | Resolution::Builtin(_)
        | Resolution::Error => {}
    }
}

fn shift_hir_type(
    ty: &mut HirType,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_hid(&mut ty.id);
    shift_sp(&mut ty.span);
    match &mut ty.kind {
        HirTypeKind::Named { res, args, .. } => {
            shift_res(res, shift_def, &|_| {});
            for a in args {
                shift_hir_type(a, shift_def, shift_hid, shift_sp);
            }
        }
        HirTypeKind::Tuple(ts) => {
            for t in ts {
                shift_hir_type(t, shift_def, shift_hid, shift_sp);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => {
            shift_hir_type(elem, shift_def, shift_hid, shift_sp);
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                shift_hir_type(p, shift_def, shift_hid, shift_sp);
            }
            shift_hir_type(ret, shift_def, shift_hid, shift_sp);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

fn shift_hir_block(
    b: &mut HirBlock,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_hid(&mut b.id);
    shift_sp(&mut b.span);
    for s in &mut b.stmts {
        shift_hir_stmt(s, shift_def, shift_hid, shift_lid, shift_sp);
    }
    if let Some(t) = b.tail.as_mut() {
        shift_hir_expr(t, shift_def, shift_hid, shift_lid, shift_sp);
    }
}

fn shift_hir_stmt(
    s: &mut HirStmt,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_hid(&mut s.id);
    shift_sp(&mut s.span);
    match &mut s.kind {
        HirStmtKind::Let {
            pattern,
            ty,
            init,
            else_branch,
            ..
        } => {
            shift_hir_pat(pattern, shift_def, shift_hid, shift_lid, shift_sp);
            if let Some(t) = ty.as_mut() {
                shift_hir_type(t, shift_def, shift_hid, shift_sp);
            }
            shift_hir_expr(init, shift_def, shift_hid, shift_lid, shift_sp);
            if let Some(e) = else_branch.as_mut() {
                shift_hir_block(e, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirStmtKind::Assign { target, value, .. } => {
            shift_hir_expr(target, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_expr(value, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => {
            shift_hir_expr(expr, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirStmtKind::WorkgroupVar { local, ty, .. } => {
            shift_lid(local);
            shift_hir_type(ty, shift_def, shift_hid, shift_sp);
        }
        HirStmtKind::Item => {}
    }
}

fn shift_hir_expr(
    e: &mut HirExpr,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_hid(&mut e.id);
    shift_sp(&mut e.span);
    match &mut e.kind {
        HirExprKind::Literal(_) | HirExprKind::Continue { .. } | HirExprKind::Error => {}
        HirExprKind::Yield(v) => {
            shift_hir_expr(v, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::Path { res, .. } => shift_res(res, shift_def, shift_lid),
        HirExprKind::EnumShorthand { args, .. } => {
            if let Some(list) = args.as_mut() {
                for a in list {
                    shift_sp(&mut a.span);
                    shift_hir_expr(&mut a.value, shift_def, shift_hid, shift_lid, shift_sp);
                }
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for x in es {
                shift_hir_expr(x, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            shift_hir_expr(value, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_expr(count, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::MapLit(pairs) => {
            for (k, v) in pairs {
                shift_hir_expr(k, shift_def, shift_hid, shift_lid, shift_sp);
                shift_hir_expr(v, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::StructLit { res, fields, rest, .. } => {
            shift_res(res, shift_def, shift_lid);
            for (_, v, sp) in fields {
                shift_sp(sp);
                shift_hir_expr(v, shift_def, shift_hid, shift_lid, shift_sp);
            }
            if let Some(r) = rest.as_mut() {
                shift_hir_expr(r, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Unary { expr, .. } | HirExprKind::Try(expr) => {
            shift_hir_expr(expr, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            shift_hir_expr(lhs, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_expr(rhs, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start.as_mut() {
                shift_hir_expr(s, shift_def, shift_hid, shift_lid, shift_sp);
            }
            if let Some(en) = end.as_mut() {
                shift_hir_expr(en, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Field { base, field_span, .. } => {
            shift_hir_expr(base, shift_def, shift_hid, shift_lid, shift_sp);
            shift_sp(field_span);
        }
        HirExprKind::MethodCall {
            base,
            method_span,
            type_args,
            args,
            ..
        } => {
            shift_hir_expr(base, shift_def, shift_hid, shift_lid, shift_sp);
            shift_sp(method_span);
            for t in type_args {
                shift_hir_type(t, shift_def, shift_hid, shift_sp);
            }
            for a in args {
                shift_sp(&mut a.span);
                shift_hir_expr(&mut a.value, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::TypeApply { expr, type_args } => {
            shift_hir_expr(expr, shift_def, shift_hid, shift_lid, shift_sp);
            for t in type_args {
                shift_hir_type(t, shift_def, shift_hid, shift_sp);
            }
        }
        HirExprKind::Call {
            callee,
            type_args,
            args,
        } => {
            shift_hir_expr(callee, shift_def, shift_hid, shift_lid, shift_sp);
            for t in type_args {
                shift_hir_type(t, shift_def, shift_hid, shift_sp);
            }
            for a in args {
                shift_sp(&mut a.span);
                shift_hir_expr(&mut a.value, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            shift_hir_block(b, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            shift_hir_expr(cond, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_block(then_branch, shift_def, shift_hid, shift_lid, shift_sp);
            if let Some(el) = else_branch.as_mut() {
                shift_hir_expr(el, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            shift_hir_expr(scrutinee, shift_def, shift_hid, shift_lid, shift_sp);
            for arm in arms {
                shift_sp(&mut arm.span);
                shift_hir_pat(&mut arm.pattern, shift_def, shift_hid, shift_lid, shift_sp);
                if let Some(g) = arm.guard.as_mut() {
                    shift_hir_expr(g, shift_def, shift_hid, shift_lid, shift_sp);
                }
                shift_hir_expr(&mut arm.body, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::For {
            binders,
            iter,
            body,
            ..
        } => {
            for (_, p) in binders {
                shift_hir_pat(p, shift_def, shift_hid, shift_lid, shift_sp);
            }
            shift_hir_expr(iter, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_block(body, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::While { cond, body, .. } => {
            shift_hir_expr(cond, shift_def, shift_hid, shift_lid, shift_sp);
            shift_hir_block(body, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::Break { value: v, .. } | HirExprKind::Return(v) => {
            if let Some(x) = v.as_mut() {
                shift_hir_expr(x, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Assert { cond, message } => {
            shift_hir_expr(cond, shift_def, shift_hid, shift_lid, shift_sp);
            if let Some(m) = message.as_mut() {
                shift_hir_expr(m, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirExprKind::Closure { params, ret, body } => {
            for (_, p, ty) in params {
                shift_hir_pat(p, shift_def, shift_hid, shift_lid, shift_sp);
                if let Some(t) = ty.as_mut() {
                    shift_hir_type(t, shift_def, shift_hid, shift_sp);
                }
            }
            if let Some(rt) = ret.as_mut() {
                shift_hir_type(rt, shift_def, shift_hid, shift_sp);
            }
            shift_hir_expr(body, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                shift_hir_expr(p, shift_def, shift_hid, shift_lid, shift_sp);
            }
            shift_hir_block(body, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::FieldProject {
            base,
            field_local,
            field_span,
            ..
        } => {
            shift_hir_expr(base, shift_def, shift_hid, shift_lid, shift_sp);
            shift_lid(field_local);
            shift_sp(field_span);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr, span, .. } = p {
                    shift_hir_expr(expr, shift_def, shift_hid, shift_lid, shift_sp);
                    shift_sp(span);
                }
            }
        }
        HirExprKind::ComptimeFor {
            binder,
            target,
            body,
            ..
        } => {
            shift_lid(binder);
            shift_hir_type(target, shift_def, shift_hid, shift_sp);
            shift_hir_block(body, shift_def, shift_hid, shift_lid, shift_sp);
        }
        HirExprKind::When {
            cond_span,
            then_branch,
            else_branch,
            ..
        } => {
            shift_sp(cond_span);
            shift_hir_block(then_branch, shift_def, shift_hid, shift_lid, shift_sp);
            if let Some(other) = else_branch {
                shift_hir_expr(other, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
    }
}

fn shift_hir_pat(
    p: &mut HirPattern,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_hid(&mut p.id);
    shift_sp(&mut p.span);
    match &mut p.kind {
        HirPatternKind::Wildcard | HirPatternKind::Literal { .. } | HirPatternKind::Error => {}
        HirPatternKind::Binding {
            local, subpattern, ..
        } => {
            shift_lid(local);
            if let Some(sp) = subpattern.as_mut() {
                shift_hir_pat(sp, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirPatternKind::Range { start, end, .. } => {
            if let Some(s) = start.as_mut() {
                shift_hir_pat(s, shift_def, shift_hid, shift_lid, shift_sp);
            }
            if let Some(e) = end.as_mut() {
                shift_hir_pat(e, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirPatternKind::Path(res, _) => shift_res(res, shift_def, shift_lid),
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            HirEnumPatPayload::Unit => {}
            HirEnumPatPayload::Tuple(ps) => {
                for x in ps {
                    shift_hir_pat(x, shift_def, shift_hid, shift_lid, shift_sp);
                }
            }
            HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    shift_struct_pat_field(f, shift_def, shift_hid, shift_lid, shift_sp);
                }
            }
        },
        HirPatternKind::TupleStruct { res, fields, .. } => {
            shift_res(res, shift_def, shift_lid);
            for x in fields {
                shift_hir_pat(x, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirPatternKind::Struct { res, fields, .. } => {
            shift_res(res, shift_def, shift_lid);
            for f in fields {
                shift_struct_pat_field(f, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for x in ps {
                shift_hir_pat(x, shift_def, shift_hid, shift_lid, shift_sp);
            }
        }
    }
}

fn shift_struct_pat_field(
    f: &mut HirStructPatField,
    shift_def: &impl Fn(&mut DefId),
    shift_hid: &impl Fn(&mut HirId),
    shift_lid: &impl Fn(&mut LocalId),
    shift_sp: &impl Fn(&mut Span),
) {
    shift_sp(&mut f.span);
    if let Some(b) = f.shorthand_local.as_mut() {
        shift_lid(b);
    }
    if let Some(p) = f.pattern.as_mut() {
        shift_hir_pat(p, shift_def, shift_hid, shift_lid, shift_sp);
    }
}

fn remap_hir_struct(
    s: &mut HirStruct,
    def_map: &HashMap<DefId, DefId>,
    hir_off: u32,
    local_off: u32,
) {
    let map_def = |d: &mut DefId| {
        if let Some(&nd) = def_map.get(d) {
            *d = nd;
        }
    };
    let map_hid = |h: &mut HirId| h.0 += hir_off;
    let map_lid = |l: &mut LocalId| l.0 += local_off;
    map_def(&mut s.def_id);
    for f in &mut s.fields {
        shift_hir_field(f, &map_def, &map_hid, &map_lid, &|_| {});
    }
}

fn remap_hir_enum(
    e: &mut HirEnum,
    def_map: &HashMap<DefId, DefId>,
    hir_off: u32,
    local_off: u32,
) {
    let map_def = |d: &mut DefId| {
        if let Some(&nd) = def_map.get(d) {
            *d = nd;
        }
    };
    let map_hid = |h: &mut HirId| h.0 += hir_off;
    let map_lid = |l: &mut LocalId| l.0 += local_off;
    map_def(&mut e.def_id);
    for v in &mut e.variants {
        map_def(&mut v.def_id);
        match &mut v.kind {
            HirVariantKind::Unit => {}
            HirVariantKind::Tuple(ts) => {
                for t in ts {
                    shift_hir_type(t, &map_def, &map_hid, &|_| {});
                }
            }
            HirVariantKind::Struct(fs) => {
                for f in fs {
                    shift_hir_field(f, &map_def, &map_hid, &map_lid, &|_| {});
                }
            }
        }
    }
}

fn remap_hir_fn(
    f: &mut HirFn,
    def_map: &HashMap<DefId, DefId>,
    hir_off: u32,
    local_off: u32,
) {
    let map_def = |d: &mut DefId| {
        if let Some(&nd) = def_map.get(d) {
            *d = nd;
        }
    };
    let map_hid = |h: &mut HirId| h.0 += hir_off;
    let map_lid = |l: &mut LocalId| l.0 += local_off;
    shift_hir_fn(f, &map_def, &map_hid, &map_lid, &|_| {});
}

fn remap_ty(ty: Ty, def_map: &HashMap<DefId, DefId>) -> Ty {
    match ty {
        Ty::Named(d, args) => {
            let nd = def_map.get(&d).copied().unwrap_or(d);
            Ty::Named(
                nd,
                args.into_iter().map(|a| remap_ty(a, def_map)).collect(),
            )
        }
        Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(|t| remap_ty(t, def_map)).collect()),
        Ty::Array(elem, n) => Ty::Array(Box::new(remap_ty(*elem, def_map)), n),
        Ty::Slice(elem) => Ty::Slice(Box::new(remap_ty(*elem, def_map))),
        Ty::Range(elem) => Ty::Range(Box::new(remap_ty(*elem, def_map))),
        Ty::Option(elem) => Ty::Option(Box::new(remap_ty(*elem, def_map))),
        Ty::Result(ok, err) => Ty::Result(
            Box::new(remap_ty(*ok, def_map)),
            Box::new(remap_ty(*err, def_map)),
        ),
        Ty::VecList(elem) => Ty::VecList(Box::new(remap_ty(*elem, def_map))),
        Ty::Table(elem) => Ty::Table(Box::new(remap_ty(*elem, def_map))),
        Ty::Columns(elem) => Ty::Columns(Box::new(remap_ty(*elem, def_map))),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: Box::new(remap_ty(*elem, def_map)),
            fields,
        },
        Ty::Id(elem) => Ty::Id(Box::new(remap_ty(*elem, def_map))),
        Ty::Tape(elem) => Ty::Tape(Box::new(remap_ty(*elem, def_map))),
        Ty::Run(w, i) => Ty::Run(
            Box::new(remap_ty(*w, def_map)),
            Box::new(remap_ty(*i, def_map)),
        ),
        Ty::Map(k, v) => Ty::Map(
            Box::new(remap_ty(*k, def_map)),
            Box::new(remap_ty(*v, def_map)),
        ),
        Ty::Set(elem) => Ty::Set(Box::new(remap_ty(*elem, def_map))),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params
                .into_iter()
                .map(|(m, t)| (m, remap_ty(t, def_map)))
                .collect(),
            ret: Box::new(remap_ty(*ret, def_map)),
            needs,
        },
        other => other,
    }
}

fn remap_mir_type(
    ty: &mut MirType,
    struct_map: &HashMap<StructId, StructId>,
    enum_map: &HashMap<EnumId, EnumId>,
) {
    match ty {
        MirType::Struct(id) => {
            if let Some(&mapped) = struct_map.get(id) {
                *id = mapped;
            }
        }
        MirType::Enum(id) => {
            if let Some(&mapped) = enum_map.get(id) {
                *id = mapped;
            }
        }
        MirType::Array(elem, _)
        | MirType::Slice { elem, .. }
        | MirType::Ref { inner: elem, .. } => remap_mir_type(elem, struct_map, enum_map),
        MirType::Tuple(ts) => {
            for t in ts {
                remap_mir_type(t, struct_map, enum_map);
            }
        }
        _ => {}
    }
}

fn type_references(
    ty: &MirType,
    structs: &HashSet<StructId>,
    enums: &HashSet<EnumId>,
) -> bool {
    if structs.is_empty() && enums.is_empty() {
        return false;
    }
    match ty {
        MirType::Struct(id) => structs.contains(id),
        MirType::Enum(id) => enums.contains(id),
        MirType::Array(elem, _)
        | MirType::Slice { elem, .. }
        | MirType::Ref { inner: elem, .. } => type_references(elem, structs, enums),
        MirType::Tuple(ts) => ts.iter().any(|t| type_references(t, structs, enums)),
        _ => false,
    }
}

fn func_references_types(
    f: &slime_mir::Function,
    structs: &HashSet<StructId>,
    enums: &HashSet<EnumId>,
) -> bool {
    if structs.is_empty() && enums.is_empty() {
        return false;
    }
    type_references(&f.ret_ty, structs, enums)
        || f.locals.iter().any(|l| type_references(&l.ty, structs, enums))
}

fn remap_mir_function(
    f: &mut slime_mir::Function,
    struct_map: &HashMap<StructId, StructId>,
    enum_map: &HashMap<EnumId, EnumId>,
    func_map: &HashMap<FuncId, FuncId>,
) -> Option<()> {
    remap_mir_type(&mut f.ret_ty, struct_map, enum_map);
    for l in &mut f.locals {
        remap_mir_type(&mut l.ty, struct_map, enum_map);
    }
    for block in &mut f.blocks {
        for stmt in &mut block.stmts {
            if let slime_mir::Statement::Assign {
                rvalue: slime_mir::Rvalue::Aggregate { kind, .. },
                ..
            } = stmt
            {
                match kind {
                    slime_mir::AggregateKind::Struct(sid) => {
                        if let Some(&m) = struct_map.get(sid) {
                            *sid = m;
                        }
                    }
                    slime_mir::AggregateKind::Enum { enum_id, .. } => {
                        if let Some(&m) = enum_map.get(enum_id) {
                            *enum_id = m;
                        }
                    }
                    slime_mir::AggregateKind::Array(ty) => {
                        remap_mir_type(ty, struct_map, enum_map);
                    }
                    slime_mir::AggregateKind::Tuple
                    | slime_mir::AggregateKind::Vec2
                    | slime_mir::AggregateKind::Vec3
                    | slime_mir::AggregateKind::Vec4
                    | slime_mir::AggregateKind::Mat4 => {}
                }
            }
        }
    }
    let id = f.id;
    f.remap_function_ids(id, func_map)
}

fn shift_mir_function_spans(f: &mut slime_mir::Function, edit_old_end: u32, byte_delta: i64) {
    let sp = |s: &mut MirSpan| {
        if !s.is_synthetic() && s.start >= edit_old_end {
            s.start = (i64::from(s.start) + byte_delta) as u32;
            s.end = (i64::from(s.end) + byte_delta) as u32;
        }
    };
    sp(&mut f.span);
    for sc in &mut f.lexical_scopes {
        sp(sc);
    }
    for l in &mut f.locals {
        sp(&mut l.span);
    }
    for block in &mut f.blocks {
        for stmt in &mut block.stmts {
            sp(stmt_span_mut(stmt));
        }
        if let Some(t_sp) = term_span_mut(&mut block.terminator) {
            sp(t_sp);
        }
    }
}

fn stmt_span_mut(s: &mut slime_mir::Statement) -> &mut MirSpan {
    use slime_mir::Statement::*;
    match s {
        Assign { span, .. }
        | WriteGlobal { span, .. }
        | Drop { span, .. }
        | StorageLive { span, .. }
        | StorageDead { span, .. }
        | Assert { span, .. }
        | Print { span, .. }
        | CapabilityCall { span, .. }
        | Swap { span, .. }
        | TableReserve { span, .. }
        | TableSet { span, .. }
        | TableRemove { span, .. }
        | TableSwapRemove { span, .. }
        | TableTake { span, .. }
        | TableSetAt { span, .. }
        | TableRetainMut { span, .. }
        | TablePairMut { span, .. }
        | TableForEachPairMut { span, .. }
        | ColumnsReserve { span, .. }
        | ColumnsPush { span, .. }
        | ColumnsPop { span, .. }
        | ColumnsClear { span, .. }
        | ColumnsRemove { span, .. }
        | ColumnsSwapRemove { span, .. }
        | ColumnsSetAt { span, .. }
        | ColumnsRetainMut { span, .. }
        | ColumnsWithAt { span, .. }
        | Nop { span } => span,
    }
}

fn term_span_mut(t: &mut slime_mir::Terminator) -> Option<&mut MirSpan> {
    use slime_mir::Terminator::*;
    match t {
        Goto(_) => None,
        Branch { span, .. }
        | SwitchInt { span, .. }
        | Call { span, .. }
        | Return { span, .. }
        | Trap { span, .. }
        | Unreachable { span } => Some(span),
    }
}
