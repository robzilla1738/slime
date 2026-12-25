//! Eligibility and node relocation for definition-local type tables.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use slime_hir::{DefId, HirFn, HirModule};

use super::{FileEntry, FileFingerprints};
use crate::hash::{fn_key, unique_def_remap};

#[derive(Default)]
pub(super) struct Reuse {
    pub keys: BTreeSet<String>,
    pub ranges: Vec<(DefId, Range<u32>, Range<u32>)>,
    pub def_remap: Option<HashMap<DefId, DefId>>,
    pub skip_module: bool,
}

impl Reuse {
    fn add(&mut self, key: String, id: DefId, old: &Range<u32>, new: &Range<u32>) {
        if old.len() == new.len() {
            self.keys.insert(key);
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

pub(super) fn plan(
    prev: &FileEntry,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
) -> Reuse {
    let mut reuse = Reuse::default();
    if !prev.parse_diags.is_empty()
        || !prev.check.diagnostics.as_slice().is_empty()
        || !clean(&prev.hir)
        || !clean(hir)
    {
        return reuse;
    }
    if !same_bindings(&prev.hir, hir) {
        return remapped_plan(prev, hir, fingerprints);
    }
    if hir.tests.len() != prev.hir.tests.len() || hir.fns.len() != prev.hir.fns.len() {
        return reuse;
    }

    // Methods can be selected implicitly. Type and constant changes can
    // influence arbitrary expressions. Only direct functions have a complete
    // signature dependency graph in the source index.
    let mut changed = signatures.union(bodies).cloned().collect::<BTreeSet<_>>();
    // The effect table contains one key per function or test, including
    // those with no capabilities. A smaller table implies ambiguous keys.
    let count = hir.fns.len() + hir.tests.len();
    if fingerprints.effects.len() != count
        || changed.iter().any(|key| !fingerprints.effects.contains_key(key))
    {
        return reuse;
    }
    let mut intervals: Vec<_> = hir.fns.values().map(|f| &f.node_ids)
        .chain(hir.tests.iter().map(|t| &t.node_ids))
        .collect();
    intervals.sort_unstable_by_key(|r| r.start);
    if intervals.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return reuse;
    }

    changed.extend(prev.index.direct_callers_of(signatures));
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
    }
    reuse
}

fn remapped_plan(prev: &FileEntry, hir: &HirModule, fingerprints: &FileFingerprints) -> Reuse {
    let keys = index_keys(prev, hir, fingerprints);
    if keys.is_empty() || prev.fingerprints.effects.iter().any(|(key, effect)| {
        fingerprints.effects.get(key).is_some_and(|next| next != effect)
    }) {
        return Reuse::default();
    }
    let Some(def_remap) = unique_def_remap(&prev.hir, hir) else {
        return Reuse::default();
    };
    let old_functions: BTreeMap<_, _> = prev.hir.fns.values()
        .map(|function| (fn_key(&prev.hir, function), function))
        .collect();
    let mut reuse = Reuse { def_remap: Some(def_remap), ..Reuse::default() };
    for (id, function) in &hir.fns {
        let key = fn_key(hir, function);
        if let Some(previous) = old_functions.get(&key).filter(|_| keys.contains(&key)) {
            reuse.add(key, *id, &previous.node_ids, &function.node_ids);
        }
    }
    reuse
}

/// Navigation entries are independent of checked HIR IDs when their source,
/// resolved body and type contracts are unchanged. This is more permissive
/// than checker reuse: moving or removing a direct function renumbers IDs but
/// does not change navigation within the remaining unchanged functions.
pub(super) fn index_keys(
    old: &FileEntry,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
) -> BTreeSet<String> {
    if !old.parse_diags.is_empty()
        || !old.check.diagnostics.is_empty()
        || !clean(&old.hir)
        || !clean(hir)
        || old.fingerprints.config != fingerprints.config
    {
        return BTreeSet::new();
    }
    let old_non_functions: BTreeMap<_, _> = old.fingerprints.defs.iter()
        .filter(|(key, _)| !key.starts_with("fn:"))
        .collect();
    let new_non_functions: BTreeMap<_, _> = fingerprints.defs.iter()
        .filter(|(key, _)| !key.starts_with("fn:"))
        .collect();
    if old_non_functions != new_non_functions {
        return BTreeSet::new();
    }
    fn functions(module: &HirModule) -> Option<BTreeMap<String, &HirFn>> {
        let mut keyed = BTreeMap::new();
        for function in module.fns.values() {
            if keyed.insert(fn_key(module, function), function).is_some() {
                return None;
            }
        }
        Some(keyed)
    }
    let (Some(before), Some(after)) = (functions(&old.hir), functions(hir)) else {
        return BTreeSet::new();
    };
    let mut keys = BTreeSet::new();
    for (key, function) in &before {
        match after.get(key) {
            Some(next) => {
                let prior = old.fingerprints.defs.get(key);
                let current = fingerprints.defs.get(key);
                if !matches!(prior.zip(current), Some((a, b)) if a.sig_hash == b.sig_hash) {
                    return BTreeSet::new();
                }
                if prior == current {
                    keys.insert(key.clone());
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
    if after.iter().any(|(key, function)| {
        !before.contains_key(key) && (function.owner.is_some() || function.trait_id.is_some())
    }) {
        return BTreeSet::new();
    }
    keys
}
