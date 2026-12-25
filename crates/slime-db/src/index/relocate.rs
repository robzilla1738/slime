//! Move previous navigation entries only for byte-identical function sources.
//! Even a comment within a function requires re-indexing its internal positions.

use std::collections::{BTreeSet, HashMap, HashSet};

use slime_diagnostics::Span;
use slime_hir::{DefId, HirFn, HirModule, LocalId};

use super::FileIndex;
use crate::hash::{fn_def_key, fn_key, unique_def_remap, DefKey};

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

pub(super) struct Restored {
    pub kept: HashSet<DefId>,
    /// Semantic keys of `old.fns` entries not retained in `kept`.
    pub removed_fn_keys: Vec<String>,
    /// True when shifted functions preserved relative source order, so retained
    /// hovers and occurrences stay sorted without a full O(N log N) re-sort.
    pub order_preserved: bool,
}

/// Lightweight snapshot of the prior HIR needed to relocate navigation entries
/// after `slime_hir::relower_module` mutates `old` in place.
pub(crate) struct PrevIndexSnapshot {
    pub fns: HashMap<DefId, (Span, std::ops::Range<u32>, String)>,
    pub const_starts: Vec<u32>,
    pub non_fn_keys: Vec<String>,
}

impl PrevIndexSnapshot {
    pub(crate) fn capture(old: &HirModule) -> Self {
        let mut const_starts: Vec<u32> = old.consts.values().map(|c| c.span.start).collect();
        const_starts.sort_unstable();
        let mut non_fn_keys = Vec::with_capacity(
            old.structs.len()
                + old.enums.len()
                + old.traits.len()
                + old.type_aliases.len()
                + old.consts.len()
                + old.tests.len(),
        );
        for s in old.structs.values() {
            non_fn_keys.push(format!("struct:{}", s.name));
        }
        for e in old.enums.values() {
            non_fn_keys.push(format!("enum:{}", e.name));
        }
        for t in old.traits.values() {
            non_fn_keys.push(format!("trait:{}", t.name));
        }
        for ta in old.type_aliases.values() {
            non_fn_keys.push(format!("type:{}", ta.name));
        }
        for c in old.consts.values() {
            non_fn_keys.push(format!("const:{}", c.name));
        }
        for t in &old.tests {
            non_fn_keys.push(format!("test:{}", t.name));
        }
        let fns = old
            .fns
            .iter()
            .map(|(&id, f)| (id, (f.span, f.local_ids.clone(), fn_key(old, f))))
            .collect();
        Self {
            fns,
            const_starts,
            non_fn_keys,
        }
    }
}

pub(super) fn restore_from_snapshot(
    index: &mut FileIndex,
    prev: &PrevIndexSnapshot,
    old_text: &str,
    new: &HirModule,
    text: &str,
    reused: &BTreeSet<String>,
    reused_ids: Option<&BTreeSet<DefId>>,
) -> Restored {
    let mut kept = HashSet::with_capacity(reused.len());
    let mut kept_old = HashSet::with_capacity(reused.len());
    let mut shifts = Vec::with_capacity(reused.len());
    for (id, f) in &new.fns {
        let Some((span, local_ids, _)) = prev.fns.get(id) else {
            continue;
        };
        let pos = prev.const_starts.partition_point(|offset| *offset < span.start);
        if prev.const_starts.get(pos).is_some_and(|offset| *offset < span.end)
            || f.local_ids.len() != local_ids.len()
            || span.is_empty()
            || source(old_text, *span).is_none()
            || source(old_text, *span) != source(text, f.span)
        {
            continue;
        }
        let is_reused = match reused_ids {
            Some(ids) => ids.contains(id),
            None => reused.contains(&fn_key(new, f)),
        };
        if !is_reused {
            continue;
        }
        kept.insert(*id);
        kept_old.insert(*id);
        shifts.push(Shift {
            old: *span,
            new_id: *id,
            start: f.span.start,
            local_start: local_ids.start,
            new_local_start: f.local_ids.start,
        });
    }
    shifts.sort_unstable_by_key(|shift| shift.old.start);
    let removed_fn_keys: Vec<String> = prev
        .fns
        .iter()
        .filter(|(id, _)| !kept_old.contains(id))
        .map(|(_, (_, _, key))| key.clone())
        .collect();
    apply_shifts(index, new, shifts, kept, removed_fn_keys, None)
}

