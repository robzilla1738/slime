//! Eligibility and node relocation for definition-local type tables.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use slime_hir::{DefId, HirFn, HirModule};

use super::{FileFingerprints, ReuseView};
use crate::hash::{fn_def_key, fn_key, unique_def_remap, DefKey};

#[derive(Default)]
pub(super) struct Reuse {
    pub keys: BTreeSet<String>,
    pub ids: BTreeSet<DefId>,
    pub ranges: Vec<(DefId, Range<u32>, Range<u32>)>,
    pub def_remap: Option<HashMap<DefId, DefId>>,
    pub skip_module: bool,
}

impl Reuse {
    /// An inferred capability can change on a body-only edit. Its direct
    /// consumers also own function-value types containing that requirement.
    pub(super) fn invalidate_caps(
        &mut self,
        hir: &HirModule,
        previous: &slime_check::CheckResult,
        changed: impl IntoIterator<Item = DefId>,
        rev_deps: &BTreeMap<String, BTreeSet<String>>,
    ) -> BTreeSet<String> {
        let mut invalid = BTreeSet::new();
        if self.skip_module || self.ranges.is_empty() {
            return invalid;
        }
        for id in previous.changed_capability_contracts(hir, changed, self.def_remap.as_ref()) {
            let key = fn_key(hir, &hir.fns[&id]);
            if let Some(users) = rev_deps.get(&key) {
                invalid.extend(users.iter().cloned());
            }
            invalid.insert(key);
        }
        if !invalid.is_empty() {
            for (id, f) in &hir.fns {
                if invalid.contains(&fn_key(hir, f)) {
                    self.ids.remove(id);
                }
            }
            for test in &hir.tests {
                if invalid.contains(&format!("test:{}", test.name)) {
                    self.ids.remove(&test.def_id);
                }
            }
            self.keys.retain(|key| !invalid.contains(key));
            self.ranges.retain(|(id, _, _)| self.ids.contains(id));
        }
        invalid
    }

    fn add(&mut self, key: String, id: DefId, old: &Range<u32>, new: &Range<u32>) {
        if old.len() == new.len() {
            self.keys.insert(key);
            self.ids.insert(id);
            self.ranges.push((id, old.clone(), new.clone()));
        }
    }
}

/// Cached types contain nominal DefIds. A name match alone cannot justify
/// reusing them when a move, insertion or removal renumbers the module.
pub(super) fn same_bindings(old: &HirModule, new: &HirModule) -> bool {
    old.defs.len() == new.defs.len()
        && old
            .defs
            .iter()
            .zip(&new.defs)
            .all(|(a, b)| a.id == b.id && a.kind == b.kind && a.name == b.name)
        && old.symbols == new.symbols
        && old.inherent_methods == new.inherent_methods
        && old.trait_impl_methods == new.trait_impl_methods
}

fn clean(hir: &HirModule) -> bool {
    hir.diagnostics.as_slice().is_empty()
}

