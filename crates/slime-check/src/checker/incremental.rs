//! Incremental checking APIs, call tracking, and nominal type remapping.
use super::*;

/// Resolved calls in checking order. An address-taken function cannot use
/// direct calls alone to account for all consumers of a signature change.
#[derive(Default)]
pub struct DirectCalls {
    pub(crate) sites: HashMap<DefId, DirectSites>,
    pub(crate) escaped: HashSet<DefId>,
}

/// Sites in checking order, with source names kept separately from link names.
#[derive(Default)]
pub struct DirectSites {
    /// Spans can move after a body edit without changing the binding.
    pub spans: Vec<Span>,
    // A run of calls to the same import only needs one spelling.
    names: Vec<(usize, String)>,
}

impl DirectSites {
    pub(crate) fn push(&mut self, span: Span, spelling: &str, canonical: &str) {
        let last = self.names.last().map_or(canonical, |(_, name)| name.as_str());
        if spelling != last {
            self.names.push((self.spans.len(), spelling.to_owned()));
        }
        self.spans.push(span);
    }

    /// Return the name as written at a particular call, including aliases.
    pub fn spelling<'a>(&'a self, index: usize, canonical: &'a str) -> &'a str {
        let end = self.names.partition_point(|(first, _)| *first <= index);
        self.names[..end].last().map_or(canonical, |(_, name)| name.as_str())
    }
}

impl DirectCalls {
    /// Consume the verified call sites, excluding any first-class uses.
    pub fn into_sites(self) -> impl Iterator<Item = (DefId, Vec<Span>)> {
        self.into_named_sites().map(|(id, sites)| (id, sites.spans))
    }

    /// Retain source spellings when reproducing diagnostics after an edit.
    pub fn into_named_sites(self) -> impl Iterator<Item = (DefId, DirectSites)> {
        self.sites.into_iter().filter(move |(id, _)| !self.escaped.contains(id))
    }
}

/// Check normally, optionally retaining the call index for a resident client.
pub fn check_module_tracking_calls(
    hir: &HirModule,
    pointer_width: PointerWidth,
    edition: Edition,
    embed_root: Option<std::path::PathBuf>,
    is_trusted: bool,
    calls: Option<&mut DirectCalls>,
) -> CheckResult {
    let mut checker = Checker::new(hir, pointer_width);
    if calls.is_some() {
        checker.calls = Some(Box::default());
    }
    checker.edition = edition;
    checker.embed_root = embed_root;
    checker.is_trusted = hir.attrs.is_trusted || is_trusted;
    checker.collect_signatures();
    checker.validate_type_contracts();
    checker.check_all_items(&HashSet::new());
    checker.check_gpu_print_reachability();
    checker.check_entry_point_cap_reachability();
    checker.check_default_cycles();
    if let (Some(out), Some(index)) = (calls, checker.calls.take()) {
        *out = *index;
    }
    let mut result = checker.finish();
    crate::secret::check_module_secrets(hir, &mut result);
    result
}

/// Rechecks a module using previously verified function and test bodies.
///
/// The caller must prove the supplied IDs still denote the same definitions, their
/// bodies and dependencies are unchanged, and resolution and target layout agree.
/// The old and new ranges are taken from the respective lowered modules. Restore
/// zonked values only after solving this revision's fresh inference variables.
pub fn check_module_incremental(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
) -> CheckResult {
    check_module_incremental_inner(hir, previous, reusable, None)
        .expect("stable definition IDs need no rekeying")
}

/// Recheck changed bodies after declaration-order IDs changed. Every named
/// type in retained results must map to a current definition; callers must
/// perform a full check if any old nominal identity has no unique successor.
pub fn try_check_module_incremental_rekeyed(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: &HashMap<DefId, DefId>,
) -> Option<CheckResult> {
    check_module_incremental_inner(hir, previous, reusable, Some(def_remap))
}

/// Outcome of [`try_check_module_incremental_owned`], preserving `previous`
/// untouched when errors occur or nominal remapping falls back.
pub enum OwnedCheckOutcome {
    /// Error-free check with untouched tables moved directly out of `previous`.
    Clean(CheckResult),
    /// Check emitted diagnostics; `previous` is returned unmodified for recovery.
    WithErrors {
        /// Complete check result for the current revision.
        current: CheckResult,
        /// Unmodified clean check result from the prior revision.
        previous: Box<CheckResult>,
    },
    /// Nominal remapping failed; run a full check while keeping `previous`.
    Fallback(CheckResult),
}

/// Cached per-function signatures for fast `same_bindings` incremental checking
/// on pure function/test modules.
pub struct CheckSigCache {
    fn_sigs: HashMap<DefId, SharedSignature>,
    has_defaults: bool,
    has_linear: bool,
    pointer_width: PointerWidth,
}

/// Builds a [`CheckSigCache`] from a clean module for subsequent incremental edits.
pub fn build_sig_cache(hir: &HirModule, pointer_width: PointerWidth) -> CheckSigCache {
    let mut checker = Checker::new(hir, pointer_width);
    let has_defaults = checker.collect_signatures();
    let has_linear = checker.module_has_linear;
    CheckSigCache {
        fn_sigs: checker.fn_sigs,
        has_defaults,
        has_linear,
        pointer_width,
    }
}