fn apply_shifts(
    index: &mut FileIndex,
    new: &HirModule,
    shifts: Vec<Shift>,
    kept: HashSet<DefId>,
    removed_fn_keys: Vec<String>,
    remapped_defs: Option<&HashMap<DefId, DefId>>,
) -> Restored {
    let order_preserved = shifts.windows(2).all(|pair| pair[0].start < pair[1].start);
    let mut shifts_by_old = HashMap::with_capacity(shifts.len());
    for (i, shift) in shifts.iter().enumerate() {
        shifts_by_old.insert((shift.old.start, shift.old.end), i);
    }
    index.symbols.retain_mut(|sym| {
        if sym.kind != super::SymbolKind::Function {
            return false;
        }
        let Some(&si) = shifts_by_old.get(&(sym.span.start, sym.span.end)) else {
            return false;
        };
        let shift = &shifts[si];
        let Some(f) = new.fns.get(&shift.new_id) else {
            return false;
        };
        if f.owner.is_some() || f.trait_id.is_some() || sym.name != f.name {
            return false;
        }
        if shift.start != shift.old.start {
            shift.relocate(&mut sym.span);
            shift.relocate(&mut sym.selection_span);
        }
        true
    });
    let mut containing = lookup(&shifts);
    index.hovers.retain_mut(|hover| {
        let Some(shift) = containing(hover.span) else {
            return false;
        };
        if shift.start != shift.old.start {
            shift.relocate(&mut hover.span);
        }
        true
    });
    let mut containing = lookup(&shifts);
    index.scopes.retain_mut(|(span, _)| {
        let Some(shift) = containing(*span) else {
            return false;
        };
        if shift.start != shift.old.start {
            shift.relocate(span);
        }
        true
    });
    let mut containing = lookup(&shifts);
    index.occurrences.retain_mut(|occ| {
        let Some(shift) = containing(occ.span) else {
            return false;
        };
        if shift.start != shift.old.start {
            shift.relocate(&mut occ.span);
        }
        if let Some(local) = occ.target_local {
            let id = LocalId(shift.new_local_start + (local.0 - shift.local_start));
            let info = &new.locals[id.0 as usize];
            occ.target_span = if occ.is_def { occ.span } else { info.span };
            if id != local {
                occ.target_local = Some(id);
            }
        } else if let Some(id) = occ.target_def {
            let new_id = match remapped_defs {
                Some(remap) => {
                    let Some(&mapped) = remap.get(&id) else { return false };
                    mapped
                }
                None => id,
            };
            occ.target_span = if occ.is_def {
                occ.span
            } else {
                new.defs[new_id.0 as usize].span
            };
            occ.target_def = Some(new_id);
        }
        true
    });
    Restored {
        kept,
        removed_fn_keys,
        order_preserved,
    }
}

/// Earliest modified indices for prefix-max arrays in [`FileIndex`].
pub(super) struct DirtyFrom {
    pub hover_from: usize,
    pub occ_from: usize,
}

fn remove_sorted_spans<T>(
    items: &mut Vec<T>,
    sorted_spans: &[Span],
    mut get_span: impl FnMut(&T) -> Span,
) -> usize {
    let mut earliest = items.len();
    for ex in sorted_spans.iter().rev() {
        if ex.is_empty() {
            continue;
        }
        let lo = items.partition_point(|x| get_span(x).start < ex.start);
        let len_hi = items[lo..].partition_point(|x| get_span(x).start < ex.end);
        let hi = lo + len_hi;
        if lo == hi {
            continue;
        }
        // Check fast path: every item in lo..hi sits inside [ex.start, ex.end].
        let mut all_inside = true;
        for x in &items[lo..hi] {
            if get_span(x).end > ex.end {
                all_inside = false;
                break;
            }
        }
        if all_inside {
            items.drain(lo..hi);
            earliest = earliest.min(lo);
        } else {
            let mut idx = lo;
            let mut end = hi;
            while idx < end {
                if get_span(&items[idx]).end <= ex.end {
                    items.remove(idx);
                    end -= 1;
                    earliest = earliest.min(idx);
                } else {
                    idx += 1;
                }
            }
        }
    }
    earliest
}

