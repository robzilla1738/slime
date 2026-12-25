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

pub(super) fn plan_from_ranges(
    hir: &HirModule,
    fingerprints: &FileFingerprints,
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
    rev_deps: &BTreeMap<String, BTreeSet<String>>,
    unchanged_ranges: &[(DefId, Range<u32>, Range<u32>)],
) -> Reuse {
    let mut reuse = Reuse::default();
    if !clean(hir) {
        return reuse;
    }
    let changed_direct: BTreeSet<String> = signatures.union(bodies).cloned().collect();
    let count = hir.fns.len() + hir.tests.len();
    if fingerprints.effects.len() != count
        || changed_direct
            .iter()
            .any(|key| !fingerprints.effects.contains_key(key))
    {
        return reuse;
    }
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
        return reuse;
    }
    let mut changed = changed_direct;
    for k in signatures {
        if let Some(rev) = rev_deps.get(k) {
            for r in rev {
                if !signatures.contains(r) {
                    changed.insert(r.clone());
                }
            }
        }
    }
    for (id, old_range, new_range) in unchanged_ranges {
        let key = if let Some(f) = hir.fns.get(id) {
            let k = fn_key(hir, f);
            if signatures.contains(&k)
                && (f.owner.is_some() || f.trait_id.is_some() || !hir.capabilities.is_empty())
            {
                return Reuse::default();
            }
            k
        } else if let Some(t) = hir.tests.iter().find(|t| t.def_id == *id) {
            format!("test:{}", t.name)
        } else {
            return Reuse::default();
        };
        if !changed.contains(&key) {
            reuse.add(key, *id, old_range, new_range);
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

pub(super) fn plan(
    prev: ReuseView<'_>,
    hir: &HirModule,
    fingerprints: &FileFingerprints,
    signatures: &BTreeSet<String>,
    bodies: &BTreeSet<String>,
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
    // influence arbitrary expressions. Only direct functions have a complete
    // signature dependency graph in the source index.
    let changed_direct: BTreeSet<String> = signatures.union(bodies).cloned().collect();
    // The effect table contains one key per function or test, including
    // those with no capabilities. A smaller table implies ambiguous keys.
    let count = hir.fns.len() + hir.tests.len();
    if fingerprints.effects.len() != count
        || changed_direct
            .iter()
            .any(|key| !fingerprints.effects.contains_key(key))
    {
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

    let mut changed = changed_direct;
    for k in signatures {
        if let Some(rev) = prev.rev_deps.get(k) {
            for r in rev {
                if !signatures.contains(r) {
                    changed.insert(r.clone());
                }
            }
        }
    }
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
    let keys = index_keys(prev, hir, fingerprints);
    if keys.is_empty()
        || prev.fingerprints.effects.iter().any(|(key, effect)| {
            fingerprints
                .effects
                .get(key)
                .is_some_and(|next| next != effect)
        })
    {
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
