use std::collections::{btree_map::Entry, BTreeMap, BTreeSet, BinaryHeap};
use std::rc::Rc;

use crate::ir::{
    BasicBlock, ConstValue, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, LocalId, Type};
use crate::verify::place_type;

mod control_flow;
mod temporary;
mod move_states;
mod liveness;
mod drops;
mod checks;
mod places;
#[cfg(test)]
mod tests;
use move_states::{MoveStateView, MoveStates};
pub use liveness::*;
pub use drops::*;
pub(crate) use control_flow::order_and_cycles;
pub(crate) use checks::*;
pub(crate) use places::*;

#[derive(Clone, Debug, Default)]
pub struct OwnershipReport {
    pub drops_inserted: usize,
    pub critical_edges_split: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StaticProj {
    Field(u32),
    Downcast(u32),
    Element(u32),
    Index(LocalId),
}

fn static_proj_path(projs: &[Projection]) -> Option<Vec<StaticProj>> {
    projs
        .iter()
        .map(|p| match p {
            Projection::Field(i) => Some(StaticProj::Field(*i)),
            Projection::Downcast(v) => Some(StaticProj::Downcast(*v)),
            Projection::Index(_) | Projection::Deref => None,
        })
        .collect()
}

fn static_proj_prefix(projs: &[Projection]) -> Vec<StaticProj> {
    projs
        .iter()
        .map_while(|p| match p {
            Projection::Field(i) => Some(StaticProj::Field(*i)),
            Projection::Downcast(v) => Some(StaticProj::Downcast(*v)),
            Projection::Index(_) | Projection::Deref => None,
        })
        .collect()
}

fn static_paths_conflict(a: &[StaticProj], b: &[StaticProj]) -> bool {
    a.iter().zip(b).all(|(x, y)| x == y)
}

// An index consumes one level of an array even when its value is unknown.
// Moves still require fully static paths. Loans may overlap several elements.
fn loan_path(place: &Place, indices: &[IndexFact]) -> Vec<StaticProj> {
    place.projections.iter().map_while(|p| match p {
        Projection::Field(i) => Some(StaticProj::Field(*i)),
        Projection::Downcast(v) => Some(StaticProj::Downcast(*v)),
        Projection::Index(local) => Some(resolve_index(*local, indices)),
        Projection::Deref => None,
    }).collect()
}

fn resolve_index(local: LocalId, indices: &[IndexFact]) -> StaticProj {
    if let Some(IndexFact::Constant(n)) = indices.get(local.index()) {
        if let Ok(index) = u32::try_from(*n) {
            return StaticProj::Element(index);
        }
    }
    StaticProj::Index(local)
}

fn loan_paths_overlap(a: &[StaticProj], b: &[StaticProj], indices: &[IndexFact]) -> bool {
    let resolve = |p| match p {
        StaticProj::Index(local) => resolve_index(local, indices),
        _ => p,
    };
    a.iter().zip(b).all(|(&x, &y)| match (resolve(x), resolve(y)) {
        (StaticProj::Index(_), _) | (_, StaticProj::Index(_)) => true,
        (x, y) => x == y,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MoveState {
    Uninit,
    Init,
    Moved,
    MaybeMoved,
    PartialMoved(BTreeSet<Vec<StaticProj>>),
    // A nested or dynamic projection was moved. We cannot prove further
    // reads disjoint, but the root still owns its remaining fields.
    PartialUnknown,
}

impl MoveState {
    fn owns_storage(&self) -> bool {
        matches!(self, Self::Init | Self::PartialMoved(_) | Self::PartialUnknown)
    }

    fn join(&self, other: &Self) -> Self {
        if self == other {
            return self.clone();
        }
        match (self, other) {
            (MoveState::Uninit, MoveState::Uninit) => MoveState::Uninit,
            (MoveState::Init, MoveState::Init) => MoveState::Init,
            (MoveState::Moved, MoveState::Moved) => MoveState::Moved,
            (MoveState::Uninit, MoveState::Init) | (MoveState::Init, MoveState::Uninit) => {
                MoveState::MaybeMoved
            }
            (MoveState::MaybeMoved, _) | (_, MoveState::MaybeMoved) => MoveState::MaybeMoved,
            (MoveState::Moved, MoveState::Init) | (MoveState::Init, MoveState::Moved) => {
                MoveState::MaybeMoved
            }
            (MoveState::Moved, MoveState::Uninit) | (MoveState::Uninit, MoveState::Moved) => {
                MoveState::Moved
            }
            (Self::PartialUnknown, other) | (other, Self::PartialUnknown) => {
                if other.owns_storage() { Self::PartialUnknown } else { Self::MaybeMoved }
            }
            (MoveState::PartialMoved(a), MoveState::PartialMoved(b)) => {
                MoveState::PartialMoved(a.union(b).cloned().collect())
            }
            (MoveState::PartialMoved(a), MoveState::Init)
            | (MoveState::Init, MoveState::PartialMoved(a)) => MoveState::PartialMoved(a.clone()),
            (MoveState::PartialMoved(_), MoveState::Moved)
            | (MoveState::Moved, MoveState::PartialMoved(_))
            | (MoveState::PartialMoved(_), MoveState::Uninit)
            | (MoveState::Uninit, MoveState::PartialMoved(_)) => MoveState::MaybeMoved,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundVal {
    Const(u64),
    Local(LocalId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BorrowRange {
    start: Option<BoundVal>,
    end: Option<BoundVal>,
}

impl BorrowRange {
    fn overlaps(self, other: Self) -> bool {
        let empty = |r: Self| match (r.start, r.end) {
            (Some(BoundVal::Const(a)), Some(BoundVal::Const(b))) => a == b,
            (Some(BoundVal::Local(a)), Some(BoundVal::Local(b))) => a == b,
            _ => false,
        };
        let precedes = |hi: Option<BoundVal>, lo: Option<BoundVal>| match (hi, lo) {
            (Some(BoundVal::Const(a)), Some(BoundVal::Const(b))) => a <= b,
            (Some(BoundVal::Local(a)), Some(BoundVal::Local(b))) => a == b,
            _ => false,
        };
        !(empty(self) || empty(other) || precedes(self.end, other.start) || precedes(other.end, self.start))
    }
}

fn ranges_overlap(a: Option<BorrowRange>, b: Option<BorrowRange>) -> bool {
    match (a, b) {
        (Some(ra), Some(rb)) => ra.overlaps(rb),
        _ => true,
    }
}

fn col_fields_overlap(a: Option<&[u32]>, b: Option<&[u32]>) -> bool {
    match (a, b) {
        (Some(xs), Some(ys)) => xs.iter().any(|x| ys.contains(x)),
        _ => true,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveBorrow {
    borrower: LocalId,
    borrower_path: Vec<StaticProj>,
    target: Place,
    mutable: bool,
    is_view: bool,
    range: Option<BorrowRange>,
    col_fields: Option<Vec<u32>>,
    span: Span,
}

impl ActiveBorrow {
    // Distinct sites can impose the same obligation. Retain the first site's
    // span for diagnostics without multiplying the flow facts around a loop.
    fn same_obligation(&self, other: &Self) -> bool {
        self.borrower == other.borrower
            && self.borrower_path == other.borrower_path
            && self.target == other.target
            && self.mutable == other.mutable
            && self.is_view == other.is_view
            && self.range == other.range
            && self.col_fields == other.col_fields
    }
}

// A borrow captures its index at creation. A fact at the point of use is
// insufficient if an assignment or mutable alias could have changed that
// index in between. Collect only whole-function, single-definition facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexFact {
    Unseen,
    Constant(u64),
    Dynamic,
}

impl IndexFact {
    fn define(&mut self, stmt: &Statement) {
        let value = match (*self, stmt) {
            (Self::Unseen, Statement::Assign { rvalue: Rvalue::Use(Operand::Const(c)), .. }) => {
                const_to_u64(c)
            }
            _ => None,
        };
        *self = value.map_or(Self::Dynamic, Self::Constant);
    }
}

fn const_to_u64(c: &ConstValue) -> Option<u64> {
    match c {
        ConstValue::U32(n) => Some(u64::from(*n)),
        ConstValue::U64(n) => Some(*n),
        ConstValue::I32(n) => u64::try_from(*n).ok(),
        ConstValue::I64(n) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn operand_bound(op: &Operand, indices: &[IndexFact], single_def: &[bool]) -> Option<BoundVal> {
    match op {
        Operand::Const(c) => const_to_u64(c).map(BoundVal::Const),
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
            if let Some(IndexFact::Constant(v)) = indices.get(p.local.index()) {
                Some(BoundVal::Const(*v))
            } else if single_def.get(p.local.index()).copied().unwrap_or(false) {
                Some(BoundVal::Local(p.local))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FlowState<'a> {
    indices: &'a [IndexFact],
    single_def: &'a [bool],
    moves: MoveStates,
    borrows: Rc<BTreeMap<LocalId, Vec<ActiveBorrow>>>,
    // Monotone filters. Expired loans may cause an extra scan but a live
    // loan always has its target and dynamic bounds recorded.
    targets: Rc<BTreeSet<LocalId>>,
    bounds: Rc<BTreeSet<LocalId>>,
    heap_allocs: Rc<BTreeSet<LocalId>>,
}

impl<'a> FlowState<'a> {
    fn conflicts(&self, a: &Place, b: &Place) -> bool {
        places_conflict_with_indices(a, b, self.indices)
    }

    fn borrows_for(&self, local: LocalId) -> &[ActiveBorrow] {
        self.borrows.get(&local).map_or(&[], Vec::as_slice)
    }

    fn remove_borrow(&mut self, local: LocalId) {
        if self.borrows.contains_key(&local) {
            Rc::make_mut(&mut self.borrows).remove(&local);
        }
    }

    fn set_borrows(&mut self, local: LocalId, loans: Vec<ActiveBorrow>) {
        if !loans.is_empty() {
            Rc::make_mut(&mut self.borrows).insert(local, loans);
        }
    }

    fn set_heap_alloc(&mut self, local: LocalId) {
        if !self.heap_allocs.contains(&local) {
            Rc::make_mut(&mut self.heap_allocs).insert(local);
        }
    }

    fn remove_heap_alloc(&mut self, local: LocalId) {
        if self.heap_allocs.contains(&local) {
            Rc::make_mut(&mut self.heap_allocs).remove(&local);
        }
    }

    fn projected_loans<'b>(&'b self, source: &Place) -> impl Iterator<Item = (&'b ActiveBorrow, &'b [StaticProj])> {
        let path = loan_path(source, self.indices);
        self.borrows_for(source.local).iter().filter_map(move |loan| {
            if !loan_paths_overlap(&loan.borrower_path, &path, self.indices) {
                return None;
            }
            let suffix = loan.borrower_path.get(path.len()..).unwrap_or_default();
            Some((loan, suffix))
        })
    }

    // Reborrowing a source that is itself a reference, view or borrowed row
    // inherits every root obligation. The new borrow's own mode decides what
    // access it grants through those origins.
    fn inherit_loans(
        &self,
        borrower: LocalId,
        source: &Place,
        mutable: bool,
        is_view: bool,
        out: &mut Vec<ActiveBorrow>,
    ) {
        for (loan, _) in self.projected_loans(source) {
            let mut inherited = ActiveBorrow {
                borrower,
                borrower_path: Vec::new(),
                ..loan.clone()
            };
            inherited.mutable = mutable;
            if loan.is_view && source.projections.len() > loan.borrower_path.len() {
                inherited.is_view = is_view;
            }
            out.push(inherited);
        }
    }

    fn write_loans(&mut self, local: LocalId, path: &[StaticProj], incoming: Vec<ActiveBorrow>) {
        // An unknown index may leave every old element intact on some path.
        if !path.iter().any(|p| matches!(p, StaticProj::Index(_))) {
            let needs_prune = self
                .borrows
                .get(&local)
                .is_some_and(|loans| loans.iter().any(|loan| loan.borrower_path.starts_with(path)));
            if needs_prune {
                if let Entry::Occupied(mut entry) = Rc::make_mut(&mut self.borrows).entry(local) {
                    entry.get_mut().retain(|loan| !loan.borrower_path.starts_with(path));
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        }
        if !incoming.is_empty() {
            let loans = Rc::make_mut(&mut self.borrows).entry(local).or_default();
            for mut loan in incoming {
                loan.borrower = local;
                loan.borrower_path.splice(..0, path.iter().copied());
                if !loans.iter().any(|existing| existing.same_obligation(&loan)) {
                    loans.push(loan);
                }
            }
        }
    }

    fn loans_on(&self, target: LocalId) -> impl Iterator<Item = &ActiveBorrow> {
        self.targets.get(&target).into_iter()
            .flat_map(|_| self.borrows.values().flatten())
            .filter(move |loan| loan.target.local == target)
    }

    fn record_sources(&mut self, loans: &[ActiveBorrow]) {
        for loan in loans {
            if !self.targets.contains(&loan.target.local) {
                Rc::make_mut(&mut self.targets).insert(loan.target.local);
            }
            if let Some(range) = loan.range {
                for bound in [range.start, range.end] {
                    if let Some(BoundVal::Local(local)) = bound {
                        if !self.bounds.contains(&local) {
                            Rc::make_mut(&mut self.bounds).insert(local);
                        }
                    }
                }
            }
        }
    }

    fn entry_for(func: &Function, indices: &'a [IndexFact], single_def: &'a [bool]) -> Self {
        let moves = MoveStates::entry(func.locals.len(), func.param_count);
        Self {
            indices,
            single_def,
            moves,
            borrows: Rc::new(BTreeMap::new()),
            targets: Rc::new(BTreeSet::new()),
            bounds: Rc::new(BTreeSet::new()),
            heap_allocs: Rc::new(BTreeSet::new()),
        }
    }

    // Only dataflow facts can change. The index and definition tables
    // belong to the function and are shared by every incoming edge.
    fn join_from(&mut self, other: &Self) -> bool {
        debug_assert!(std::ptr::eq(self.indices, other.indices));
        debug_assert!(std::ptr::eq(self.single_def, other.single_def));
        let mut changed = self.moves.join_from(&other.moves);
        if !Rc::ptr_eq(&self.targets, &other.targets) && !other.targets.is_empty() {
            if self.targets.is_empty() {
                self.targets = Rc::clone(&other.targets);
            } else if other.targets.iter().any(|l| !self.targets.contains(l)) {
                Rc::make_mut(&mut self.targets).extend(other.targets.iter().copied());
            }
        }
        if !Rc::ptr_eq(&self.bounds, &other.bounds) && !other.bounds.is_empty() {
            if self.bounds.is_empty() {
                self.bounds = Rc::clone(&other.bounds);
            } else if other.bounds.iter().any(|l| !self.bounds.contains(l)) {
                Rc::make_mut(&mut self.bounds).extend(other.bounds.iter().copied());
            }
        }
        if !Rc::ptr_eq(&self.borrows, &other.borrows) && !other.borrows.is_empty() {
            if self.borrows.is_empty() {
                self.borrows = Rc::clone(&other.borrows);
                changed = true;
            } else {
                for (&local, incoming) in other.borrows.iter() {
                    let missing = match self.borrows.get(&local) {
                        None => true,
                        Some(loans) => incoming
                            .iter()
                            .any(|loan| !loans.iter().any(|existing| existing.same_obligation(loan))),
                    };
                    if !missing {
                        continue;
                    }
                    let loans = Rc::make_mut(&mut self.borrows).entry(local).or_default();
                    for loan in incoming {
                        if !loans.iter().any(|existing| existing.same_obligation(loan)) {
                            loans.push(loan.clone());
                            changed = true;
                        }
                    }
                }
            }
        }
        if !Rc::ptr_eq(&self.heap_allocs, &other.heap_allocs) && !other.heap_allocs.is_empty() {
            if self.heap_allocs.is_empty() {
                self.heap_allocs = Rc::clone(&other.heap_allocs);
                changed = true;
            } else if other.heap_allocs.iter().any(|l| !self.heap_allocs.contains(l)) {
                let dst = Rc::make_mut(&mut self.heap_allocs);
                for &local in other.heap_allocs.iter() {
                    changed |= dst.insert(local);
                }
            }
        }
        changed
    }
}