/// Fast path for `same_bindings` edits on pure fn/test modules: uses binary
/// search to remove only `excluded_old_spans` (O(log N + |edited|)) instead of
/// scanning every unchanged hover/occurrence/symbol/scope in the file, and
/// shifts only suffix entries past `old_range.end`.
#[allow(clippy::too_many_arguments)]
pub(super) fn restore_same_bindings(
    index: &mut FileIndex,
    new: &HirModule,
    old_range: std::ops::Range<u32>,
    byte_delta: i64,
    local_delta: i64,
    excluded_old_spans: &[Span],
    changed_defs: &[DefId],
) -> DirtyFrom {
    let mut sorted_spans: Vec<Span> = excluded_old_spans.to_vec();
    if sorted_spans.len() > 1 {
        sorted_spans.sort_unstable_by_key(|s| (s.start, s.end));
        // Coalesce overlapping or nested excluded spans.
        let mut merged: Vec<Span> = Vec::with_capacity(sorted_spans.len());
        for sp in sorted_spans {
            if let Some(last) = merged.last_mut() {
                if sp.start <= last.end {
                    last.end = last.end.max(sp.end);
                    continue;
                }
            }
            merged.push(sp);
        }
        sorted_spans = merged;
    }
    let shift_span = |span: &mut Span| {
        span.start = (i64::from(span.start) + byte_delta) as u32;
        span.end = (i64::from(span.end) + byte_delta) as u32;
    };
    let need_def_refresh = byte_delta != 0 || !changed_defs.is_empty();
    let touch_spans = byte_delta != 0 || local_delta != 0 || !sorted_spans.is_empty();
    if !touch_spans && !need_def_refresh {
        return DirtyFrom {
            hover_from: index.hovers.len(),
            occ_from: index.occurrences.len(),
        };
    }

    // 1. Remove excluded spans in O(log N + |edited|).
    let _ = remove_sorted_spans(&mut index.symbols, &sorted_spans, |s| s.span);
    let hover_from = remove_sorted_spans(&mut index.hovers, &sorted_spans, |h| h.span);
    let _ = remove_sorted_spans(&mut index.scopes, &sorted_spans, |sc| sc.0);
    let mut occ_from = remove_sorted_spans(&mut index.occurrences, &sorted_spans, |o| o.span);

    // 2. Shift suffix spans strictly past `old_range.end` (skip prefix completely!).
    if byte_delta != 0 {
        let sym_split = index.symbols.partition_point(|s| s.span.start < old_range.end);
        for sym in &mut index.symbols[sym_split..] {
            shift_span(&mut sym.span);
            shift_span(&mut sym.selection_span);
        }
        let h_split = index.hovers.partition_point(|h| h.span.start < old_range.end);
        for hover in &mut index.hovers[h_split..] {
            shift_span(&mut hover.span);
        }
        let sc_split = index.scopes.partition_point(|sc| sc.0.start < old_range.end);
        for (span, _) in &mut index.scopes[sc_split..] {
            shift_span(span);
        }
    }

    // 3. Occurrences: if neither spans nor target defs shifted, skip completely!
    let max_changed_def = changed_defs.iter().map(|d| d.0).max();
    let is_changed_def = |id: DefId, set: &Option<HashSet<DefId>>| -> bool {
        max_changed_def.is_some_and(|m| id.0 <= m)
            && set.as_ref().is_some_and(|s| s.contains(&id))
    };
    if byte_delta != 0 || local_delta != 0 {
        let occ_split = index.occurrences.partition_point(|o| o.span.start < old_range.end);
        let changed_def_set: Option<HashSet<DefId>> =
            (!changed_defs.is_empty()).then(|| changed_defs.iter().copied().collect());
        // Refresh prefix occurrences only when they reference a changed def
        // or a suffix def whose declaration shifted by `byte_delta`.
        if need_def_refresh {
            for occ in &mut index.occurrences[..occ_split] {
                if let Some(id) = occ.target_def {
                    if !occ.is_def {
                        if occ.target_span.start >= old_range.end {
                            shift_span(&mut occ.target_span);
                        } else if is_changed_def(id, &changed_def_set) {
                            occ.target_span = new.defs[id.0 as usize].span;
                        }
                    }
                }
            }
        }
        occ_from = occ_from.min(occ_split);
        for occ in &mut index.occurrences[occ_split..] {
            if byte_delta != 0 {
                shift_span(&mut occ.span);
            }
            if let Some(local) = occ.target_local {
                let id = if local_delta != 0 {
                    LocalId((i64::from(local.0) + local_delta) as u32)
                } else {
                    local
                };
                if id != local {
                    occ.target_local = Some(id);
                }
                occ.target_span = if occ.is_def {
                    occ.span
                } else {
                    new.locals[id.0 as usize].span
                };
            } else if let Some(id) = occ.target_def {
                occ.target_span = if occ.is_def {
                    occ.span
                } else if occ.target_span.start >= old_range.end && !is_changed_def(id, &changed_def_set) {
                    let mut sp = occ.target_span;
                    shift_span(&mut sp);
                    sp
                } else {
                    new.defs[id.0 as usize].span
                };
            }
        }
    } else if !changed_defs.is_empty() && !old_range.is_empty() {
        // `byte_delta == 0 && local_delta == 0`: only scan `occurrences` if
        // at least one changed definition actually shifted its span (e.g., two
        // adjacent items trading bytes with net delta 0). Single-item
        // same-length edits keep identical spans and skip the full scan.
        let mut moved_defs: Vec<DefId> = Vec::new();
        for &id in changed_defs {
            let sp = new.defs[id.0 as usize].span;
            if !excluded_old_spans.contains(&sp) {
                moved_defs.push(id);
            }
        }
        if !moved_defs.is_empty() {
            let moved_set: HashSet<DefId> = moved_defs.into_iter().collect();
            for occ in &mut index.occurrences {
                if let Some(id) = occ.target_def {
                    if !occ.is_def && moved_set.contains(&id) {
                        occ.target_span = new.defs[id.0 as usize].span;
                    }
                }
            }
        }
    }
    DirtyFrom {
        hover_from,
        occ_from,
    }
}