/// Fast owned check for `same_bindings` pure fn/test modules: reuses cached
/// `FnSigInfo`s, checks only `rechecked_ids`, and removes `old_rechecked_ranges`
/// directly from `previous.expr_types` when `hir_delta == 0`.
#[allow(clippy::too_many_arguments)]
pub fn check_module_same_bindings_owned(
    hir: &HirModule,
    mut previous: CheckResult,
    sig_cache: &mut CheckSigCache,
    changed_defs: &[DefId],
    rechecked_ids: &[DefId],
    changed_sigs: bool,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    old_rechecked_ranges: &[(u32, u32)],
    hir_delta: i64,
) -> OwnedCheckOutcome {
    if sig_cache.pointer_width != previous.pointer_width
        || sig_cache.fn_sigs.len() != hir.fns.len()
        || sig_cache.has_linear
        || !hir.consts.is_empty()
        || !hir.traits.is_empty()
        || !hir.impls.is_empty()
        || !hir.trait_impls_by_pair.is_empty()
        || !hir.duplicate_inherent_methods.is_empty()
        || !hir.cond_groups.is_empty()
        || hir.defs.iter().any(|d| d.attrs.when_cond.is_some())
    {
        return OwnedCheckOutcome::Fallback(previous);
    }

    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.fn_sigs = std::mem::take(&mut sig_cache.fn_sigs);
    let mut new_default = false;
    if changed_sigs {
        for &def_id in changed_defs {
            if let Some(f) = hir.fns.get(&def_id) {
                if checker.collect_fn_signature(def_id, f) {
                    new_default = true;
                }
            }
        }
    }
    for &def_id in rechecked_ids {
        if let (Some(f), Some(sig)) = (hir.fns.get(&def_id), checker.fn_sigs.get(&def_id)) {
            for (p, (_, _, ty, _, _)) in f.params.iter().zip(&sig.params) {
                checker.local_types.insert(p.local, ty.clone());
            }
        }
    }

    checker.shader_only = gpu_resources::validate(checker.hir, &mut checker.diagnostics);
    // Match `check_all_items`: check functions in ascending `DefId` order, then
    // tests in module order, regardless of caller-supplied `rechecked_ids` order.
    let sorted_rechecked;
    let ordered_rechecked: &[DefId] = if rechecked_ids.windows(2).all(|w| w[0] <= w[1]) {
        rechecked_ids
    } else {
        let mut ids = rechecked_ids.to_vec();
        ids.sort_unstable();
        sorted_rechecked = ids;
        &sorted_rechecked
    };
    let mut rechecked_tests = Vec::new();
    for &def_id in ordered_rechecked {
        if let Some(f) = hir.fns.get(&def_id) {
            checker.check_fn(f);
        } else if let Some(idx) = hir.tests.iter().position(|t| t.def_id == def_id) {
            rechecked_tests.push(idx);
        }
    }
    if rechecked_tests.len() > 1 {
        rechecked_tests.sort_unstable();
    }
    for idx in rechecked_tests {
        checker.check_test_item(&hir.tests[idx]);
    }
    if sig_cache.has_defaults || new_default {
        checker.check_default_cycles();
    }
    checker.reuse_transfers(&previous, |id| ordered_rechecked.binary_search(&id).is_err(), None)
        .expect("stable definition identities");
    let fn_sigs = std::mem::take(&mut checker.fn_sigs);
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(&previous));
    if result.diagnostics.has_errors() {
        let ranges = merge_reusable_ranges(reusable);
        let destination = |id: HirId| map_merged_range(&ranges, id);
        if !changed_sigs {
            sig_cache.fn_sigs = fn_sigs;
        }
        result.expr_types.reserve(previous.expr_types.len());
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = destination(id) {
                result.expr_types.insert(dst, ty.clone());
            }
        }
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = destination(id) {
                result.call_type_args.insert(dst, args.clone());
            }
        }
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = destination(id) {
                result.call_trait_ids.insert(dst, tid);
            }
        }
        let reused_set: HashSet<DefId> = reusable.iter().map(|entry| entry.0).collect();
        if merge_borrowed_hir_facts(&mut result, &previous, &destination, None).is_none()
            || extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None).is_none()
        {
            return OwnedCheckOutcome::Fallback(previous);
        }
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::WithErrors {
            current: result,
            previous: Box::new(previous),
        };
    }
    sig_cache.fn_sigs = fn_sigs;
    if new_default {
        sig_cache.has_defaults = true;
    }

    let direct_count: u32 = old_rechecked_ranges
        .iter()
        .map(|&(s, e)| e.saturating_sub(s))
        .sum();
    if !old_rechecked_ranges.is_empty() && hir_delta == 0 && direct_count <= 512 {
        for &(s, e) in old_rechecked_ranges {
            for id in s..e {
                let hid = HirId(id);
                previous.expr_types.remove(&hid);
                previous.call_type_args.remove(&hid);
                previous.call_trait_ids.remove(&hid);
            }
        }
        remove_hir_facts_in_ranges(&mut previous, old_rechecked_ranges);
        let identity = |id: HirId| Some(id);
        merge_owned_hir_facts(&mut result, &mut previous, &identity, None)
            .expect("same-bindings fast path has stable HIR IDs");
        let reused_set: HashSet<DefId> = reusable.iter().map(|entry| entry.0).collect();
        extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None);
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        if !changed_sigs && !previous.diagnostics.is_empty() {
            // Preserve untouched diagnostics (e.g. unresolved cross-package imports
            // in unedited functions) when the caller confirmed no prior diagnostic
            // overlaps the rechecked edit span.
            result.diagnostics = previous.diagnostics;
        }
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::Clean(result);
    }

    let ranges = merge_reusable_ranges(reusable);
    let reused_set: HashSet<DefId> = reusable.iter().map(|entry| entry.0).collect();
    let all_identity = reusable.iter().all(|(_, old, new)| old == new);
    if all_identity {
        let in_reusable = |id: HirId| map_merged_range(&ranges, id).is_some();
        merge_owned_hir_facts(&mut result, &mut previous, &|id| map_merged_range(&ranges, id), None)
            .expect("identity ranges need no nominal remap");
        extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None);
        previous.expr_types.retain(|id, _| in_reusable(*id));
        previous.call_type_args.retain(|id, _| in_reusable(*id));
        previous.call_trait_ids.retain(|id, _| in_reusable(*id));
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::Clean(result);
    }
    let destination = |id: HirId| map_merged_range(&ranges, id);
    merge_owned_hir_facts(&mut result, &mut previous, &destination, None)
        .expect("merged ranges need no nominal remap");
    extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None);
    result.expr_types.reserve(previous.expr_types.len());
    for (id, ty) in previous.expr_types {
        if let Some(dst) = destination(id) {
            result.expr_types.insert(dst, ty);
        }
    }
    for (id, args) in previous.call_type_args {
        if let Some(dst) = destination(id) {
            result.call_type_args.insert(dst, args);
        }
    }
    for (id, tid) in previous.call_trait_ids {
        if let Some(dst) = destination(id) {
            result.call_trait_ids.insert(dst, tid);
        }
    }
    crate::secret::check_module_secrets(hir, &mut result);
    OwnedCheckOutcome::Clean(result)
}

