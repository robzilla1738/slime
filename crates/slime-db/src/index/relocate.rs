//! Move previous navigation entries only for byte-identical function sources.
//! Even a comment within a function requires re-indexing its internal positions.

use std::collections::{BTreeSet, HashMap, HashSet};

use slime_diagnostics::Span;
use slime_hir::{DefId, HirFn, HirModule, LocalId};

use super::FileIndex;
use crate::hash::{def_key, fn_key};

struct Shift {
    old: Span,
    new_id: DefId,
    start: u32,
    local_start: u32,
    new_local_start: u32,
}

impl Shift {
    fn relocate(&self, span: &mut Span) {
        span.start = self.start + (span.start - self.old.start);
        span.end = self.start + (span.end - self.old.start);
    }
}

/// Hover and occurrence entries are ordered by length, then offset.
/// Most consecutive entries belong to the same or the next function.
/// Jump by binary search when crossing gaps or starting a new length.
fn lookup<'a>(shifts: &'a [Shift]) -> impl FnMut(Span) -> Option<&'a Shift> {
    let mut pos = 0;
    move |span| {
        let before = |shift: &Shift| shift.old.start <= span.start;
        if shifts.get(pos).is_some_and(before) {
            pos += 1;
        }
        if shifts.get(pos).is_some_and(before)
            || (pos > 0 && !before(&shifts[pos - 1]))
        {
            pos = shifts.partition_point(before);
        }
        let shift = shifts.get(pos.checked_sub(1)?)?;
        (span.end <= shift.old.end).then_some(shift)
    }
}

fn source(text: &str, span: Span) -> Option<&str> {
    text.get(span.start as usize..span.end as usize)
}

/// Returns the functions whose complete navigation entries have been restored.
/// The caller has validated unchanged bodies and checked dependencies.
pub(super) fn restore(
    index: &mut FileIndex,
    old: &HirModule,
    old_text: &str,
    new: &HirModule,
    text: &str,
    reused: &BTreeSet<String>,
) -> HashSet<DefId> {
    // Definition IDs follow declaration order. Match unique semantic keys
    // before relocating references, so a move or deletion cannot leave an
    // occurrence pointing at a different definition with the old ID.
    let mut new_defs = HashMap::new();
    for info in &new.defs {
        let Some(key) = def_key(new, info.id) else { return HashSet::new() };
        if new_defs.insert(key, info.id).is_some() {
            return HashSet::new();
        }
    }
    let mut old_keys = HashSet::new();
    let mut remapped_defs = HashMap::new();
    for info in &old.defs {
        let Some(key) = def_key(old, info.id) else { return HashSet::new() };
        if !old_keys.insert(key.clone()) {
            return HashSet::new();
        }
        if let Some(id) = new_defs.get(&key) {
            remapped_defs.insert(info.id, *id);
        }
    }
    let mut old_fns: HashMap<String, &HirFn> = HashMap::new();
    for function in old.fns.values() {
        if old_fns.insert(fn_key(old, function), function).is_some() {
            return HashSet::new();
        }
    }
    let mut kept = HashSet::new();
    let mut shifts = Vec::new();
    let mut constants: Vec<_> = old.consts.values().map(|c| c.span.start).collect();
    constants.sort_unstable();
    for (id, f) in &new.fns {
        let key = fn_key(new, f);
        let Some(previous) = old_fns.get(&key) else {
            continue;
        };
        let span = previous.span;
        let pos = constants.partition_point(|offset| *offset < span.start);
        // Nested constants are indexed independently of their outer function.
        if constants.get(pos).is_some_and(|offset| *offset < span.end)
            || !reused.contains(&key)
            || f.local_ids.len() != previous.local_ids.len()
            || span.is_empty()
            || source(old_text, span).is_none()
            || source(old_text, span) != source(text, f.span)
        {
            continue;
        }
        kept.insert(*id);
        shifts.push(Shift {
            old: span,
            new_id: *id,
            start: f.span.start,
            local_start: previous.local_ids.start,
            new_local_start: f.local_ids.start,
        });
    }
    shifts.sort_unstable_by_key(|shift| shift.old.start);
    // Do not retain a function if any of its old references cannot be mapped
    // to a current definition. Reindex that function from the fresh HIR.
    let unmapped = {
        let mut containing = lookup(&shifts);
        let mut unmapped = HashSet::new();
        for occurrence in &index.occurrences {
            if let Some(shift) = containing(occurrence.span) {
                if occurrence.target_def.is_some_and(|id| !remapped_defs.contains_key(&id)) {
                    unmapped.insert(shift.new_id);
                }
            }
        }
        unmapped
    };
    if !unmapped.is_empty() {
        kept.retain(|id| !unmapped.contains(id));
        shifts.retain(|shift| !unmapped.contains(&shift.new_id));
    }
    let mut containing = lookup(&shifts);
    index.hovers.retain_mut(|hover| {
        let Some(shift) = containing(hover.span) else {
            return false;
        };
        shift.relocate(&mut hover.span);
        true
    });
    index.scopes.retain_mut(|(span, _)| {
        let Some(shift) = containing(*span) else {
            return false;
        };
        shift.relocate(span);
        true
    });
    index.occurrences.retain_mut(|occ| {
        let Some(shift) = containing(occ.span) else {
            return false;
        };
        shift.relocate(&mut occ.span);
        if let Some(local) = occ.target_local {
            let id = LocalId(shift.new_local_start + (local.0 - shift.local_start));
            let info = &new.locals[id.0 as usize];
            occ.target_span = if occ.is_def { occ.span } else { info.span };
            if id != local {
                occ.target_local = Some(id);
                occ.key = format!("local:{}:{}", id.0, info.name);
            }
        } else if let Some(id) = occ.target_def {
            let Some(&new_id) = remapped_defs.get(&id) else { return false };
            // A reference can point outside this function, including to an
            // edited declaration whose length changed independently.
            occ.target_span = if occ.is_def {
                occ.span
            } else {
                new.defs[new_id.0 as usize].span
            };
            occ.target_def = Some(new_id);
        }
        true
    });
    kept
}