/// Variant of [`restore_same_bindings`] that also shifts `target_def` on suffix
/// occurrences when an enum variant or similar item changes `DefId` numbering.
#[allow(clippy::too_many_arguments)]
pub(super) fn restore_patched(
    index: &mut FileIndex,
    new: &HirModule,
    old_range: std::ops::Range<u32>,
    byte_delta: i64,
    local_delta: i64,
    old_def_end: u32,
    def_delta: i64,
    excluded_old_spans: &[Span],
    changed_defs: &[DefId],
) -> DirtyFrom {
    if def_delta == 0 {
        return restore_same_bindings(
            index,
            new,
            old_range,
            byte_delta,
            local_delta,
            excluded_old_spans,
            changed_defs,
        );
    }
    let dirty = restore_same_bindings(
        index,
        new,
        old_range,
        byte_delta,
        local_delta,
        excluded_old_spans,
        changed_defs,
    );
    for occ in &mut index.occurrences {
        if let Some(id) = occ.target_def {
            if id.0 >= old_def_end {
                let shifted = DefId((i64::from(id.0) + def_delta) as u32);
                occ.target_def = Some(shifted);
                if !occ.is_def {
                    occ.target_span = new.defs[shifted.0 as usize].span;
                }
            }
        }
    }
    dirty
}

