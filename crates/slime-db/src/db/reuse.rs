//! Eligibility and node relocation for definition-local type tables.

use std::collections::BTreeSet;
use std::ops::Range;

use slime_hir::{DefId, HirModule};

use super::{FileEntry, FileFingerprints};
use crate::hash::fn_key;

#[derive(Default)]
pub(super) struct Reuse {
    pub keys: BTreeSet<String>,
    pub ranges: Vec<(DefId, Range<u32>, Range<u32>)>,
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
fn same_bindings(old: &HirModule, new: &HirModule) -> bool {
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
        || !same_bindings(&prev.hir, hir)
        || hir.tests.len() != prev.hir.tests.len()
        || hir.fns.len() != prev.hir.fns.len()
    {
        return reuse;
    }

    // Methods can be selected implicitly. Type and constant changes can
    // influence arbitrary expressions. Only direct functions have a complete
    // signature dependency graph in the source index.
    let mut changed = signatures.union(bodies).cloned().collect::<BTreeSet<_>>();
    let mut keys = BTreeSet::new();
    let mut intervals = Vec::new();
    for f in hir.fns.values() {
        let key = fn_key(hir, f);
        if !keys.insert(key.clone()) {
            return Reuse::default();
        }
        if signatures.contains(&key)
            && (f.owner.is_some() || f.trait_id.is_some() || !hir.capabilities.is_empty())
        {
            return Reuse::default();
        }
        intervals.push(&f.node_ids);
    }
    for t in &hir.tests {
        if !keys.insert(format!("test:{}", t.name)) {
            return Reuse::default();
        }
        intervals.push(&t.node_ids);
    }
    if !changed.is_subset(&keys) {
        return reuse;
    }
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
        if old.owner != f.owner || old.trait_id != f.trait_id {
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
        && reuse.keys.len() == keys.len()
        && reuse.ranges.iter().all(|(_, a, b)| a == b)
    {
        reuse.skip_module = true;
        reuse.keys = fingerprints.defs.keys().cloned().collect();
    }
    reuse
}