fn expand_changed_dependents(
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
    changed_projections: Option<&BTreeSet<String>>,
    rev_deps: &BTreeMap<String, BTreeSet<String>>,
    rev_proj_deps: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut changed: BTreeSet<String> = signatures.union(bodies).cloned().collect();
    let mut saw_type_sig = false;
    for k in signatures {
        if k.starts_with("struct:") || k.starts_with("enum:") {
            saw_type_sig = true;
            // Fine-grained invalidation: rely on exact projection diffs instead of
            // invalidating every function that mentions the struct/enum type name.
            if changed_projections.is_some() {
                continue;
            }
        }
        if let Some(rev) = rev_deps.get(k) {
            for r in rev {
                if !signatures.contains(r) {
                    changed.insert(r.clone());
                }
            }
        }
    }
    if saw_type_sig {
        if let Some(diff) = changed_projections {
            for pk in diff {
                if let Some(rev) = rev_proj_deps.get(pk) {
                    for r in rev {
                        if !signatures.contains(r) {
                            changed.insert(r.clone());
                        }
                    }
                }
            }
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_from_ranges_fast(
    hir: &HirModule,
    fingerprints: &FileFingerprints,
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
    rev_deps: &BTreeMap<String, BTreeSet<String>>,
    rev_proj_deps: &BTreeMap<String, BTreeSet<String>>,
    unchanged_ranges: &[(DefId, Range<u32>, Range<u32>)],
    cached_def_keys: Option<&HashMap<DefId, String>>,
    intervals_disjoint: bool,
    all_fn_ids: Option<&BTreeSet<DefId>>,
) -> (Reuse, BTreeSet<String>) {
    let mut reuse = Reuse::default();
    if !clean(hir) {
        return (reuse, BTreeSet::new());
    }
    let count = hir.fns.len() + hir.tests.len();
    if fingerprints.effects.len() != count
        || signatures
            .iter()
            .chain(bodies)
            .any(|key| !fingerprints.effects.contains_key(key))
    {
        return (reuse, BTreeSet::new());
    }
    if !intervals_disjoint {
        let mut intervals: Vec<_> = hir
            .fns
            .values()
            .map(|f| &f.node_ids)
            .chain(hir.tests.iter().map(|t| &t.node_ids))
            .collect();
        if intervals.windows(2).any(|pair| pair[0].start > pair[1].start) {
            intervals.sort_unstable_by_key(|r| r.start);
        }
        if intervals.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return (reuse, BTreeSet::new());
        }
    }
    let changed = expand_changed_dependents(signatures, bodies, None, rev_deps, rev_proj_deps);
    if changed.is_empty() && unchanged_ranges.len() == count {
        let all_same = unchanged_ranges.iter().all(|(_, a, b)| a == b);
        if all_same {
            reuse.skip_module = true;
            if let Some(ids) = all_fn_ids {
                reuse.ids = ids.clone();
            } else {
                reuse.ids = hir.fns.keys().copied().collect();
            }
            return (reuse, changed);
        }
    }
    let check_caps = !signatures.is_empty() && !hir.capabilities.is_empty();
    let mut changed_ids = Vec::with_capacity(changed.len());
    reuse.ranges.reserve(unchanged_ranges.len());
    if let (Some(key_map), Some(base_ids)) = (cached_def_keys, all_fn_ids) {
        reuse.ids = base_ids.clone();
        for (id, old_range, new_range) in unchanged_ranges {
            let Some(key) = key_map.get(id) else {
                return (Reuse::default(), changed);
            };
            if !signatures.is_empty() && signatures.contains(key) {
                if let Some(f) = hir.fns.get(id) {
                    if f.owner.is_some() || f.trait_id.is_some() || check_caps {
                        return (Reuse::default(), changed);
                    }
                }
            }
            if changed.contains(key) || old_range.len() != new_range.len() {
                reuse.ids.remove(id);
                changed_ids.push(*id);
            } else {
                reuse.ranges.push((*id, old_range.clone(), new_range.clone()));
            }
        }
        let _ = changed_ids;
        return (reuse, changed);
    }
    for (id, old_range, new_range) in unchanged_ranges {
        let key = if let Some(cached) = cached_def_keys.and_then(|m| m.get(id)) {
            if !signatures.is_empty() {
                if let Some(f) = hir.fns.get(id) {
                    if signatures.contains(cached)
                        && (f.owner.is_some() || f.trait_id.is_some() || check_caps)
                    {
                        return (Reuse::default(), changed);
                    }
                }
            }
            cached.clone()
        } else if let Some(f) = hir.fns.get(id) {
            let k = fn_key(hir, f);
            if signatures.contains(&k)
                && (f.owner.is_some() || f.trait_id.is_some() || !hir.capabilities.is_empty())
            {
                return (Reuse::default(), changed);
            }
            k
        } else if let Some(t) = hir.tests.iter().find(|t| t.def_id == *id) {
            format!("test:{}", t.name)
        } else {
            return (Reuse::default(), changed);
        };
        if !changed.contains(&key) {
            reuse.add(key, *id, old_range, new_range);
        }
    }
    if changed.is_empty()
        && reuse.ranges.len() == count
        && reuse.ranges.iter().all(|(_, a, b)| a == b)
    {
        reuse.skip_module = true;
        reuse.keys = fingerprints.defs.keys().cloned().collect();
        reuse.ids = hir.fns.keys().copied().collect();
    }
    (reuse, changed)
}

pub(super) fn plan(
    prev: ReuseView<'_>,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
    precomputed_changed_proj: Option<&BTreeSet<String>>,
    same_bind: bool,
) -> Reuse {
    let mut reuse = Reuse::default();
    if !prev.parse_clean
        || !prev.check_clean
        || !clean(prev.hir)
        || !clean(hir)
    {
        return reuse;
    }
    if !same_bind {
        return remapped_plan(prev, hir, fingerprints);
    }
    if hir.tests.len() != prev.hir.tests.len() || hir.fns.len() != prev.hir.fns.len() {
        return reuse;
    }

    // Methods can be selected implicitly. Type and constant changes can
    // influence arbitrary expressions except where fine-grained struct/enum
    // projection edges isolate consumers precisely.
    let changed_direct: BTreeSet<String> = signatures.union(bodies).cloned().collect();
    let count = hir.fns.len() + hir.tests.len();
    let only_fn_test_or_types = changed_direct
        .iter()
        .all(|key| {
            fingerprints.effects.contains_key(key)
                || key.starts_with("struct:")
                || key.starts_with("enum:")
        });
    if fingerprints.effects.len() != count || !only_fn_test_or_types {
        return reuse;
    }
    let mut intervals: Vec<_> = hir
        .fns
        .values()
        .map(|f| &f.node_ids)
        .chain(hir.tests.iter().map(|t| &t.node_ids))
        .collect();
    intervals.sort_unstable_by_key(|r| r.start);
    if intervals.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return reuse;
    }

    let owned_proj_diff;
    let changed_proj = match precomputed_changed_proj {
        Some(p) => Some(p),
        None => {
            owned_proj_diff = prev.fingerprints.diff_projections(fingerprints);
            Some(&owned_proj_diff)
        }
    };
    let changed = expand_changed_dependents(
        signatures,
        bodies,
        changed_proj,
        prev.rev_deps,
        prev.rev_proj_deps,
    );
    for (id, f) in &hir.fns {
        let Some(old) = prev.hir.fns.get(id) else {
            return Reuse::default();
        };
        let key = fn_key(hir, f);
        if old.owner != f.owner
            || old.trait_id != f.trait_id
            || (signatures.contains(&key)
                && (f.owner.is_some() || f.trait_id.is_some() || !hir.capabilities.is_empty()))
        {
            return Reuse::default();
        }
        if !changed.contains(&key) {
            reuse.add(key, *id, &old.node_ids, &f.node_ids);
        }
    }
    for (old, new) in prev.hir.tests.iter().zip(&hir.tests) {
        let key = format!("test:{}", new.name);
        if old.def_id != new.def_id {
            return Reuse::default();
        }
        if !changed.contains(&key) {
            reuse.add(key, new.def_id, &old.node_ids, &new.node_ids);
        }
    }
    if changed.is_empty()
        && reuse.keys.len() == count
        && reuse.ranges.iter().all(|(_, a, b)| a == b)
    {
        reuse.skip_module = true;
        reuse.keys = fingerprints.defs.keys().cloned().collect();
        reuse.ids = hir.fns.keys().copied().collect();
    }
    reuse
}

fn remapped_plan(
    prev: ReuseView<'_>,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
) -> Reuse {
    if prev.fingerprints.effects.iter().any(|(key, effect)| {
        fingerprints
            .effects
            .get(key)
            .is_some_and(|next| next != effect)
    }) {
        return Reuse::default();
    }
    let keys = index_keys(prev, hir, fingerprints);
    let keys = if !keys.is_empty() {
        keys
    } else {
        projection_remapped_keys(prev, hir, fingerprints)
    };
    if keys.is_empty() {
        return Reuse::default();
    }
    let Some(def_remap) = unique_def_remap(prev.hir, hir) else {
        return Reuse::default();
    };
    let old_functions: HashMap<DefKey<'_>, &HirFn> = prev
        .hir
        .fns
        .values()
        .map(|function| (fn_def_key(prev.hir, function), function))
        .collect();
    let mut reuse = Reuse {
        def_remap: Some(def_remap),
        ..Reuse::default()
    };
    for (id, function) in &hir.fns {
        let bkey = fn_def_key(hir, function);
        if let Some(previous) = old_functions.get(&bkey) {
            let key = fn_key(hir, function);
            if keys.contains(&key) {
                reuse.add(key, *id, &previous.node_ids, &function.node_ids);
            }
        }
    }
    reuse
}

/// When non-function differences are strictly `struct:*` / `enum:*` edits
/// (such as adding an enum variant, which shifts `DefId`s), reuse unchanged
/// functions whose fine-grained projection dependencies did not change.
fn projection_remapped_keys(
    old: ReuseView<'_>,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
) -> BTreeSet<String> {
    if !old.parse_clean
        || !old.check_clean
        || !clean(old.hir)
        || !clean(hir)
        || old.fingerprints.config != fingerprints.config
    {
        return BTreeSet::new();
    }
    let is_non_fn_non_type = |k: &str| {
        !k.starts_with("fn:") && !k.starts_with("struct:") && !k.starts_with("enum:")
    };
    let old_other = old.fingerprints.defs.iter().filter(|(k, _)| is_non_fn_non_type(k));
    let new_other = fingerprints.defs.iter().filter(|(k, _)| is_non_fn_non_type(k));
    if !old_other.eq(new_other) {
        return BTreeSet::new();
    }
    // Disallow reusing across fn signature/membership changes here.
    let mut before = HashMap::with_capacity(old.hir.fns.len());
    for f in old.hir.fns.values() {
        if before.insert(fn_def_key(old.hir, f), f).is_some() {
            return BTreeSet::new();
        }
    }
    let mut after = HashMap::with_capacity(hir.fns.len());
    for f in hir.fns.values() {
        if after.insert(fn_def_key(hir, f), f).is_some() {
            return BTreeSet::new();
        }
    }
    if before.len() != after.len() {
        return BTreeSet::new();
    }
    let changed_proj = old.fingerprints.diff_projections(fingerprints);
    let mut invalidated = BTreeSet::new();
    for pk in &changed_proj {
        if let Some(consumers) = old.rev_proj_deps.get(pk) {
            invalidated.extend(consumers.iter().cloned());
        }
    }
    let mut keys = BTreeSet::new();
    for (bkey, function) in &before {
        let Some(next) = after.get(bkey) else {
            return BTreeSet::new();
        };
        if function.owner != next.owner || function.trait_id != next.trait_id {
            return BTreeSet::new();
        }
        let key = fn_key(old.hir, function);
        let prior = old.fingerprints.defs.get(&key);
        let current = fingerprints.defs.get(&key);
        if !matches!(prior.zip(current), Some((a, b)) if a.sig_hash == b.sig_hash) {
            return BTreeSet::new();
        }
        if prior == current && !invalidated.contains(&key) {
            keys.insert(key);
        }
    }
    keys
}

/// Navigation entries are independent of checked HIR IDs when their source,
/// resolved body and type contracts are unchanged. This is more permissive
/// than checker reuse: moving or removing a direct function renumbers IDs but
/// does not change navigation within the remaining unchanged functions.
pub(super) fn index_keys(
    old: ReuseView<'_>,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
) -> BTreeSet<String> {
    if !old.parse_clean
        || !old.check_clean
        || !clean(old.hir)
        || !clean(hir)
        || old.fingerprints.config != fingerprints.config
    {
        return BTreeSet::new();
    }
    let old_non_functions = old
        .fingerprints
        .defs
        .iter()
        .filter(|(key, _)| !key.starts_with("fn:"));
    let new_non_functions = fingerprints
        .defs
        .iter()
        .filter(|(key, _)| !key.starts_with("fn:"));
    if !old_non_functions.eq(new_non_functions) {
        return BTreeSet::new();
    }
    fn functions(module: &HirModule) -> Option<HashMap<DefKey<'_>, &HirFn>> {
        let mut keyed = HashMap::with_capacity(module.fns.len());
        for function in module.fns.values() {
            if keyed.insert(fn_def_key(module, function), function).is_some() {
                return None;
            }
        }
        Some(keyed)
    }
    let (Some(before), Some(after)) = (functions(old.hir), functions(hir)) else {
        return BTreeSet::new();
    };
    let mut keys = BTreeSet::new();
    for (bkey, function) in &before {
        let key = fn_key(old.hir, function);
        match after.get(bkey) {
            Some(next) => {
                let prior = old.fingerprints.defs.get(&key);
                let current = fingerprints.defs.get(&key);
                if !matches!(prior.zip(current), Some((a, b)) if a.sig_hash == b.sig_hash) {
                    return BTreeSet::new();
                }
                if prior == current {
                    keys.insert(key);
                }
                // An impl or trait method can change dispatch for unrelated
                // bodies; its membership must remain stable.
                if function.owner != next.owner || function.trait_id != next.trait_id {
                    return BTreeSet::new();
                }
            }
            None if function.owner.is_none() && function.trait_id.is_none() => {}
            None => return BTreeSet::new(),
        }
    }
    if after.iter().any(|(bkey, function)| {
        !before.contains_key(bkey) && (function.owner.is_some() || function.trait_id.is_some())
    }) {
        return BTreeSet::new();
    }
    keys
}