/// Returns the functions whose complete navigation entries have been restored.
/// The caller has validated unchanged bodies and checked dependencies.
#[allow(clippy::too_many_arguments)]
pub(super) fn restore(
    index: &mut FileIndex,
    old: &HirModule,
    old_text: &str,
    new: &HirModule,
    text: &str,
    reused: &BTreeSet<String>,
    reused_ids: Option<&BTreeSet<DefId>>,
    precomputed_remap: Option<&HashMap<DefId, DefId>>,
    identity_bindings: bool,
) -> Restored {
    // Definition IDs follow declaration order. When bindings are identical,
    // every DefId maps to itself and we skip constructing full-module remap
    // tables and the unmapped-reference scan.
    let owned_remap;
    let remapped_defs: Option<&HashMap<DefId, DefId>> = if identity_bindings {
        None
    } else {
        match precomputed_remap {
            Some(remap) => Some(remap),
            None => match unique_def_remap(old, new) {
                Some(remap) => {
                    owned_remap = remap;
                    Some(&owned_remap)
                }
                None => {
                    return Restored {
                        kept: HashSet::new(),
                        removed_fn_keys: Vec::new(),
                        order_preserved: false,
                    };
                }
            },
        }
    };
    let old_fns: Option<HashMap<DefKey<'_>, &HirFn>> = if identity_bindings {
        None
    } else {
        let mut map = HashMap::with_capacity(old.fns.len());
        for function in old.fns.values() {
            if map.insert(fn_def_key(old, function), function).is_some() {
                return Restored {
                    kept: HashSet::new(),
                    removed_fn_keys: Vec::new(),
                    order_preserved: false,
                };
            }
        }
        Some(map)
    };
    let mut kept = HashSet::with_capacity(reused.len());
    let mut kept_old = HashSet::with_capacity(reused.len());
    let mut shifts = Vec::with_capacity(reused.len());
    let mut constants: Vec<_> = old.consts.values().map(|c| c.span.start).collect();
    constants.sort_unstable();
    for (id, f) in &new.fns {
        let previous = if identity_bindings {
            let Some(prev) = old.fns.get(id) else {
                continue;
            };
            prev
        } else {
            let bkey = fn_def_key(new, f);
            let Some(prev) = old_fns.as_ref().and_then(|map| map.get(&bkey)) else {
                continue;
            };
            *prev
        };
        let span = previous.span;
        let pos = constants.partition_point(|offset| *offset < span.start);
        // Nested constants are indexed independently of their outer function.
        if constants.get(pos).is_some_and(|offset| *offset < span.end)
            || f.local_ids.len() != previous.local_ids.len()
            || span.is_empty()
            || source(old_text, span).is_none()
            || source(old_text, span) != source(text, f.span)
        {
            continue;
        }
        let is_reused = match reused_ids {
            Some(ids) => ids.contains(id),
            None => reused.contains(&fn_key(new, f)),
        };
        if !is_reused {
            continue;
        }
        kept.insert(*id);
        kept_old.insert(previous.def_id);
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
    if let Some(remap) = remapped_defs {
        let unmapped = {
            let mut containing = lookup(&shifts);
            let mut unmapped = HashSet::new();
            for occurrence in &index.occurrences {
                if let Some(shift) = containing(occurrence.span) {
                    if occurrence.target_def.is_some_and(|id| !remap.contains_key(&id)) {
                        unmapped.insert(shift.new_id);
                    }
                }
            }
            unmapped
        };
        if !unmapped.is_empty() {
            let old_by_new: HashMap<DefId, DefId> = shifts
                .iter()
                .filter(|shift| unmapped.contains(&shift.new_id))
                .filter_map(|shift| {
                    let f = new.fns.get(&shift.new_id)?;
                    let prev = old_fns.as_ref()?.get(&fn_def_key(new, f))?;
                    Some((shift.new_id, prev.def_id))
                })
                .collect();
            kept.retain(|id| !unmapped.contains(id));
            for old_id in old_by_new.values() {
                kept_old.remove(old_id);
            }
            shifts.retain(|shift| !unmapped.contains(&shift.new_id));
        }
    }
    let removed_fn_keys: Vec<String> = old
        .fns
        .values()
        .filter(|f| !kept_old.contains(&f.def_id))
        .map(|f| fn_key(old, f))
        .collect();
    apply_shifts(index, new, shifts, kept, removed_fn_keys, remapped_defs)
}
