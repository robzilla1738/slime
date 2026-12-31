//! Navigation belongs to the declaration that produced it. Keep offsets and
//! local ordinals immutable across moves. Only a reader requesting absolute
//! locations needs to project them into the current file generation.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use slime_diagnostics::{FileId, Span};
use slime_hir::{DefId, HirModule, LocalId};

use super::{
    cmp_hover, cmp_occ, cmp_scope, rebuild_hover_max_end, rebuild_occ_max_end, HoverInfo,
    SymbolOccurrence,
};

/// Navigation in file coordinates, exposed by a read of the complete index.
#[derive(Clone, Debug, Default)]
pub struct NavigationRows {
    /// Hover spans ordered by source position.
    pub hovers: Vec<HoverInfo>,
    /// Definitions and references ordered by source position.
    pub occurrences: Vec<SymbolOccurrence>,
    /// Visible local names and types for each scope.
    pub scopes: Vec<(Span, Vec<(String, String)>)>,
    pub(super) hover_max_end: Vec<u32>,
    pub(super) occ_max_end: Vec<u32>,
}

impl NavigationRows {
    fn sort(&mut self) {
        self.hovers.sort_by(cmp_hover);
        self.occurrences.sort_by(cmp_occ);
        self.scopes.sort_by(cmp_scope);
        rebuild_hover_max_end(self, 0);
        rebuild_occ_max_end(self, 0);
    }

    fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        self.hovers
            .iter()
            .map(|h| h.span)
            .chain(self.scopes.iter().map(|s| s.0))
            .chain(self.occurrences.iter().map(|o| o.span))
            .chain(
                self.occurrences
                    .iter()
                    .filter(|o| o.target_local.is_some())
                    .map(|o| o.target_span),
            )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Declaration {
    pub id: DefId,
    pub base: u32,
    width: u32,
    file: FileId,
    pub locals: Range<u32>,
    pub rows: Arc<NavigationRows>,
    // Occurrences address stable slots, so renumbering definitions never
    // changes any occurrence, including references into another declaration.
    pub targets: Vec<DefId>,
    pub relative: bool,
    pub projected: OnceLock<NavigationRows>,
}

impl Declaration {
    pub fn span(&self) -> Span {
        Span {
            file: self.file,
            start: self.base,
            end: self
                .base
                .checked_add(self.width)
                .expect("checked declaration base"),
        }
    }

    pub fn rebase(&mut self, destination: Span) -> Option<()> {
        if self.file != destination.file
            || destination.start.checked_add(self.width)? != destination.end
        {
            return None;
        }
        self.base = destination.start;
        self.projected.take();
        Some(())
    }

    fn project(&self, definitions: &[Span], output: &mut NavigationRows) {
        let position = |mut span: Span| {
            if self.relative {
                span.start = self.base.checked_add(span.start).expect("validated start");
                span.end = self.base.checked_add(span.end).expect("validated end");
            }
            span
        };
        output
            .hovers
            .extend(self.rows.hovers.iter().cloned().map(|mut hover| {
                hover.span = position(hover.span);
                hover
            }));
        output.scopes.extend(
            self.rows
                .scopes
                .iter()
                .map(|(span, items)| (position(*span), items.clone())),
        );
        output
            .occurrences
            .extend(self.rows.occurrences.iter().cloned().map(|mut o| {
                o.span = position(o.span);
                if self.relative {
                    if let Some(local) = o.target_local {
                        let id = self
                            .locals
                            .start
                            .checked_add(local.0)
                            .expect("validated local");
                        o.target_local = Some(LocalId(id));
                        o.target_span = position(o.target_span);
                    } else if let Some(slot) = o.target_def {
                        let id = self.targets[slot.0 as usize];
                        o.target_def = Some(id);
                        o.target_span = if o.is_def {
                            o.span
                        } else {
                            definitions[id.0 as usize]
                        };
                    }
                }
                o
            }));
    }

    fn projected(&self, definitions: &[Span]) -> &NavigationRows {
        self.projected.get_or_init(|| {
            let mut result = NavigationRows::default();
            self.project(definitions, &mut result);
            result.sort();
            result
        })
    }

