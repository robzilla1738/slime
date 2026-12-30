//! Move previous navigation entries only for byte-identical function sources.
//! Even a comment within a function requires re-indexing its internal positions.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use slime_diagnostics::Span;
use slime_hir::{DefId, HirFn, HirModule, LocalId};

use super::{FileIndex, SymbolKind};
use crate::hash::{fn_def_key, fn_key, unique_def_remap, DefKey};

#[derive(Clone)]
struct Shift {
    old: Span,
    new: Span,
    old_id: DefId,
    new_id: DefId,
    old_locals: Range<u32>,
    new_locals: Range<u32>,
}

impl Shift {
    /// Rebase `span` from this declaration's old source range to its new range.
    /// Positions are stored relative to the owning declaration; every step is checked.
    fn relocate(&self, span: Span) -> Option<Span> {
        if span.start < self.old.start || span.end < span.start || span.end > self.old.end {
            return None;
        }
        let rel_start = span.start.checked_sub(self.old.start)?;
        let rel_end = span.end.checked_sub(self.old.start)?;
        let start = self.new.start.checked_add(rel_start)?;
        let end = self.new.start.checked_add(rel_end)?;
        (end <= self.new.end).then_some(Span { file: span.file, start, end })
    }

    fn map_local(&self, local: LocalId) -> Option<LocalId> {
        if local.0 < self.old_locals.start || local.0 >= self.old_locals.end {
            return None;
        }
        let rel = local.0.checked_sub(self.old_locals.start)?;
        let id = self.new_locals.start.checked_add(rel)?;
        (id < self.new_locals.end).then_some(LocalId(id))
    }
}

/// Parent shift for each entry when spans are nested (for example a block-local
/// function inside its enclosing function). `shifts` must be sorted by
/// `(old.start, Reverse(old.end))`, so an outer declaration precedes any nested one.
fn shift_parents(shifts: &[Shift]) -> Vec<Option<usize>> {
    let mut parents = vec![None; shifts.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (index, shift) in shifts.iter().enumerate() {
        while let Some(&top) = stack.last() {
            let outer = &shifts[top];
            if outer.old.start <= shift.old.start && outer.old.end >= shift.old.end {
                break;
            }
            stack.pop();
        }
        parents[index] = stack.last().copied();
        stack.push(index);
    }
    parents
}

/// Hover and occurrence entries are ordered by length, then offset.
/// Most consecutive entries belong to the same or the next function.
/// Jump by binary search when crossing gaps or starting a new length.
/// Nested declarations overlap their container, so a span that misses the
/// latest-starting candidate walks its enclosing declarations.
fn lookup<'a>(shifts: &'a [Shift]) -> impl FnMut(Span) -> Option<&'a Shift> {
    let parents = shift_parents(shifts);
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
        let mut candidate = pos.checked_sub(1)?;
        loop {
            let shift = &shifts[candidate];
            if span.start >= shift.old.start && span.end <= shift.old.end {
                return Some(shift);
            }
            candidate = parents[candidate]?;
        }
    }
}

fn source(text: &str, span: Span) -> Option<&str> {
    text.get(span.start as usize..span.end as usize)
}

/// Old local range paired with the shift that owns it and the enclosing range.
type LocalOwner = (u32, u32, usize, Option<usize>);