/// Owned variant of incremental checking that moves untouched `expr_types` and
/// `call_type_args` entries out of `previous` without cloning unchanged types
/// on error-free revisions.
pub fn try_check_module_incremental_owned(
    hir: &HirModule,
    mut previous: CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> OwnedCheckOutcome {
    let reused_set: HashSet<DefId> = reusable.iter().map(|entry| entry.0).collect();
    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.collect_signatures();
    checker.validate_type_contracts();
    if checker.reuse_transfers(&previous, |id| reused_set.contains(&id), def_remap).is_none() {
        return OwnedCheckOutcome::Fallback(previous);
    }
    checker.check_all_items(&reused_set);
    checker.check_default_cycles();
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(&previous));

    let all_identity = def_remap.is_none()
        && reusable.iter().all(|(_, old, new)| old == new);
    let ranges = merge_reusable_ranges(reusable);
    if all_identity && !result.diagnostics.has_errors() {
        let in_reusable = |id: HirId| map_merged_range(&ranges, id).is_some();
        merge_owned_hir_facts(&mut result, &mut previous, &|id| map_merged_range(&ranges, id), None)
            .expect("identity ranges need no nominal remap");
        extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None);
        previous.expr_types.retain(|id, _| in_reusable(*id));
        previous.call_type_args.retain(|id, _| in_reusable(*id));
        previous.call_trait_ids.retain(|id, _| in_reusable(*id));
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::Clean(result);
    }

    let destination = |id: HirId| map_merged_range(&ranges, id);
    result.expr_types.reserve(previous.expr_types.len());

    if result.diagnostics.has_errors() {
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = destination(id) {
                let ty = match def_remap {
                    Some(remap) => match remap_nominal_ty(ty, remap) {
                        Some(t) => t,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => ty.clone(),
                };
                result.expr_types.insert(dst, ty);
            }
        }
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = destination(id) {
                let args = match def_remap {
                    Some(remap) => match args
                        .iter()
                        .map(|ty| remap_nominal_ty(ty, remap))
                        .collect::<Option<Vec<_>>>()
                    {
                        Some(v) => v,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => args.clone(),
                };
                result.call_type_args.insert(dst, args);
            }
        }
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = destination(id) {
                let tid = match def_remap {
                    Some(remap) => match remap.get(&tid).copied() {
                        Some(t) => t,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => tid,
                };
                result.call_trait_ids.insert(dst, tid);
            }
        }
        if merge_borrowed_hir_facts(&mut result, &previous, &destination, def_remap).is_none()
            || extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, def_remap).is_none()
        {
            return OwnedCheckOutcome::Fallback(previous);
        }
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::WithErrors {
            current: result,
            previous: Box::new(previous),
        };
    }

    if let Some(remap) = def_remap {
        // Validate remapping before consuming `previous` so fallback never drops it.
        let mut mapped_exprs = Vec::with_capacity(previous.expr_types.len());
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = destination(id) {
                let Some(mapped) = remap_nominal_ty(ty, remap) else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_exprs.push((dst, mapped));
            }
        }
        let mut mapped_calls = Vec::with_capacity(previous.call_type_args.len());
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = destination(id) {
                let Some(mapped) = args
                    .iter()
                    .map(|ty| remap_nominal_ty(ty, remap))
                    .collect::<Option<Vec<_>>>()
                else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_calls.push((dst, mapped));
            }
        }
        let mut mapped_traits = Vec::with_capacity(previous.call_trait_ids.len());
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = destination(id) {
                let Some(&mapped) = remap.get(&tid) else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_traits.push((dst, mapped));
            }
        }
        if let Some(source) = &previous.try_from_impls {
            for (&id, &tid) in source.iter() {
                if destination(id).is_some() && !remap.contains_key(&tid) {
                    return OwnedCheckOutcome::Fallback(previous);
                }
            }
        }
        if let Some(source) = &previous.extern_lends {
            for (&(id, _), lend) in source.iter() {
                if destination(id).is_some() && remap_extern_lend(lend, remap).is_none() {
                    return OwnedCheckOutcome::Fallback(previous);
                }
            }
        }
        for (dst, ty) in mapped_exprs {
            result.expr_types.insert(dst, ty);
        }
        for (dst, args) in mapped_calls {
            result.call_type_args.insert(dst, args);
        }
        for (dst, tid) in mapped_traits {
            result.call_trait_ids.insert(dst, tid);
        }
        merge_owned_hir_facts(&mut result, &mut previous, &destination, Some(remap))
            .expect("validated nominal remap");
        if extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, Some(remap)).is_none() {
            return OwnedCheckOutcome::Fallback(previous);
        }
        crate::secret::check_module_secrets(hir, &mut result);
        return OwnedCheckOutcome::Clean(result);
    }

    merge_owned_hir_facts(&mut result, &mut previous, &destination, None)
        .expect("merged ranges need no nominal remap");
    extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, None);
    for (id, ty) in previous.expr_types {
        if let Some(dst) = destination(id) {
            result.expr_types.insert(dst, ty);
        }
    }
    for (id, args) in previous.call_type_args {
        if let Some(dst) = destination(id) {
            result.call_type_args.insert(dst, args);
        }
    }
    for (id, tid) in previous.call_trait_ids {
        if let Some(dst) = destination(id) {
            result.call_trait_ids.insert(dst, tid);
        }
    }
    crate::secret::check_module_secrets(hir, &mut result);
    OwnedCheckOutcome::Clean(result)
}

