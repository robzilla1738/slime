//! Move previous navigation entries only for byte-identical function sources.
//! Even a comment within a function requires re-indexing its internal positions.

use std::collections::{BTreeSet, HashSet};

use slime_diagnostics::Span;
use slime_hir::{DefId, HirModule, LocalId};

use super::FileIndex;
use crate::hash::fn_key;

struct Shift {
    old: Span,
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
/// The caller has already validated DefId stability and checked dependencies.
pub(super) fn restore(
    index: &mut FileIndex,
    old: &HirModule,
    old_text: &str,
    new: &HirModule,
    text: &str,
    reused: &BTreeSet<String>,
) -> HashSet<DefId> {
    let mut kept = HashSet::new();
    let mut shifts = Vec::new();
    let mut constants: Vec<_> = old.consts.values().map(|c| c.span.start).collect();
    constants.sort_unstable();
    for (id, f) in &new.fns {
        let Some(previous) = old.fns.get(id) else {
            continue;
        };
        let span = previous.span;
        let pos = constants.partition_point(|offset| *offset < span.start);
        // Nested constants are indexed independently of their outer function.
        if constants.get(pos).is_some_and(|offset| *offset < span.end)
            || !reused.contains(&fn_key(new, f))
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
            start: f.span.start,
            local_start: previous.local_ids.start,
            new_local_start: f.local_ids.start,
        });
    }
    shifts.sort_unstable_by_key(|shift| shift.old.start);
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
            // A reference can point outside this function, including to an
            // edited declaration whose length changed independently.
            occ.target_span = if occ.is_def {
                occ.span
            } else {
                new.defs[id.0 as usize].span
            };
        }
        true
    });
    kept
}