    pub fn remap_targets(
        &mut self,
        remap: Option<&HashMap<DefId, DefId>>,
        hir: &HirModule,
    ) -> Option<()> {
        for id in &mut self.targets {
            if let Some(mapping) = remap {
                *id = *mapping.get(id)?;
            }
            hir.def(*id)?;
            if hir.is_std_def(*id) {
                return None;
            }
        }
        Some(())
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Navigation {
    pub declarations: Vec<Declaration>,
    definitions: Vec<Span>,
    max_end: Vec<u32>,
    has_unowned: bool,
    all: OnceLock<NavigationRows>,
}

impl Navigation {
    pub fn push(
        &mut self,
        id: DefId,
        span: Span,
        local_range: Option<Range<u32>>,
        mut rows: NavigationRows,
    ) {
        let locals = local_range.unwrap_or_else(|| {
            let mut ids = rows
                .occurrences
                .iter()
                .filter_map(|o| o.target_local.map(|id| id.0));
            let Some(first) = ids.next() else { return 0..0 };
            let (low, high) = ids.fold((first, first), |(lo, hi), id| (lo.min(id), hi.max(id)));
            low..high.checked_add(1).unwrap_or(high)
        });
        // Synthetic and invalid source can have ranges outside the enclosing
        // item. Preserve that generation's exact answers, never relocate it.
        let relative = rows.spans().all(|s| {
            s.file == span.file && s.start >= span.start && s.end >= s.start && s.end <= span.end
        }) && rows.occurrences.iter().all(|o| {
            o.target_local
                .map_or(true, |local| locals.contains(&local.0))
        });
        let mut targets = Vec::new();
        if relative {
            let offset = |s: &mut Span| {
                s.start = s.start.checked_sub(span.start).expect("contained start");
                s.end = s.end.checked_sub(span.start).expect("contained end");
            };
            for h in &mut rows.hovers {
                offset(&mut h.span);
            }
            for (scope, _) in &mut rows.scopes {
                offset(scope);
            }
            let mut slots = HashMap::new();
            for o in &mut rows.occurrences {
                offset(&mut o.span);
                if let Some(local) = &mut o.target_local {
                    local.0 = local.0.checked_sub(locals.start).expect("contained local");
                    offset(&mut o.target_span);
                } else if let Some(id) = o.target_def {
                    let slot = *slots.entry(id).or_insert_with(|| {
                        let slot = DefId(u32::try_from(targets.len()).expect("definition count"));
                        targets.push(id);
                        slot
                    });
                    o.target_def = Some(slot);
                    o.target_span = Span::DUMMY;
                }
            }
        }
        self.declarations.push(Declaration {
            id,
            base: span.start,
            width: span
                .end
                .checked_sub(span.start)
                .expect("ordered declaration range"),
            file: span.file,
            locals,
            rows: Arc::new(rows),
            targets,
            relative,
            projected: OnceLock::new(),
        });
    }

    pub fn finish(&mut self, hir: &HirModule) {
        self.all.take();
        self.definitions.clear();
        self.definitions.extend(hir.defs.iter().map(|d| d.span));
        self.declarations
            .sort_by_key(|d| (d.base, std::cmp::Reverse(d.span().end)));
        self.max_end.clear();
        self.has_unowned = false;
        let mut end = 0;
        for declaration in &mut self.declarations {
            if !declaration.targets.is_empty() {
                declaration.projected.take();
            }
            self.has_unowned |= !declaration.relative;
            end = end.max(declaration.span().end);
            self.max_end.push(end);
        }
    }

    pub fn finish_incremental(
        &mut self,
        hir: &HirModule,
        kept_declarations: usize,
        updated_ids: &[DefId],
        has_preserved: bool,
        byte_delta: i64,
        old_end: u32,
    ) -> bool {
        let file = FileId(hir.id.0);
        if has_preserved || self.has_unowned || self.definitions.len() != hir.defs.len() {
            return false;
        }
        self.all.take();
        if byte_delta != 0 {
            for sp in &mut self.definitions {
                if *sp != Span::DUMMY && sp.file == file && sp.start >= old_end {
                    let s = i64::from(sp.start) + byte_delta;
                    let e = i64::from(sp.end) + byte_delta;
                    if s < 0 || e < s || e > i64::from(u32::MAX) {
                        return false;
                    }
                    sp.start = s as u32;
                    sp.end = e as u32;
                }
            }
        }
        let mut changed_targets = false;
        for &id in updated_ids {
            if let (Some(slot), Some(info)) = (self.definitions.get_mut(id.0 as usize), hir.def(id)) {
                if *slot != info.span {
                    *slot = info.span;
                    changed_targets = true;
                }
            }
        }
        // Any declaration referencing a shifted or resized target definition caches
        // its resolved `target_span` inside `projected`, so invalidate before projecting.
        if byte_delta != 0 || changed_targets {
            for d in &mut self.declarations[..kept_declarations] {
                if !d.targets.is_empty() {
                    d.projected.take();
                }
            }
        }
        // Existing prefix declarations remain sorted by `(base, Reverse(end))`.
        // Insert only the freshly pushed declarations without re-sorting the whole file.
        let tail = self.declarations.split_off(kept_declarations);
        let mut earliest = self.declarations.len();
        for decl in tail {
            self.has_unowned |= !decl.relative;
            let key = (decl.base, std::cmp::Reverse(decl.span().end));
            let pos = self
                .declarations
                .partition_point(|d| (d.base, std::cmp::Reverse(d.span().end)) <= key);
            self.declarations.insert(pos, decl);
            earliest = earliest.min(pos);
        }
        if byte_delta != 0 {
            earliest = 0;
        }
        self.max_end.truncate(earliest);
        let mut end = earliest.checked_sub(1).and_then(|i| self.max_end.get(i).copied()).unwrap_or(0);
        for d in &self.declarations[earliest..] {
            end = end.max(d.span().end);
            self.max_end.push(end);
        }
        true
    }

    pub fn has_unowned(&self) -> bool {
        self.has_unowned
    }

    /// Bulk API for consumers comparing or enumerating the entire file.
    pub fn all(&self) -> &NavigationRows {
        self.all.get_or_init(|| {
            let mut result = NavigationRows::default();
            for declaration in &self.declarations {
                declaration.project(&self.definitions, &mut result);
            }
            result.sort();
            result
        })
    }

    fn containing(&self, offset: u32) -> impl Iterator<Item = &Declaration> {
        let upper = self.declarations.partition_point(|d| d.base <= offset);
        (0..upper)
            .rev()
            .take_while(move |&i| self.max_end[i] > offset)
            .map(|i| &self.declarations[i])
            .filter(move |d| offset < d.span().end)
    }

    #[cfg(test)]
    pub fn declaration_at(&self, offset: u32) -> Option<&Declaration> {
        self.containing(offset).next()
    }

    /// Returns locations matching `key` without materializing/sorting all 1M-line rows.
    pub fn find_by_key(&self, key: &str) -> Vec<crate::index::Location> {
        let mut out = Vec::new();
        for decl in &self.declarations {
            for o in &decl.rows.occurrences {
                if o.key == key {
                    let mut span = o.span;
                    if decl.relative {
                        span.start = decl.base.checked_add(span.start).expect("validated start");
                        span.end = decl.base.checked_add(span.end).expect("validated end");
                    }
                    out.push(crate::index::Location {
                        file: span.file,
                        span,
                    });
                }
            }
        }
        out.sort_unstable_by_key(|l| (l.file.0, l.span.start, l.span.end));
        out
    }

    pub fn at(&self, offset: u32) -> impl Iterator<Item = &NavigationRows> {
        // Out-of-owner synthetic ranges need the complete coordinate index.
        self.has_unowned.then(|| self.all()).into_iter().chain(
            self.containing(offset)
                .filter(|_| !self.has_unowned)
                .map(|d| d.projected(&self.definitions)),
        )
    }

    pub fn can_shift_spans_from(&self, file: FileId, old_end: u32, byte_delta: i64) -> bool {
        if byte_delta == 0 {
            return true;
        }
        if self.has_unowned {
            return false;
        }
        let span_ok = |sp: Span| -> bool {
            sp == Span::DUMMY
                || sp.file != file
                || sp.start < old_end
                || (i64::from(sp.start) + byte_delta >= 0
                    && i64::from(sp.end) + byte_delta <= i64::from(u32::MAX))
        };
        if self.definitions.iter().any(|&sp| !span_ok(sp)) {
            return false;
        }
        for d in &self.declarations {
            if d.file == file && d.base >= old_end {
                let end = d.base.saturating_add(d.width);
                if i64::from(d.base) + byte_delta < 0
                    || i64::from(end) + byte_delta > i64::from(u32::MAX)
                {
                    return false;
                }
            }
        }
        true
    }

    pub fn shift_spans_from(&mut self, file: FileId, old_end: u32, byte_delta: i64) -> bool {
        if byte_delta == 0 {
            return true;
        }
        if !self.can_shift_spans_from(file, old_end, byte_delta) {
            return false;
        }
        self.all.take();
        for sp in &mut self.definitions {
            if *sp != Span::DUMMY && sp.file == file && sp.start >= old_end {
                sp.start = (i64::from(sp.start) + byte_delta) as u32;
                sp.end = (i64::from(sp.end) + byte_delta) as u32;
            }
        }
        self.max_end.clear();
        let mut max_end = 0u32;
        for d in &mut self.declarations {
            d.projected.take();
            if d.file == file && d.base >= old_end {
                d.base = (i64::from(d.base) + byte_delta) as u32;
            }
            max_end = max_end.max(d.base.saturating_add(d.width));
            self.max_end.push(max_end);
        }
        true
    }
}