fn merge_reusable_ranges(
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
) -> Vec<(u32, u32, i64)> {
    let mut ranges: Vec<(u32, u32, i64)> = reusable
        .iter()
        .filter(|(_, old, _)| old.start < old.end)
        .map(|(_, old, new)| {
            assert_eq!(old.len(), new.len());
            (old.start, old.end, i64::from(new.start) - i64::from(old.start))
        })
        .collect();
    if !ranges.windows(2).all(|w| w[0].0 <= w[1].0) {
        ranges.sort_unstable_by_key(|&(start, _, _)| start);
    }
    let mut merged: Vec<(u32, u32, i64)> = Vec::with_capacity(ranges.len().min(4));
    for (start, end, delta) in ranges {
        if let Some(last) = merged.last_mut() {
            if last.1 == start && last.2 == delta {
                last.1 = end;
                continue;
            }
        }
        merged.push((start, end, delta));
    }
    merged
}

#[inline]
fn map_merged_range(ranges: &[(u32, u32, i64)], id: HirId) -> Option<HirId> {
    if ranges.len() == 1 {
        let (start, end, delta) = ranges[0];
        return (id.0 >= start && id.0 < end)
            .then_some(HirId((i64::from(id.0) + delta) as u32));
    }
    if ranges.len() <= 4 {
        for &(start, end, delta) in ranges {
            if id.0 < start {
                return None;
            }
            if id.0 < end {
                return Some(HirId((i64::from(id.0) + delta) as u32));
            }
        }
        return None;
    }
    let pos = ranges.partition_point(|&(start, _, _)| start <= id.0);
    let &(start, end, delta) = ranges.get(pos.checked_sub(1)?)?;
    (id.0 >= start && id.0 < end).then_some(HirId((i64::from(id.0) + delta) as u32))
}

fn remap_extern_lend(lend: &ExternLend, remap: &HashMap<DefId, DefId>) -> Option<ExternLend> {
    match lend {
        ExternLend::Slice { mutable, elem, narrow_bits, signed } => Some(ExternLend::Slice {
            mutable: *mutable,
            elem: remap_nominal_ty(elem, remap)?,
            narrow_bits: *narrow_bits,
            signed: *signed,
        }),
        ExternLend::ScalarRef { mutable, elem, narrow_bits, signed } => Some(ExternLend::ScalarRef {
            mutable: *mutable,
            elem: remap_nominal_ty(elem, remap)?,
            narrow_bits: *narrow_bits,
            signed: *signed,
        }),
    }
}

#[allow(clippy::box_collection)]
fn extend_hir_id_set(
    target: &mut Option<Box<HashSet<HirId>>>,
    ids: impl IntoIterator<Item = HirId>,
    destination: &impl Fn(HirId) -> Option<HirId>,
) {
    let mut merged = target.take().map(|set| *set).unwrap_or_default();
    for id in ids {
        if let Some(dst) = destination(id) {
            merged.insert(dst);
        }
    }
    *target = (!merged.is_empty()).then(|| Box::new(merged));
}