/// Old local ranges sorted by start offset, paired with the shift that owns them.
/// A block-local function's locals are nested inside the enclosing function's range.
fn local_owners(shifts: &[Shift]) -> Vec<LocalOwner> {
    let mut owners: Vec<(u32, u32, usize)> = shifts
        .iter()
        .enumerate()
        .filter(|(_, shift)| shift.old_locals.start < shift.old_locals.end)
        .map(|(index, shift)| (shift.old_locals.start, shift.old_locals.end, index))
        .collect();
    owners.sort_unstable_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
    let mut parents = vec![None; owners.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (index, &(start, end, _)) in owners.iter().enumerate() {
        while let Some(&top) = stack.last() {
            let (outer_start, outer_end, _) = owners[top];
            if outer_start <= start && outer_end >= end {
                break;
            }
            stack.pop();
        }
        parents[index] = stack.last().copied();
        stack.push(index);
    }
    owners
        .into_iter()
        .zip(parents)
        .map(|((start, end, index), parent)| (start, end, index, parent))
        .collect()
}

/// Finds the innermost declaration that owns `local`.
fn owner_of(owners: &[LocalOwner], local: LocalId) -> Option<usize> {
    let pos = owners.partition_point(|&(start, _, _, _)| start <= local.0);
    let mut candidate = pos.checked_sub(1)?;
    loop {
        let &(start, end, index, parent) = owners.get(candidate)?;
        if local.0 >= start && local.0 < end {
            return Some(index);
        }
        candidate = parent?;
    }
}

fn failed_shifts(
    index: &FileIndex,
    shifts: &[Shift],
    new: &HirModule,
) -> HashSet<DefId> {
    let mut failed = HashSet::new();
    let mut shifts_by_old = HashMap::with_capacity(shifts.len());
    for (i, shift) in shifts.iter().enumerate() {
        shifts_by_old.insert((shift.old.start, shift.old.end), i);
    }

    let mut containing = lookup(shifts);
    for symbol in &index.symbols {
        if symbol.kind != SymbolKind::Function {
            continue;
        }
        if let Some(&si) = shifts_by_old.get(&(symbol.span.start, symbol.span.end)) {
            let shift = &shifts[si];
            let valid = new.fns.get(&shift.new_id).is_some_and(|f| {
                f.owner.is_none() && f.trait_id.is_none() && symbol.name == f.name
            }) && shift.relocate(symbol.selection_span).is_some();
            if !valid {
                failed.insert(shift.new_id);
            }
        } else if let Some(shift) = containing(symbol.span) {
            failed.insert(shift.new_id);
        }
    }

    failed
}

pub(super) struct Restored {
    pub kept: HashSet<DefId>,
    /// Semantic keys of `old.fns` entries not retained in `kept`.
    pub removed_fn_keys: Vec<String>,
    /// True when shifted functions preserved relative source order, so retained
    /// symbols stay sorted without a full sort.
    pub order_preserved: bool,
}

/// Lightweight snapshot of the prior HIR needed to relocate navigation entries
/// after `slime_hir::relower_module` mutates `old` in place.
pub(crate) struct PrevIndexSnapshot {
    pub fns: HashMap<DefId, (Span, Range<u32>, String)>,
    pub const_starts: Vec<u32>,
    pub non_fn_keys: Vec<String>,
}

impl PrevIndexSnapshot {
    pub(crate) fn capture(old: &HirModule) -> Self {
        let mut const_starts: Vec<u32> = old
            .consts
            .values()
            .filter(|c| !old.is_std_def(c.def_id))
            .map(|c| c.span.start)
            .collect();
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
            if !old.is_std_def(s.def_id) {
                non_fn_keys.push(format!("struct:{}", s.name));
            }
        }
        for e in old.enums.values() {
            if !old.is_std_def(e.def_id) {
                non_fn_keys.push(format!("enum:{}", e.name));
            }
        }
        for t in old.traits.values() {
            if !old.is_std_def(t.def_id) {
                non_fn_keys.push(format!("trait:{}", t.name));
            }
        }
        for ta in old.type_aliases.values() {
            if !old.is_std_def(ta.def_id) {
                non_fn_keys.push(format!("type:{}", ta.name));
            }
        }
        for c in old.consts.values() {
            if !old.is_std_def(c.def_id) {
                non_fn_keys.push(format!("const:{}", c.name));
            }
        }
        for t in &old.tests {
            non_fn_keys.push(format!("test:{}", t.name));
        }
        let fns = old
            .fns
            .iter()
            .filter(|(id, _)| !old.is_std_def(**id))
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
    let mut shifts = Vec::with_capacity(reused.len());
    for (id, f) in &new.fns {
        if new.is_std_def(*id) {
            continue;
        }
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
        shifts.push(Shift {
            old: *span,
            new: f.span,
            old_id: *id,
            new_id: *id,
            old_locals: local_ids.clone(),
            new_locals: f.local_ids.clone(),
        });
    }
    shifts.sort_unstable_by_key(|shift| (shift.old.start, std::cmp::Reverse(shift.old.end)));
    let old_keys: Vec<(DefId, String)> = prev
        .fns
        .iter()
        .map(|(&id, (_, _, key))| (id, key.clone()))
        .collect();
    apply_shifts(index, new, shifts, kept, old_keys, None)
}

fn apply_shifts(
    index: &mut FileIndex,
    new: &HirModule,
    shifts: Vec<Shift>,
    kept: HashSet<DefId>,
    old_fn_keys: Vec<(DefId, String)>,
    remapped_defs: Option<&HashMap<DefId, DefId>>,
) -> Restored {
    let mut failed = failed_shifts(index, &shifts, new);
    // The builder groups entries by their real owner, including nested functions.
    // A failed mapping drops just that declaration, leaving the builder to
    // index it anew. No absolute row needs to be read here.
    let by_id: HashMap<_, _> = shifts.iter().map(|s| (s.old_id, s)).collect();
    let owners = local_owners(&shifts);
    index.navigation.declarations.retain_mut(|d| {
        let Some(shift) = by_id.get(&d.id) else { return false };
        if failed.contains(&shift.new_id) {
            return false;
        }
        let local_base = LocalId(d.locals.start);
        let valid_locals = d.locals == shift.old_locals && (d.locals.is_empty()
            || owner_of(&owners, local_base).is_some_and(|index| {
                shifts[index].map_local(local_base) == Some(LocalId(shift.new_locals.start))
            }));
        if !d.relative || d.span() != shift.old || d.rebase(shift.new).is_none()
            || !valid_locals || d.remap_targets(remapped_defs, new).is_none()
        {
            failed.insert(shift.new_id);
            return false;
        }
        d.id = shift.new_id;
        d.locals = shift.new_locals.clone();
        true
    });
    let shifts: Vec<Shift> = shifts
        .into_iter()
        .filter(|shift| !failed.contains(&shift.new_id))
        .collect();
    let kept: HashSet<DefId> = kept
        .into_iter()
        .filter(|id| !failed.contains(id))
        .collect();
    let kept_old: HashSet<DefId> = shifts.iter().map(|shift| shift.old_id).collect();
    let removed_fn_keys: Vec<String> = old_fn_keys
        .into_iter()
        .filter(|(old_id, _)| !kept_old.contains(old_id))
        .map(|(_, key)| key)
        .collect();

    let order_preserved = shifts
        .windows(2)
        .all(|pair| pair[0].old.start < pair[1].old.start && pair[0].new.start < pair[1].new.start);
    let mut shifts_by_old = HashMap::with_capacity(shifts.len());
    for (i, shift) in shifts.iter().enumerate() {
        shifts_by_old.insert((shift.old.start, shift.old.end), i);
    }

    index.symbols.retain_mut(|sym| {
        if sym.kind != SymbolKind::Function {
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
        let Some(span) = shift.relocate(sym.span) else {
            return false;
        };
        let Some(selection_span) = shift.relocate(sym.selection_span) else {
            return false;
        };
        sym.span = span;
        sym.selection_span = selection_span;
        true
    });

    Restored { kept, removed_fn_keys, order_preserved }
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

fn checked_shift(value: u32, delta: i64) -> Option<u32> {
    u32::try_from(i64::from(value).checked_add(delta)?).ok()
}

fn checked_shift_span(span: &mut Span, delta: i64) -> bool {
    let (Some(start), Some(end)) = (
        checked_shift(span.start, delta),
        checked_shift(span.end, delta),
    ) else {
        return false;
    };
    span.start = start;
    span.end = end;
    true
}

/// Replace edited declarations and translate only the bases of later ones.
/// A malformed old span or missing binding forces a fresh index.
pub(super) fn restore_same_bindings(
    index: &mut FileIndex,
    _new: &HirModule,
    old_range: std::ops::Range<u32>,
    byte_delta: i64,
    local_delta: i64,
    excluded_old_spans: &[Span],
    preserved: &[(Span, Span)],
) -> Option<()> {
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
    remove_sorted_spans(&mut index.symbols, &sorted_spans, |s| s.span);
    let has_unowned = index.navigation.has_unowned();
    let declarations = &mut index.navigation.declarations;
    remove_sorted_spans(declarations, &sorted_spans, |d| d.span());
    if byte_delta != 0 {
        let start = index.symbols.partition_point(|s| s.span.start < old_range.end);
        for symbol in &mut index.symbols[start..] {
            if !checked_shift_span(&mut symbol.span, byte_delta)
                || !checked_shift_span(&mut symbol.selection_span, byte_delta)
            {
                return None;
            }
        }
    }
    for &(old, updated) in preserved {
        let i = index.symbols.partition_point(|s| s.span.start < old.start);
        if let Some(symbol) = index.symbols.get_mut(i).filter(|s| s.span == old) {
            symbol.span = updated;
            symbol.selection_span = updated;
        }
    }
    if byte_delta == 0 && local_delta == 0 && preserved.is_empty() && !has_unowned {
        return Some(());
    }
    if has_unowned {
        return None;
    }
    if !preserved.is_empty() {
        for &(old, updated) in preserved {
            let di = declarations.partition_point(|d| d.base < old.start);
            if let Some(d) = declarations.get_mut(di).filter(|d| d.span() == old) {
                d.projected.take();
                d.rebase(updated)?;
            } else {
                return None;
            }
        }
    }
    if byte_delta != 0 || local_delta != 0 {
        let start = declarations.partition_point(|d| d.base < old_range.end);
        for declaration in &mut declarations[start..] {
            if !declaration.relative {
                return None;
            }
            declaration.projected.take();
            if byte_delta != 0 {
                let mut shifted = declaration.span();
                if !checked_shift_span(&mut shifted, byte_delta) {
                    return None;
                }
                declaration.rebase(shifted)?;
            }
            if local_delta != 0 && !declaration.locals.is_empty() {
                declaration.locals = checked_shift(declaration.locals.start, local_delta)?
                    ..checked_shift(declaration.locals.end, local_delta)?;
            }
        }
    }
    Some(())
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
    let empty = || Restored {
        kept: HashSet::new(),
        removed_fn_keys: Vec::new(),
        order_preserved: false,
    };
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
                None => return empty(),
            },
        }
    };
    let old_fns: Option<HashMap<DefKey<'_>, &HirFn>> = if identity_bindings {
        None
    } else {
        let mut map = HashMap::with_capacity(old.fns.len());
        for function in old.fns.values() {
            if old.is_std_def(function.def_id) {
                continue;
            }
            if map.insert(fn_def_key(old, function), function).is_some() {
                return empty();
            }
        }
        Some(map)
    };
    let mut kept = HashSet::with_capacity(reused.len());
    let mut shifts = Vec::with_capacity(reused.len());
    let mut constants: Vec<_> = old
        .consts
        .values()
        .filter(|c| !old.is_std_def(c.def_id))
        .map(|c| c.span.start)
        .collect();
    constants.sort_unstable();
    for (id, f) in &new.fns {
        if new.is_std_def(*id) {
            continue;
        }
        let previous = if identity_bindings {
            let Some(prev) = old.fns.get(id) else {
                continue;
            };
            if old.is_std_def(prev.def_id) {
                continue;
            }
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
        shifts.push(Shift {
            old: span,
            new: f.span,
            old_id: previous.def_id,
            new_id: *id,
            old_locals: previous.local_ids.clone(),
            new_locals: f.local_ids.clone(),
        });
    }
    shifts.sort_unstable_by_key(|shift| (shift.old.start, std::cmp::Reverse(shift.old.end)));
    let old_keys: Vec<(DefId, String)> = old
        .fns
        .values()
        .filter(|f| !old.is_std_def(f.def_id))
        .map(|f| (f.def_id, fn_key(old, f)))
        .collect();
    apply_shifts(index, new, shifts, kept, old_keys, remapped_defs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shift(old_start: u32, old_end: u32, new_start: u32, new_end: u32) -> Shift {
        Shift {
            old: Span::new(slime_diagnostics::FileId(0), old_start, old_end),
            new: Span::new(slime_diagnostics::FileId(0), new_start, new_end),
            old_id: DefId(0),
            new_id: DefId(0),
            old_locals: 10..12,
            new_locals: 20..22,
        }
    }

    #[test]
    fn relocation_uses_declaration_relative_positions_and_rejects_outside_spans() {
        let s = shift(100, 200, 500, 600);
        let moved = s
            .relocate(Span::new(slime_diagnostics::FileId(0), 110, 120))
            .expect("contained span");
        assert_eq!(moved, Span::new(slime_diagnostics::FileId(0), 510, 520));
        assert!(s.relocate(Span::new(slime_diagnostics::FileId(0), 99, 120)).is_none());
        assert!(s.relocate(Span::new(slime_diagnostics::FileId(0), 110, 201)).is_none());
        assert!(s
            .relocate(Span { file: slime_diagnostics::FileId(0), start: 120, end: 110 })
            .is_none());
    }

    #[test]
    fn nested_local_ranges_resolve_their_innermost_owner() {
        let mut outer = shift(0, 100, 200, 300);
        outer.old_locals = 0..5;
        outer.new_locals = 10..15;
        let mut inner = shift(20, 50, 220, 250);
        inner.old_locals = 1..2;
        inner.new_locals = 11..12;
        let shifts = vec![outer, inner];
        let owners = local_owners(&shifts);
        assert_eq!(owner_of(&owners, LocalId(0)), Some(0));
        assert_eq!(owner_of(&owners, LocalId(1)), Some(1));
        assert_eq!(owner_of(&owners, LocalId(4)), Some(0));
        assert_eq!(owner_of(&owners, LocalId(5)), None);
    }

    #[test]
    fn shifted_bases_and_local_ids_use_checked_arithmetic() {
        let overflowing = shift(0, 10, u32::MAX - 3, u32::MAX);
        assert!(overflowing
            .relocate(Span::new(slime_diagnostics::FileId(0), 5, 8))
            .is_none());
        let locals = shift(0, 100, 0, 100);
        assert_eq!(locals.map_local(LocalId(10)), Some(LocalId(20)));
        assert_eq!(locals.map_local(LocalId(11)), Some(LocalId(21)));
        assert!(locals.map_local(LocalId(9)).is_none());
        assert!(locals.map_local(LocalId(12)).is_none());

        let mut near_max = shift(0, 10, 0, 10);
        near_max.new_locals = u32::MAX - 1..u32::MAX;
        assert!(near_max.map_local(LocalId(11)).is_none());

        assert_eq!(checked_shift(5, 3), Some(8));
        assert_eq!(checked_shift(5, -5), Some(0));
        assert_eq!(checked_shift(5, -6), None);
        assert_eq!(checked_shift(u32::MAX, 1), None);
        let mut span = Span::new(slime_diagnostics::FileId(0), 1, 4);
        assert!(!checked_shift_span(&mut span, -2));
        assert_eq!(span, Span::new(slime_diagnostics::FileId(0), 1, 4));
    }
}