#[allow(clippy::box_collection)]
fn extend_try_from_impls(
    target: &mut Option<Box<HashMap<HirId, DefId>>>,
    source: impl IntoIterator<Item = (HirId, DefId)>,
    destination: &impl Fn(HirId) -> Option<HirId>,
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<()> {
    let mut merged = target.take().map(|map| *map).unwrap_or_default();
    for (id, old_tid) in source {
        let Some(dst) = destination(id) else { continue };
        let tid = match def_remap {
            Some(remap) => *remap.get(&old_tid)?,
            None => old_tid,
        };
        merged.insert(dst, tid);
    }
    *target = (!merged.is_empty()).then(|| Box::new(merged));
    Some(())
}

#[allow(clippy::box_collection)]
fn extend_extern_lends(
    target: &mut Option<Box<HashMap<(HirId, usize), ExternLend>>>,
    source: impl IntoIterator<Item = ((HirId, usize), ExternLend)>,
    destination: &impl Fn(HirId) -> Option<HirId>,
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<()> {
    let mut merged = target.take().map(|map| *map).unwrap_or_default();
    for ((id, index), lend) in source {
        let Some(dst) = destination(id) else { continue };
        let lend = match def_remap {
            Some(remap) => remap_extern_lend(&lend, remap)?,
            None => lend,
        };
        merged.insert((dst, index), lend);
    }
    *target = (!merged.is_empty()).then(|| Box::new(merged));
    Some(())
}

#[allow(clippy::box_collection)]
fn extend_opaque_returns(
    target: &mut Option<Box<HashMap<DefId, Ty>>>,
    source: Option<&HashMap<DefId, Ty>>,
    reused: &HashSet<DefId>,
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<()> {
    let Some(source) = source else {
        return Some(());
    };
    let mut merged = target.take().map(|map| *map).unwrap_or_default();
    for (&did, ty) in source {
        let (dst, mapped_ty) = match def_remap {
            Some(remap) => {
                let Some(&dst) = remap.get(&did) else {
                    continue;
                };
                if !reused.contains(&dst) {
                    continue;
                }
                (dst, remap_nominal_ty(ty, remap)?)
            }
            None => {
                if !reused.contains(&did) {
                    continue;
                }
                (did, ty.clone())
            }
        };
        merged.entry(dst).or_insert(mapped_ty);
    }
    *target = (!merged.is_empty()).then(|| Box::new(merged));
    Some(())
}

fn merge_owned_hir_facts(
    result: &mut CheckResult,
    previous: &mut CheckResult,
    destination: &impl Fn(HirId) -> Option<HirId>,
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<()> {
    if let Some(source) = previous.coerced_string_literals.take() {
        extend_hir_id_set(&mut result.coerced_string_literals, *source, destination);
    }
    if let Some(source) = previous.coerced_vec_literals.take() {
        extend_hir_id_set(&mut result.coerced_vec_literals, *source, destination);
    }
    if let Some(source) = previous.try_from_impls.take() {
        extend_try_from_impls(&mut result.try_from_impls, *source, destination, def_remap)?;
    }
    if let Some(source) = previous.extern_lends.take() {
        extend_extern_lends(&mut result.extern_lends, *source, destination, def_remap)?;
    }
    Some(())
}

fn merge_borrowed_hir_facts(
    result: &mut CheckResult,
    previous: &CheckResult,
    destination: &impl Fn(HirId) -> Option<HirId>,
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<()> {
    if let Some(source) = &previous.coerced_string_literals {
        extend_hir_id_set(&mut result.coerced_string_literals, source.iter().copied(), destination);
    }
    if let Some(source) = &previous.coerced_vec_literals {
        extend_hir_id_set(&mut result.coerced_vec_literals, source.iter().copied(), destination);
    }
    if let Some(source) = &previous.try_from_impls {
        extend_try_from_impls(
            &mut result.try_from_impls,
            source.iter().map(|(&id, &tid)| (id, tid)),
            destination,
            def_remap,
        )?;
    }
    if let Some(source) = &previous.extern_lends {
        extend_extern_lends(
            &mut result.extern_lends,
            source.iter().map(|(&key, lend)| (key, lend.clone())),
            destination,
            def_remap,
        )?;
    }
    Some(())
}

fn remove_hir_facts_in_ranges(previous: &mut CheckResult, ranges: &[(u32, u32)]) {
    let in_ranges = |id: HirId| ranges.iter().any(|&(start, end)| id.0 >= start && id.0 < end);
    if let Some(set) = previous.coerced_string_literals.as_mut() {
        set.retain(|id| !in_ranges(*id));
    }
    if let Some(set) = previous.coerced_vec_literals.as_mut() {
        set.retain(|id| !in_ranges(*id));
    }
    if let Some(map) = previous.try_from_impls.as_mut() {
        map.retain(|id, _| !in_ranges(*id));
    }
    if let Some(map) = previous.extern_lends.as_mut() {
        map.retain(|(id, _), _| !in_ranges(*id));
    }
}

fn check_module_incremental_inner(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<CheckResult> {
    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.collect_signatures();
    checker.validate_type_contracts();
    let reused_set = reusable.iter().map(|entry| entry.0).collect::<HashSet<_>>();
    checker.reuse_transfers(previous, |id| reused_set.contains(&id), def_remap)?;
    checker.check_all_items(&reused_set);
    checker.check_default_cycles();
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(previous));
    // HIR IDs are dense. Map only the reused ranges, then visit each
    // populated type entry once. Most nodes have no generic call arguments.
    let mut ranges: Vec<(u32, u32, i64)> = reusable
        .iter()
        .filter(|(_, old, _)| old.start < old.end)
        .map(|(_, old, new)| {
            assert_eq!(old.len(), new.len());
            (old.start, old.end, i64::from(new.start) - i64::from(old.start))
        })
        .collect();
    if !ranges.windows(2).all(|w| w[0].0 <= w[1].0) {
        ranges.sort_unstable_by_key(|&(start, _, _)| start);
    }
    let destination = |id: HirId| -> Option<HirId> {
        let pos = ranges.partition_point(|&(start, _, _)| start <= id.0);
        let &(start, end, delta) = ranges.get(pos.checked_sub(1)?)?;
        if id.0 >= start && id.0 < end {
            Some(HirId((i64::from(id.0) + delta) as u32))
        } else {
            None
        }
    };
    result.expr_types.reserve(previous.expr_types.len());
    for (&id, ty) in &previous.expr_types {
        if let Some(dst) = destination(id) {
            let ty = match def_remap {
                Some(remap) => remap_nominal_ty(ty, remap)?,
                None => ty.clone(),
            };
            result.expr_types.insert(dst, ty);
        }
    }
    for (&id, args) in &previous.call_type_args {
        if let Some(dst) = destination(id) {
            let args = match def_remap {
                Some(remap) => args.iter().map(|ty| remap_nominal_ty(ty, remap)).collect::<Option<Vec<_>>>()?,
                None => args.clone(),
            };
            result.call_type_args.insert(dst, args);
        }
    }
    for (&id, &tid) in &previous.call_trait_ids {
        if let Some(dst) = destination(id) {
            let tid = match def_remap {
                Some(remap) => *remap.get(&tid)?,
                None => tid,
            };
            result.call_trait_ids.insert(dst, tid);
        }
    }
    merge_borrowed_hir_facts(&mut result, previous, &destination, def_remap)?;
    extend_opaque_returns(&mut result.opaque_returns, previous.opaque_returns.as_deref(), &reused_set, def_remap)?;
    crate::secret::check_module_secrets(hir, &mut result);
    Some(result)
}

// The bare Box.new receiver has no trait identity until its target type is known.
pub(crate) const BOX_CONSTRUCTOR: DefId = DefId(u32::MAX);

pub(crate) fn remap_nominal_ty(ty: &Ty, definitions: &HashMap<DefId, DefId>) -> Option<Ty> {
    let map = |ty: &Ty| remap_nominal_ty(ty, definitions).map(Box::new);
    let many = |items: &[Ty]| items.iter().map(|ty| remap_nominal_ty(ty, definitions)).collect::<Option<Vec<_>>>();
    Some(match ty {
        Ty::Named(id, args) => Ty::Named(*definitions.get(id)?, many(args)?),
        Ty::Option(inner) => Ty::Option(map(inner)?),
        Ty::Result(ok, err) => Ty::Result(map(ok)?, map(err)?),
        Ty::VecList(inner) => Ty::VecList(map(inner)?),
        Ty::Table(inner) => Ty::Table(map(inner)?),
        Ty::Columns(inner) => Ty::Columns(map(inner)?),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: map(elem)?,
            fields: fields.clone(),
        },
        Ty::Id(inner) => Ty::Id(map(inner)?),
        Ty::Map(key, value) => Ty::Map(map(key)?, map(value)?),
        Ty::MapEntry(key, value) => Ty::MapEntry(map(key)?, map(value)?),
        Ty::Owned(inner) => Ty::Owned(map(inner)?),
        Ty::Shared(inner) => Ty::Shared(map(inner)?),
        Ty::Weak(inner) => Ty::Weak(map(inner)?),
        Ty::Box(inner) => Ty::Box(map(inner)?),
        Ty::Ptr(inner) => Ty::Ptr(map(inner)?),
        Ty::MutPtr(inner) => Ty::MutPtr(map(inner)?),
        Ty::Secret(inner) => Ty::Secret(map(inner)?),
        Ty::Wrapping(inner) => Ty::Wrapping(map(inner)?),
        Ty::Saturating(inner) => Ty::Saturating(map(inner)?),
        Ty::Chan(inner) => Ty::Chan(map(inner)?),
        Ty::RecvState(inner) => Ty::RecvState(map(inner)?),
        Ty::SendOwnedResult(inner) => Ty::SendOwnedResult(map(inner)?),
        Ty::RecvWaitResult(inner) => Ty::RecvWaitResult(map(inner)?),
        Ty::SendWaitResult(inner) => Ty::SendWaitResult(map(inner)?),
        Ty::WaitEvent(inner) => Ty::WaitEvent(map(inner)?),
        Ty::Lock(inner) => Ty::Lock(map(inner)?),
        Ty::OnceLock(inner) => Ty::OnceLock(map(inner)?),
        Ty::AtomicU64 => Ty::AtomicU64,
        Ty::AtomicBool => Ty::AtomicBool,
        Ty::Iter(inner) => Ty::Iter(map(inner)?),
        Ty::DynTrait(tid) => Ty::DynTrait(*definitions.get(tid)?),
        Ty::BoxDyn(BOX_CONSTRUCTOR) => Ty::BoxDyn(BOX_CONSTRUCTOR),
        Ty::BoxDyn(tid) => Ty::BoxDyn(*definitions.get(tid)?),
        Ty::Closure { kind, params, ret, needs } => Ty::Closure {
            kind: *kind,
            params: params
                .iter()
                .map(|(mode, ty)| Some((*mode, remap_nominal_ty(ty, definitions)?)))
                .collect::<Option<Vec<_>>>()?,
            ret: map(ret)?,
            needs: needs.clone(),
        },
        Ty::Set(inner) => Ty::Set(map(inner)?),
        Ty::Tape(inner) => Ty::Tape(map(inner)?),
        Ty::Run(world, input) => Ty::Run(map(world)?, map(input)?),
        Ty::Branch(world, input, params) => Ty::Branch(map(world)?, map(input)?, map(params)?),
        Ty::DiffWitness(inner) => Ty::DiffWitness(map(inner)?),
        Ty::Array(_, Some(ConstLen::Infer(_))) => return None,
        Ty::Array(inner, len) => Ty::Array(map(inner)?, len.clone()),
        Ty::Slice(inner) => Ty::Slice(map(inner)?),
        Ty::View(inner) => Ty::View(map(inner)?),
        Ty::MutView(inner) => Ty::MutView(map(inner)?),
        Ty::Tuple(items) => Ty::Tuple(many(items)?),
        Ty::Range(inner) => Ty::Range(map(inner)?),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params.iter().map(|(mode, ty)| Some((*mode, remap_nominal_ty(ty, definitions)?))).collect::<Option<Vec<_>>>()?,
            ret: map(ret)?,
            needs: needs.clone(),
        },
        Ty::TypeRef(inner) => Ty::TypeRef(map(inner)?),
        Ty::Infer(_) | Ty::Error => return None,
        scalar @ (Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_) | Ty::Char
            | Ty::Str | Ty::String | Ty::GpuResource(_) | Ty::Vec(..) | Ty::Mat(_)
            | Ty::TableStats | Ty::CapacityError | Ty::HistoryError | Ty::TapeError
            | Ty::CheckError | Ty::FmtError | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) | Ty::ComptimeField | Ty::ComptimeVariant | Ty::ComptimeProj
            | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 | Ty::Decimal | Ty::BigInt
            | Ty::TypeParam(..) | Ty::ConstVal(_) | Ty::ConstExpr(_) | Ty::Capability(_) | Ty::Never) => scalar.clone(),
    })
}

#[cfg(test)]
mod same_bindings_tests {
    use super::*;
    use slime_diagnostics::FileId;
    use slime_hir::{lower_module, ModuleId};
    use slime_syntax::parse;

    #[test]
    fn rekeyed_trait_objects_follow_the_trait_definition() {
        let old = DefId(3);
        let new = DefId(7);
        let objects = |id| Ty::Tuple(vec![Ty::DynTrait(id), Ty::BoxDyn(id)]);
        let remap = HashMap::from([(old, new)]);
        assert_eq!(remap_nominal_ty(&objects(old), &remap), Some(objects(new)));
        for ty in [Ty::DynTrait(old), Ty::BoxDyn(old)] {
            assert_eq!(remap_nominal_ty(&ty, &HashMap::new()), None);
        }
        let constructor = Ty::TypeRef(Box::new(Ty::BoxDyn(BOX_CONSTRUCTOR)));
        assert_eq!(remap_nominal_ty(&constructor, &remap), Some(constructor));
    }

    #[test]
    fn retained_generic_call_with_foreign_array_length_requires_a_fresh_check() {
        let src = "fn inspect<T>(x: T) {}\nfn caller(x: [i32; 4]) { inspect(x) }";
        let hir = lower_module(ModuleId(0), &parse(FileId(0), src).module);
        let mut old = check_module(&hir);
        assert!(!old.diagnostics.has_errors());
        let mut prior = TypeCtx::new();
        let Ty::Infer(length) = prior.fresh(InferKind::Const) else { unreachable!() };
        let args = old.call_type_args.values_mut().next().expect("generic call");
        let Ty::Array(_, len) = &mut args[0] else { panic!("expected an array") };
        *len = Some(ConstLen::Infer(length));

        let remap = hir.defs.iter().map(|d| (d.id, d.id)).collect();
        let caller = &hir.fns[&hir.symbols["caller"]];
        let reuse = [(caller.def_id, caller.node_ids.clone(), caller.node_ids.clone())];
        assert!(try_check_module_incremental_rekeyed(&hir, &old, &reuse, &remap).is_none());
        let outcome = try_check_module_incremental_owned(&hir, old.clone(), &reuse, Some(&remap));
        let OwnedCheckOutcome::Fallback(previous) = outcome else { panic!("expected fallback") };
        assert_eq!(previous.call_type_args, old.call_type_args);
    }

    #[test]
    fn same_bindings_retained_generic_call_uses_its_original_arguments_after_a_shift() {
        let before = "fn publish<T>(x: T) {}\nfn caller(s: str) { publish(s) }";
        let after = before.replace("{}", "{ let lock = Lock.new(x) }");
        let old = lower_module(ModuleId(0), &parse(FileId(0), before).module);
        let new = lower_module(ModuleId(0), &parse(FileId(0), &after).module);
        let previous = check_module(&old);
        assert!(!previous.diagnostics.has_errors());
        let mut cache = build_sig_cache(&old, previous.pointer_width);
        let changed = new.symbols["publish"];
        let caller = new.symbols["caller"];
        let from = old.fns[&caller].node_ids.clone();
        let to = new.fns[&caller].node_ids.clone();
        let delta = i64::from(to.start) - i64::from(from.start);
        assert_ne!(delta, 0);
        let outcome = check_module_same_bindings_owned(
            &new, previous, &mut cache, &[changed], &[changed], false, &[(caller, from, to)], &[], delta,
        );
        let OwnedCheckOutcome::WithErrors { current, .. } = outcome else { panic!("expected a Send error") };
        let fresh = check_module(&new);
        assert_eq!(fresh.diagnostics.as_slice()[0].code.map(|code| code.as_str()), Some("E0425"));
        assert_eq!(current.diagnostics, fresh.diagnostics);
        assert_eq!(current.call_type_args, fresh.call_type_args);
    }

    #[test]
    fn empty_rechecked_ranges_still_clears_stale_entries_at_zero_hir_delta() {
        let before = "fn id<T>(x: T) -> T { x }\nfn caller(x: i32) -> i32 { id(x) }\n";
        let after = "fn id<T>(x: T) -> T { x }\nfn caller(x: i32) -> i32 { x + 0 }\n";
        let p0 = parse(FileId(0), before);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        assert!(!c0.call_type_args.is_empty());
        let mut sigs = build_sig_cache(&h0, PointerWidth::W64);

        let p1 = parse(FileId(0), after);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let cold = check_module_for_target(&h1, PointerWidth::W64);
        assert!(cold.call_type_args.is_empty());

        let id_fn = h1.fns.values().find(|f| f.name == "id").expect("id fn");
        let caller_fn = h1
            .fns
            .values()
            .find(|f| f.name == "caller")
            .expect("caller fn");
        let id_old = h0
            .fns
            .values()
            .find(|f| f.name == "id")
            .expect("old id")
            .node_ids
            .clone();
        let reusable = vec![(id_fn.def_id, id_old, id_fn.node_ids.clone())];
        let OwnedCheckOutcome::Clean(warm) = check_module_same_bindings_owned(
            &h1,
            c0,
            &mut sigs,
            &[caller_fn.def_id],
            &[caller_fn.def_id],
            false,
            &reusable,
            &[],
            0,
        ) else {
            panic!("expected clean incremental check");
        };
        assert_eq!(warm.call_type_args, cold.call_type_args);
        assert_eq!(warm.expr_types, cold.expr_types);
    }

    #[test]
    fn same_bindings_owned_emits_diagnostics_in_def_id_order() {
        let before = "fn retired() -> u32 { 0u32 }\n@copy pub struct Item { pub value: u32 }\nfn item() -> Option<Item> { Some(Item { value: 7u32 }) }\nfn read() -> u32 { match item() { Some(v) => v.value, None => 0u32 } }\n";
        let after = before.replace("fn item() -> Option<Item>", "fn item() -> Item");
        let p0 = parse(FileId(0), before);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        let mut sigs = build_sig_cache(&h0, PointerWidth::W64);

        let p1 = parse(FileId(0), &after);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let cold = check_module_for_target(&h1, PointerWidth::W64);
        assert_eq!(cold.diagnostics.len(), 4);

        fn find_fn<'a>(m: &'a HirModule, name: &str) -> &'a HirFn {
            m.fns
                .values()
                .find(|f| f.name == name)
                .expect("expected function")
        }
        let retired_old = find_fn(&h0, "retired").node_ids.clone();
        let retired_new = find_fn(&h1, "retired");
        let item_id = find_fn(&h1, "item").def_id;
        let read_id = find_fn(&h1, "read").def_id;
        assert!(item_id < read_id);

        let reusable = vec![(retired_new.def_id, retired_old, retired_new.node_ids.clone())];
        let OwnedCheckOutcome::WithErrors { current, .. } = check_module_same_bindings_owned(
            &h1,
            c0,
            &mut sigs,
            &[item_id],
            &[read_id, item_id],
            true,
            &reusable,
            &[],
            0,
        ) else {
            panic!("expected diagnostic-bearing incremental check");
        };
        assert_eq!(current.diagnostics, cold.diagnostics);
    }

    #[test]
    fn zero_delta_incremental_recheck_dedups_and_clears_secret_diagnostics() {
        let leaky = "fn helper() -> u64 { 0u64 }\npub fn check_key(a: Secret<u64>, b: Secret<u64>) -> bool { a == b }\n";
        let fixed = "fn helper() -> u64 { 0u64 }\npub fn check_key(a: Secret<u64>, b: Secret<u64>) -> bool { let _ = a\nlet _ = b\ntrue }\n";

        let p0 = parse(FileId(0), leaky);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        assert_eq!(
            c0.diagnostics
                .as_slice()
                .iter()
                .filter(|d| d.code.map(|c| c.as_str()) == Some("E0335"))
                .count(),
            1
        );
        let mut sigs = build_sig_cache(&h0, PointerWidth::W64);
        let helper = h0.fns.values().find(|f| f.name == "helper").expect("helper");
        let check_fn = h0.fns.values().find(|f| f.name == "check_key").expect("check_key");
        let reuse = vec![(check_fn.def_id, check_fn.node_ids.clone(), check_fn.node_ids.clone())];
        let old_range = vec![(helper.node_ids.start, helper.node_ids.end)];

        // Restoring previous.diagnostics before re-running check_module_secrets must keep count == 1.
        let OwnedCheckOutcome::Clean(rechecked) = check_module_same_bindings_owned(
            &h0,
            c0.clone(),
            &mut sigs,
            &[helper.def_id],
            &[helper.def_id],
            false,
            &reuse,
            &old_range,
            0,
        ) else {
            panic!("expected Clean outcome with restored E0335");
        };
        assert_eq!(
            rechecked
                .diagnostics
                .as_slice()
                .iter()
                .filter(|d| d.code.map(|c| c.as_str()) == Some("E0335"))
                .count(),
            1,
            "duplicate E0335 emitted: {:?}",
            rechecked.diagnostics
        );

        // Fixing check_key on the zero-delta path must clear prior E0335.
        let p1 = parse(FileId(0), fixed);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let helper1 = h1.fns.values().find(|f| f.name == "helper").expect("helper1");
        let check1 = h1.fns.values().find(|f| f.name == "check_key").expect("check_key1");
        assert_eq!(helper1.node_ids, helper.node_ids);
        let reuse1 = vec![(helper1.def_id, helper.node_ids.clone(), helper1.node_ids.clone())];
        let old_range1 = vec![(check_fn.node_ids.start, check_fn.node_ids.end)];
        let OwnedCheckOutcome::Clean(cleared) = check_module_same_bindings_owned(
            &h1,
            c0,
            &mut sigs,
            &[check1.def_id],
            &[check1.def_id],
            false,
            &reuse1,
            &old_range1,
            0,
        ) else {
            panic!("expected Clean outcome after fix");
        };
        assert_eq!(
            cleared
                .diagnostics
                .as_slice()
                .iter()
                .filter(|d| d.code.map(|c| c.as_str()) == Some("E0335"))
                .count(),
            0,
            "stale E0335 remained after fix: {:?}",
            cleared.diagnostics
        );
    }
}
