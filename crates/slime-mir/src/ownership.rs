use std::collections::{btree_map::Entry, BTreeMap, BTreeSet, BinaryHeap};
use std::rc::Rc;

use crate::ir::{
    BasicBlock, ConstValue, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, LocalId, Type};
use crate::verify::place_type;

#[path = "control_flow.rs"]
mod control_flow;
#[path = "temporary.rs"]
mod temporary;
#[path = "move_states.rs"]
mod move_states;
use move_states::{MoveStateView, MoveStates};

#[derive(Clone, Debug, Default)]
pub struct OwnershipReport {
    pub drops_inserted: usize,
    pub critical_edges_split: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum StaticProj {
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
enum MoveState {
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
enum BoundVal {
    Const(u64),
    Local(LocalId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BorrowRange {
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
struct ActiveBorrow {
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
enum IndexFact {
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
struct FlowState<'a> {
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

/// Checks whether two memory places can overlap/alias.
/// Distinct static struct/tuple fields and distinct enum downcast variants are disjoint.
/// Dynamic array indices conservatively overlap.
pub fn places_conflict(a: &Place, b: &Place) -> bool {
    places_conflict_with_indices(a, b, &[])
}

fn places_conflict_with_indices(a: &Place, b: &Place, indices: &[IndexFact]) -> bool {
    if a.local != b.local {
        return false;
    }
    for (pa, pb) in a.projections.iter().zip(&b.projections) {
        match (pa, pb) {
            (Projection::Field(i), Projection::Field(j)) if i != j => return false,
            (Projection::Downcast(v1), Projection::Downcast(v2)) if v1 != v2 => return false,
            (Projection::Field(i), Projection::Field(j)) if i == j => {}
            (Projection::Downcast(v1), Projection::Downcast(v2)) if v1 == v2 => {}
            (Projection::Deref, Projection::Deref) => {}
            (Projection::Index(i), Projection::Index(j)) => {
                if let (Some(IndexFact::Constant(a)), Some(IndexFact::Constant(b))) =
                    (indices.get(i.index()), indices.get(j.index()))
                {
                    if a != b { return false; }
                }
                // Even for a possibly equal index, distinct fields below it
                // (e.g. rows[i].x and rows[j].y) still cannot overlap.
            }
            _ => return true,
        }
    }
    true
}

fn operand_places(op: &Operand, out: &mut Vec<Place>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => out.push(p.clone()),
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct LocalBitSet {
    words: Vec<u64>,
    // Most blocks have only a handful of live locals. Record which words
    // contain any so a CFG edge need not visit every word in the function.
    occupied: Vec<u64>,
}

impl LocalBitSet {
    fn with_len(bits: usize) -> Self {
        let words = bits.div_ceil(64);
        Self {
            words: vec![0; words],
            occupied: vec![0; words.div_ceil(64)],
        }
    }

    fn clear(&mut self) {
        self.words.fill(0);
        self.occupied.fill(0);
    }

    fn contains(&self, bit: usize) -> bool {
        self.words
            .get(bit / 64)
            .is_some_and(|w| (w & (1u64 << (bit % 64))) != 0)
    }

    fn insert(&mut self, bit: usize) -> bool {
        let index = bit / 64;
        let word = &mut self.words[index];
        let mask = 1u64 << (bit % 64);
        let was_unset = (*word & mask) == 0;
        *word |= mask;
        self.occupied[index / 64] |= 1 << (index % 64);
        was_unset
    }

    fn remove(&mut self, bit: usize) {
        let index = bit / 64;
        if let Some(word) = self.words.get_mut(index) {
            *word &= !(1u64 << (bit % 64));
            if *word == 0 {
                self.occupied[index / 64] &= !(1 << (index % 64));
            }
        }
    }

    fn union_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (group, &mask) in other.occupied.iter().enumerate() {
            self.occupied[group] |= mask;
            let mut bits = mask;
            while bits != 0 {
                let index = group * 64 + bits.trailing_zeros() as usize;
                let dst = &mut self.words[index];
                let next = *dst | other.words[index];
                changed |= next != *dst;
                *dst = next;
                bits &= bits - 1;
            }
        }
        changed
    }
}

// A projected write needs storage for the local, but does not read the
// previous value of the field. An empty path set denotes storage alone.
// Invariant: `whole` and `fields` are disjoint; a whole-live local shadows any
// field paths until a full definition clears it.
#[derive(Clone, Default, PartialEq, Eq)]
struct LivePlaces {
    whole: LocalBitSet,
    fields: BTreeMap<LocalId, BTreeSet<Vec<StaticProj>>>,
}

impl LivePlaces {
    fn with_locals(num_locals: usize) -> Self {
        Self {
            whole: LocalBitSet::with_len(num_locals),
            fields: BTreeMap::new(),
        }
    }

    fn clear(&mut self) {
        self.whole.clear();
        self.fields.clear();
    }

    fn contains(&self, local: &LocalId) -> bool {
        self.whole.contains(local.index()) || self.fields.contains_key(local)
    }

    fn insert_whole(&mut self, local: LocalId) {
        if self.whole.insert(local.index()) && !self.fields.is_empty() {
            self.fields.remove(&local);
        }
    }

    fn remove(&mut self, local: &LocalId) {
        self.whole.remove(local.index());
        if !self.fields.is_empty() {
            self.fields.remove(local);
        }
    }

    fn merge(&mut self, other: &Self) {
        if self.whole.union_from(&other.whole) && !self.fields.is_empty() {
            self.fields.retain(|local, _| !self.whole.contains(local.index()));
        }
        for (&local, paths) in &other.fields {
            if !self.whole.contains(local.index()) {
                self.fields.entry(local).or_default().extend(paths.iter().cloned());
            }
        }
    }

    fn add_place_read(&mut self, place: &Place) {
        if place.projections.is_empty() {
            self.insert_whole(place.local);
            return;
        }
        let path = loan_path(place, &[]);
        if path.is_empty() {
            self.insert_whole(place.local);
        } else if !self.whole.contains(place.local.index()) {
            self.fields.entry(place.local).or_default().insert(path);
        }
        for proj in &place.projections {
            if let Projection::Index(idx) = proj {
                self.insert_whole(*idx);
            }
        }
    }

    fn kill_and_add_reads(
        &mut self,
        stmt: &Statement,
        def: Option<LocalId>,
        reads: &[&Place],
    ) {
        if let Some(local) = def {
            self.remove(&local);
        } else if let Statement::Assign { place, .. } = stmt {
            if !self.whole.contains(place.local.index()) {
                if let Some(path) = static_proj_path(&place.projections) {
                    self.fields
                        .entry(place.local)
                        .or_default()
                        .retain(|p| !p.starts_with(&path));
                }
            }
        }
        for place in reads {
            self.add_place_read(place);
        }
    }

    fn before_stmt<'a>(
        &mut self,
        stmt: &'a Statement,
        reads: &mut Vec<&'a Place>,
        record: Option<(usize, &mut Vec<LoanEnd>)>,
    ) -> Option<LocalId> {
        reads.clear();
        let def = visit_stmt_uses_and_def(stmt, |p| reads.push(p));
        if let Some((statement, ends)) = record {
            // Only reads and destinations can lose loans across this statement.
            // Capture their live fields before walking backwards over the write.
            let written = match stmt {
                Statement::Assign { place, .. } => Some(place.local),
                _ => def,
            };
            let first = ends.len();
            let mut push_end = |local: LocalId| {
                if !self.whole.contains(local.index())
                    && !ends[first..].iter().any(|end| end.local == local)
                {
                    ends.push(LoanEnd {
                        statement,
                        local,
                        remaining: self.fields.get(&local).cloned().unwrap_or_default(),
                    });
                }
            };
            for place in reads.iter() {
                push_end(place.local);
                for proj in &place.projections {
                    if let Projection::Index(idx) = proj {
                        push_end(*idx);
                    }
                }
            }
            if let Some(local) = written {
                push_end(local);
            }
        }
        self.kill_and_add_reads(stmt, def, reads);
        def
    }
}

fn for_each_successor(term: &Terminator, mut f: impl FnMut(BlockId)) {
    match term {
        Terminator::Goto(b) => f(*b),
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } => {
            f(*then_block);
            f(*else_block);
        }
        Terminator::SwitchInt {
            targets, otherwise, ..
        } => {
            for &(_, b) in targets {
                f(b);
            }
            f(*otherwise);
        }
        Terminator::Call { next, .. } => f(*next),
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
}

fn place_mentions_local(place: &Place, target: LocalId) -> bool {
    place.local == target
        || place
            .projections
            .iter()
            .any(|proj| matches!(proj, Projection::Index(idx) if *idx == target))
}

fn visit_op_places<'a>(op: &'a Operand, on_read: &mut impl FnMut(&'a Place)) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        on_read(p);
    }
}

fn visit_stmt_uses_and_def<'a>(
    stmt: &'a Statement,
    mut on_read: impl FnMut(&'a Place),
) -> Option<LocalId> {
    let mut def = None;
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if place.is_plain_local() {
                def = Some(place.local);
            } else if static_proj_path(&place.projections).is_none() {
                on_read(place);
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp { operand: op, .. }
                | Rvalue::Cast { operand: op, .. } => visit_op_places(op, &mut on_read),
                Rvalue::Subslice { place, start, end, .. } => {
                    on_read(place);
                    visit_op_places(start, &mut on_read);
                    visit_op_places(end, &mut on_read);
                }
                Rvalue::Borrow { place: bp, .. } | Rvalue::EnumTag(bp) | Rvalue::Len(bp) => {
                    on_read(bp)
                }
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    visit_op_places(lhs, &mut on_read);
                    visit_op_places(rhs, &mut on_read);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        visit_op_places(op, &mut on_read);
                    }
                }
                Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
                Rvalue::TableNew { capacity, .. } => visit_op_places(capacity, &mut on_read),
                Rvalue::SliceOffset { base, sub } => {
                    on_read(base);
                    on_read(sub);
                }
                Rvalue::BufferView { table, .. }
                | Rvalue::FreezeBuffer { table }
                | Rvalue::TableLen { table } => on_read(table),
                Rvalue::TableContains { table, handle }
                | Rvalue::TableGet { table, handle }
                | Rvalue::TableGetMut { table, handle } => {
                    on_read(table);
                    visit_op_places(handle, &mut on_read);
                }
                Rvalue::TableInsert { table, value }
                | Rvalue::TableTryInsert { table, value, .. } => {
                    on_read(table);
                    visit_op_places(value, &mut on_read);
                }
                Rvalue::TableGetAt { table, dense_index }
                | Rvalue::TableHandleAt { table, dense_index }
                | Rvalue::ColumnsGetAt { columns: table, index: dense_index } => {
                    on_read(table);
                    visit_op_places(dense_index, &mut on_read);
                }
                Rvalue::ColumnsNew { capacity, .. } => visit_op_places(capacity, &mut on_read),
                Rvalue::ColumnsLen { columns: table }
                | Rvalue::ColumnsCap { columns: table }
                | Rvalue::ColumnsProject { columns: table, .. }
                | Rvalue::ColumnsViewLen { view: table }
                | Rvalue::ColumnsViewField { view: table, .. }
                | Rvalue::TableIntoColumns { table }
                | Rvalue::ColumnsIntoTable { columns: table, .. } => on_read(table),
                Rvalue::ColumnsTryPush { columns, value, .. } => {
                    on_read(columns);
                    visit_op_places(value, &mut on_read);
                }
                Rvalue::Alloc { count, .. } => visit_op_places(count, &mut on_read),
            }
        }
        Statement::WriteGlobal { value, .. } => visit_op_places(value, &mut on_read),
        Statement::TableReserve {
            table, additional, ..
        } => {
            on_read(table);
            visit_op_places(additional, &mut on_read);
        }
        Statement::TableSet {
            table,
            handle,
            value,
            ..
        } => {
            on_read(table);
            visit_op_places(handle, &mut on_read);
            visit_op_places(value, &mut on_read);
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            ..
        } => {
            on_read(table);
            visit_op_places(dense_index, &mut on_read);
            visit_op_places(value, &mut on_read);
        }
        Statement::TableRemove {
            table, handle, dst, ..
        }
        | Statement::TableSwapRemove {
            table, handle, dst, ..
        } => {
            on_read(table);
            visit_op_places(handle, &mut on_read);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Statement::TableRetainMut {
            table, extra_args, ..
        }
        | Statement::ColumnsRetainMut {
            columns: table, extra_args, ..
        }
        | Statement::TableForEachPairMut {
            table, extra_args, ..
        } => {
            on_read(table);
            for a in extra_args {
                visit_op_places(a, &mut on_read);
            }
        }
        Statement::ColumnsReserve { columns, additional, .. } => {
            on_read(columns);
            visit_op_places(additional, &mut on_read);
        }
        Statement::ColumnsClear { columns, .. } => on_read(columns),
        Statement::ColumnsPush { columns, value, .. } => {
            on_read(columns);
            visit_op_places(value, &mut on_read);
        }
        Statement::ColumnsSetAt { columns, index, value, .. } => {
            on_read(columns);
            visit_op_places(index, &mut on_read);
            visit_op_places(value, &mut on_read);
        }
        Statement::ColumnsPop { columns, dst, .. } => {
            on_read(columns);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Statement::ColumnsRemove { columns, index, dst, .. }
        | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
            on_read(columns);
            visit_op_places(index, &mut on_read);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
            on_read(columns);
            visit_op_places(index, &mut on_read);
            for a in extra_args {
                visit_op_places(a, &mut on_read);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Statement::Swap { a, b, .. } => {
            on_read(a);
            on_read(b);
        }
        Statement::TablePairMut {
            table,
            handle_a,
            handle_b,
            extra_args,
            ..
        } => {
            on_read(table);
            visit_op_places(handle_a, &mut on_read);
            visit_op_places(handle_b, &mut on_read);
            for a in extra_args {
                visit_op_places(a, &mut on_read);
            }
        }
        Statement::CapabilityCall { args, dst, .. } => {
            for a in args {
                visit_op_places(a, &mut on_read);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Statement::Print { value, .. } => {
            if let Some(v) = value {
                visit_op_places(v, &mut on_read);
            }
        }
        Statement::Drop { place, .. } => on_read(place),
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
            def = Some(*local);
        }
        Statement::Assert { cond, .. } => visit_op_places(cond, &mut on_read),
        Statement::Nop { .. } => {}
    }
    def
}

fn visit_term_uses_and_def<'a>(
    term: &'a Terminator,
    mut on_read: impl FnMut(&'a Place),
) -> Option<LocalId> {
    let mut def = None;
    match term {
        Terminator::Branch { cond, .. } => visit_op_places(cond, &mut on_read),
        Terminator::SwitchInt { discr, .. } => visit_op_places(discr, &mut on_read),
        Terminator::Call {
            callee, args, dst, ..
        } => {
            visit_op_places(callee, &mut on_read);
            for a in args {
                visit_op_places(a, &mut on_read);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    on_read(d);
                }
            }
        }
        Terminator::Return { value, .. } => visit_op_places(value, &mut on_read),
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
    def
}

struct LoanEnd {
    statement: usize,
    local: LocalId,
    remaining: BTreeSet<Vec<StaticProj>>,
}

struct Liveness {
    indices: Vec<IndexFact>,
    single_def: Vec<bool>,
    live_in: Vec<LivePlaces>,
    loan_ends: Vec<Vec<LoanEnd>>,
    extended: BTreeSet<(usize, usize)>,
}

fn compute_liveness(func: &Function, rpo: &[usize], in_cycle: &[bool]) -> Liveness {
    let n = func.blocks.len();
    let num_locals = func.locals.len();
    let mut live_in = vec![LivePlaces::with_locals(num_locals); n];

    // Seed reachable blocks in reverse-RPO (postorder) so acyclic paths settle in one pop.
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_queue = vec![false; n];
    let mut worklist = BinaryHeap::with_capacity(rpo.len());
    for (pos, &b) in rpo.iter().enumerate() {
        in_queue[b] = true;
        worklist.push(pos);
        for_each_successor(&func.blocks[b].terminator, |succ| {
            preds[succ.index()].push(pos);
        });
    }

    let mut cur = LivePlaces::with_locals(num_locals);
    let mut reads: Vec<&Place> = Vec::new();
    while let Some(pos) = worklist.pop() {
        let b = rpo[pos];
        in_queue[b] = false;
        cur.clear();
        for_each_successor(&func.blocks[b].terminator, |succ| {
            cur.merge(&live_in[succ.index()]);
        });
        let block = &func.blocks[b];
        reads.clear();
        let t_def = visit_term_uses_and_def(&block.terminator, |p| reads.push(p));
        if let Some(d) = t_def {
            cur.remove(&d);
        }
        for place in &reads {
            cur.add_place_read(place);
        }
        for stmt in block.stmts.iter().rev() {
            cur.before_stmt(stmt, &mut reads, None);
        }
        if cur != live_in[b] {
            std::mem::swap(&mut live_in[b], &mut cur);
            for &pred_pos in &preds[b] {
                let pred = rpo[pred_pos];
                if !in_queue[pred] {
                    in_queue[pred] = true;
                    worklist.push(pred_pos);
                }
            }
        }
    }

    let mut indices = vec![IndexFact::Unseen; num_locals];
    let mut def_counts = vec![0usize; num_locals];
    let mut aliased_or_swapped = vec![false; num_locals];
    indices[..func.param_count].fill(IndexFact::Dynamic);
    def_counts[..func.param_count].fill(1);
    let mut loan_ends = Vec::with_capacity(n);
    let mut dependents = None;
    let mut extended = BTreeSet::new();
    for (b, block) in func.blocks.iter().enumerate() {
        cur.clear();
        for_each_successor(&block.terminator, |succ| {
            cur.merge(&live_in[succ.index()]);
        });
        reads.clear();
        let t_def = visit_term_uses_and_def(&block.terminator, |p| reads.push(p));
        if let Some(d) = t_def {
            def_counts[d.index()] += 1;
            indices[d.index()] = IndexFact::Dynamic;
            cur.remove(&d);
        }
        for place in &reads {
            cur.add_place_read(place);
        }

        let stmts = &block.stmts;
        let mut ends = Vec::with_capacity(stmts.len());
        for i in (0..stmts.len()).rev() {
            if let Statement::StorageDead { local, .. } = stmts[i] {
                if func.locals[local.index()].is_temporary
                    && dependents.get_or_insert_with(|| temporary::Dependents::build(func))
                        .still_needed(local, &cur)
                {
                    extended.insert((b, i));
                    continue;
                }
            }
            if let Some(d) = cur.before_stmt(&stmts[i], &mut reads, Some((i, &mut ends))) {
                def_counts[d.index()] += 1;
                indices[d.index()].define(&stmts[i]);
            }
            let mut invalidate = |place: &Place| {
                aliased_or_swapped[place.local.index()] = true;
                indices[place.local.index()] = IndexFact::Dynamic;
            };
            match &stmts[i] {
                Statement::Assign { rvalue: Rvalue::Borrow { mutable: true, place }, .. } => invalidate(place),
                Statement::Swap { a, b, .. } => {
                    invalidate(a);
                    invalidate(b);
                }
                _ => {}
            }
        }
        ends.reverse();
        loan_ends.push(ends);
    }

    let single_def: Vec<bool> = def_counts
        .iter()
        .zip(&aliased_or_swapped)
        .map(|(&defs, &borrowed)| defs == 1 && !borrowed)
        .collect();
    // Propagate constant values across plain copies, widening casts, and checked adds
    // of acyclic single-definition temporaries so constant slice bounds stay exact on 32/64-bit targets.
    let mut propagated = true;
    while propagated {
        propagated = false;
        for &bi in rpo {
            if in_cycle[bi] {
                continue;
            }
            let block = &func.blocks[bi];
            for stmt in &block.stmts {
                let Statement::Assign { place, rvalue, .. } = stmt else {
                    continue;
                };
                if !place.is_plain_local() || !single_def[place.local.index()] {
                    continue;
                }
                if matches!(indices[place.local.index()], IndexFact::Constant(_)) {
                    continue;
                }
                let derived = match rvalue {
                    Rvalue::Use(op)
                    | Rvalue::Cast {
                        kind: crate::ir::CastKind::U32ToU64 | crate::ir::CastKind::I32ToI64,
                        operand: op,
                    } => match operand_bound(op, &indices, &single_def) {
                        Some(BoundVal::Const(v)) => Some(v),
                        _ => None,
                    },
                    Rvalue::BinaryOp {
                        op: crate::ir::BinOp::CheckedAdd,
                        lhs,
                        rhs,
                    } => match (
                        operand_bound(lhs, &indices, &single_def),
                        operand_bound(rhs, &indices, &single_def),
                    ) {
                        (Some(BoundVal::Const(a)), Some(BoundVal::Const(b))) => a.checked_add(b),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(val) = derived {
                    indices[place.local.index()] = IndexFact::Constant(val);
                    propagated = true;
                }
            }
        }
    }

    Liveness {
        indices,
        single_def,
        live_in,
        loan_ends,
        extended,
    }
}

// A call writes its destination only after the callee has consumed the
// arguments. Stage projected results and owning locals that alias an argument
// so ordinary assignment handles loan transfer and overwrite drops.
fn stage_call_results(module: &mut Module, fi: usize) {
    for b in 0..module.functions[fi].blocks.len() {
        let f = &module.functions[fi];
        let term = &f.blocks[b].terminator;
        let Terminator::Call { dst: Some(dst), next, span, .. } = term else {
            continue;
        };
        let Ok((ty, _)) = place_type(module, f, dst) else { continue };
        let mut reads_dst = false;
        visit_term_uses_and_def(term, |p| {
            reads_dst |= place_mentions_local(p, dst.local);
        });
        if dst.is_plain_local() && (!module.type_needs_drop(&ty) || !reads_dst) {
            continue;
        }
        let (place, next, span) = (dst.clone(), *next, *span);
        let f = &mut module.functions[fi];
        let tmp = f.add_local("call_result", ty, false, span);
        let write = f.add_block();
        f.block_mut(write).push(Statement::Assign {
            place, rvalue: Rvalue::Use(Operand::move_local(tmp)), span,
        });
        f.block_mut(write).set_term(Terminator::Goto(next));
        if let Terminator::Call { dst, next, .. } = &mut f.blocks[b].terminator {
            *dst = Some(Place::local(tmp));
            *next = write;
        }
    }
}

/// Checks ownership (no use-after-move, no copy of non-copy types, no move out
/// of borrow), enforces the Law of Exclusivity (rejects overlapping mutable/shared
/// borrows and conflicting call arguments with NLL precision), and inserts
/// deterministic RAII `Statement::Drop` instructions on overwrites, `StorageDead`,
/// `Return`, and asymmetric CFG merge edges.
pub fn check_and_insert_drops(module: &mut Module) -> Result<OwnershipReport, Vec<MirDiagnostic>> {
    check_and_insert_drops_reusing(module, &[])
}

/// Analyze fresh bodies while retaining the drops already inserted in
/// verified, unchanged bodies from a previous revision.
pub fn check_and_insert_drops_reusing(
    module: &mut Module,
    reused: &[crate::types::FuncId],
) -> Result<OwnershipReport, Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    let mut report = OwnershipReport::default();

    let func_count = module.functions.len();
    let mut already_verified = vec![false; func_count];
    for id in reused {
        if let Some(slot) = already_verified.get_mut(id.index()) {
            *slot = true;
        }
    }
    let fresh: Vec<_> = (0..func_count).filter(|&i| !already_verified[i]).collect();
    let blocks: usize = fresh.iter().map(|&i| module.functions[i].blocks.len()).sum();
    let workers = if fresh.len() >= 8 && blocks >= 512 {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
    } else {
        1
    };

    // A body can read another function's signature and return-loan masks,
    // never its local state. Stage calls before sharing the immutable module,
    // then commit drops and diagnostics in declaration order.
    for &fi in &fresh {
        stage_call_results(module, fi);
    }
    if workers == 1 {
        for fi in fresh {
            let analysis = analyze_function(module, &module.functions[fi]);
            apply_analysis(analysis, &mut module.functions[fi], &mut report, &mut diags);
        }
    } else {
        for (fi, analysis) in analyze_bodies(module, fresh, workers) {
            apply_analysis(analysis, &mut module.functions[fi], &mut report, &mut diags);
        }
    }

    if diags.is_empty() {
        Ok(report)
    } else {
        Err(diags)
    }
}

struct DropPlan {
    /// (block, statement) -> (old destination, optional RHS staging type).
    before_stmt: BTreeMap<(usize, usize), (Place, Option<Type>)>,
    /// Insert `Drop(local)` right before the terminator of block `block_idx`.
    before_term: Vec<(usize, LocalId, Span)>,
    /// Insert `Drop(local)` along CFG edge `(pred, succ)`.
    on_edge: Vec<(usize, usize, LocalId, Span)>,
}

/// Cleanup after a call consumed its arguments but failed to produce a result.
/// Query verified MIR so moves and drops on incoming edges are already explicit.
pub fn call_failure_drops(
    module: &Module,
    func: &Function,
    calls: &BTreeSet<BlockId>,
) -> BTreeMap<BlockId, Vec<LocalId>> {
    if calls.is_empty() {
        return BTreeMap::new();
    }
    let (rpo, in_cycle) = control_flow::order_and_cycles(func);
    let liveness = compute_liveness(func, &rpo, &in_cycle);
    let mut entries = entry_states(module, func, &rpo, &liveness);
    let mut drops = BTreeMap::new();
    for &id in calls {
        let b = id.index();
        let Some(mut state) = entries[b].take() else { continue };
        let Terminator::Call { dst, .. } = &func.blocks[b].terminator else { continue };
        prune_dead_borrows(&mut state, &liveness.live_in[b]);
        transfer_block(module, func, b, &mut state, &liveness, &mut Vec::new(), None);
        // Verification stages projected destinations and drops overwritten values
        // before calling. The result slot is initialized only on the normal edge.
        let result = dst.as_ref().map(|p| p.local);
        let locals = exit_drops(module, func, &state).filter(|l| Some(*l) != result);
        drops.insert(id, locals.collect());
    }
    drops
}

fn exit_drops<'a>(
    module: &'a Module,
    func: &'a Function,
    state: &'a FlowState<'_>,
) -> impl Iterator<Item = LocalId> + 'a {
    func.locals.iter().rev().filter_map(move |local| {
        let id = local.id;
        (state.moves.owns_storage(id.index())
            && (module.type_needs_drop(&local.ty) || state.heap_allocs.contains(&id)))
            .then_some(id)
    })
}

fn entry_states<'a>(
    module: &Module,
    func: &Function,
    rpo: &[usize],
    liveness: &'a Liveness,
) -> Vec<Option<FlowState<'a>>> {
    let n = func.blocks.len();
    let mut in_states: Vec<Option<FlowState>> = vec![None; n];
    in_states[func.entry_block.index()] = Some(FlowState::entry_for(
        func,
        &liveness.indices,
        &liveness.single_def,
    ));

    // Fixpoint dataflow in reverse postorder so sequential loops converge in a
    // few passes without dropping late-block states or thrashing back-edges.
    let mut dirty = vec![false; n];
    dirty[func.entry_block.index()] = true;
    let mut dummy = Vec::new();
    // A loop can propagate one owner through many fields, one per iteration.
    // Only a stable join proves all possible owners have reached every use.
    loop {
        let mut changed = false;
        for &b in rpo {
            if !dirty[b] {
                continue;
            }
            dirty[b] = false;
            let Some(mut state) = in_states[b].clone() else {
                continue;
            };
            prune_dead_borrows(&mut state, &liveness.live_in[b]);
            dummy.clear();
            transfer_block(module, func, b, &mut state, liveness, &mut dummy, None);

            let mut pending_uninit: Option<usize> = None;
            for_each_successor(&func.blocks[b].terminator, |succ| {
                let s = succ.index();
                match &mut in_states[s] {
                    Some(existing) => {
                        if existing.join_from(&state) {
                            dirty[s] = true;
                            changed = true;
                        }
                    }
                    None => {
                        if let Some(prev) = pending_uninit.replace(s) {
                            if prev != s {
                                in_states[prev] = Some(state.clone());
                                dirty[prev] = true;
                                changed = true;
                            }
                        }
                    }
                }
            });
            if let Some(last) = pending_uninit {
                in_states[last] = Some(state);
                dirty[last] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    in_states
}

type Analysis = (Vec<MirDiagnostic>, Option<DropPlan>);

fn apply_analysis(analysis: Analysis, func: &mut Function, report: &mut OwnershipReport, diags: &mut Vec<MirDiagnostic>) {
    let (errors, plan) = analysis;
    diags.extend(errors);
    if let Some(plan) = plan {
        apply_drop_plan(func, plan, report);
    }
}

fn analyze_bodies(module: &Module, mut fresh: Vec<usize>, workers: usize) -> Vec<(usize, Analysis)> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Start longer control-flow graphs first. The caller drains the same queue
    // even if the host cannot supply all of the requested threads.
    fresh.sort_unstable_by_key(|&i| std::cmp::Reverse(module.functions[i].blocks.len()));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut results = Vec::new();
        while let Some(&i) = fresh.get(next.fetch_add(1, Ordering::Relaxed)) {
            results.push((i, analyze_function(module, &module.functions[i])));
        }
        results
    };
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (1..workers)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut results = work();
        for job in jobs {
            match job.join() {
                Ok(batch) => results.extend(batch),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        results.sort_unstable_by_key(|&(i, _)| i);
        results
    })
}

fn analyze_function(module: &Module, func: &Function) -> Analysis {
    let mut diags = Vec::new();
    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        return (diags, None);
    }

    let (rpo, in_cycle) = control_flow::order_and_cycles(func);
    let liveness = compute_liveness(func, &rpo, &in_cycle);
    let in_states = entry_states(module, func, &rpo, &liveness);
    let n = func.blocks.len();

    // Only an owning type or a tracked raw allocation can require an edge
    // drop. Compute the static half once instead of scanning every changed
    // move-state word on each edge of a scalar function.
    let has_drop_types = func.locals.iter().any(|local| module.type_needs_drop(&local.ty));

    // Final pass: collect exact diagnostics and drop insertion plan.
    let mut plan = DropPlan {
        before_stmt: BTreeMap::new(),
        before_term: Vec::new(),
        on_edge: Vec::new(),
    };

    for b in 0..n {
        let Some(mut state) = in_states[b].clone() else {
            continue;
        };
        prune_dead_borrows(&mut state, &liveness.live_in[b]);
        transfer_block(
            module,
            func,
            b,
            &mut state,
            &liveness,
            &mut diags,
            Some(&mut plan),
        );

        if !has_drop_types && state.heap_allocs.is_empty() {
            continue;
        }
        // Edge drops for locals initialized on exit from `b` but moved/maybe-moved on entry to `succ`.
        for succ in func.blocks[b].terminator.successors() {
            let s = succ.index();
            if let Some(ref succ_in) = in_states[s] {
                // Only needed when `succ_in` is MaybeMoved/Moved while `b`'s exit is Init.
                state.moves.edge_drop_candidates(&succ_in.moves, |l_idx| {
                    let lid = LocalId(l_idx as u32);
                    if !liveness.live_in[s].contains(&lid)
                        && (module.type_needs_drop(&func.locals[l_idx].ty) || state.heap_allocs.contains(&lid))
                    {
                        plan.on_edge.push((b, s, lid, func.blocks[b].terminator.span()));
                    }
                });
            }
        }
    }

    if diags.is_empty() {
        (diags, Some(plan))
    } else {
        (diags, None)
    }
}

fn prune_dead_borrows(state: &mut FlowState, live: &LivePlaces) {
    if state.borrows.is_empty() {
        return;
    }
    let indices = state.indices;
    let needs_prune = state.borrows.iter().any(|(local, loans)| {
        if live.whole.contains(local.index()) {
            return false;
        }
        let Some(paths) = live.fields.get(local) else {
            return true;
        };
        loans
            .iter()
            .any(|loan| !paths.iter().any(|path| loan_paths_overlap(&loan.borrower_path, path, indices)))
    });
    if !needs_prune {
        return;
    }
    Rc::make_mut(&mut state.borrows).retain(|local, loans| {
        if live.whole.contains(local.index()) {
            return true;
        }
        let Some(paths) = live.fields.get(local) else {
            return false;
        };
        loans.retain(|loan| paths.iter().any(|path| loan_paths_overlap(&loan.borrower_path, path, indices)));
        !loans.is_empty()
    });
}

fn transfer_block(
    module: &Module,
    func: &Function,
    b: usize,
    state: &mut FlowState,
    liveness: &Liveness,
    diags: &mut Vec<MirDiagnostic>,
    mut plan: Option<&mut DropPlan>,
) {
    let block = &func.blocks[b];
    let mut ends = liveness.loan_ends[b].iter().peekable();
    for (si, stmt) in block.stmts.iter().enumerate() {
        if matches!(stmt, Statement::StorageDead { .. }) && liveness.extended.contains(&(b, si)) {
            continue;
        }
        check_stmt(
            module,
            func,
            b,
            si,
            stmt,
            state,
            diags,
            plan.as_deref_mut(),
        );
        while let Some(end) = ends.next_if(|end| end.statement == si) {
            let indices = state.indices;
            let needs_prune = state.borrows.get(&end.local).is_some_and(|loans| {
                loans.iter().any(|loan| {
                    !end.remaining
                        .iter()
                        .any(|path| loan_paths_overlap(&loan.borrower_path, path, indices))
                })
            });
            if needs_prune {
                if let Entry::Occupied(mut entry) = Rc::make_mut(&mut state.borrows).entry(end.local) {
                    entry.get_mut().retain(|loan| {
                        end.remaining
                            .iter()
                            .any(|path| loan_paths_overlap(&loan.borrower_path, path, indices))
                    });
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        }
    }

    // Terminator checks + Return RAII drops.
    check_terminator(
        module,
        func,
        b,
        &block.terminator,
        state,
        diags,
        plan,
    );
}

fn can_hold_borrow(module: &Module, ty: &Type, seen: &mut BTreeSet<(bool, usize)>) -> bool {
    match ty {
        Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } => true,
        Type::Tuple(elems) => elems.iter().any(|t| can_hold_borrow(module, t, seen)),
        Type::Array(elem, _) => can_hold_borrow(module, elem, seen),
        Type::Struct(sid) => {
            if !seen.insert((false, sid.index())) {
                return false;
            }
            module.structs[sid.index()]
                .fields
                .iter()
                .any(|f| can_hold_borrow(module, &f.ty, seen))
        }
        Type::Enum(eid) => {
            if !seen.insert((true, eid.index())) {
                return false;
            }
            module.enums[eid.index()]
                .variants
                .iter()
                .flat_map(|v| &v.payload)
                .any(|t| can_hold_borrow(module, t, seen))
        }
        _ => false,
    }
}

fn invalidate_bound_local(state: &mut FlowState, local: LocalId) {
    if !state.bounds.contains(&local) {
        return;
    }
    let target = BoundVal::Local(local);
    let hits = state.borrows.values().flatten().any(|loan| {
        loan.range
            .is_some_and(|range| range.start == Some(target) || range.end == Some(target))
    });
    if !hits {
        return;
    }
    for loans in Rc::make_mut(&mut state.borrows).values_mut() {
        for loan in loans {
            if let Some(ref mut range) = loan.range {
                if range.start == Some(target) {
                    range.start = None;
                }
                if range.end == Some(target) {
                    range.end = None;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn linear_fields_all_moved(
    module: &Module,
    ty: &Type,
    moved: &BTreeSet<Vec<StaticProj>>,
    prefix: &[StaticProj],
) -> bool {
    let is_prefix_moved = |path: &[StaticProj]| {
        moved.iter().any(|m| m.len() <= path.len() && path[..m.len()] == m[..])
    };
    if is_prefix_moved(prefix) {
        return true;
    }
    match ty {
        Type::Struct(sid) => {
            if module.linear_structs.contains(sid) {
                return false;
            }
            let Some(def) = module.structs.get(sid.index()) else {
                return true;
            };
            def.fields.iter().enumerate().all(|(i, f)| {
                if !module.is_type_linear(&f.ty) {
                    return true;
                }
                let mut next = prefix.to_vec();
                next.push(StaticProj::Field(i as u32));
                linear_fields_all_moved(module, &f.ty, moved, &next)
            })
        }
        Type::Tuple(elems) => elems.iter().enumerate().all(|(i, e)| {
            if !module.is_type_linear(e) {
                return true;
            }
            let mut next = prefix.to_vec();
            next.push(StaticProj::Field(i as u32));
            linear_fields_all_moved(module, e, moved, &next)
        }),
        Type::Enum(eid) => {
            if module.linear_enums.contains(eid) {
                return false;
            }
            let Some(def) = module.enums.get(eid.index()) else {
                return true;
            };
            let mut matched_variants = BTreeSet::new();
            for m in moved {
                if m.len() > prefix.len() && m[..prefix.len()] == prefix[..] {
                    if let StaticProj::Downcast(v) = m[prefix.len()] {
                        matched_variants.insert(v);
                    }
                }
            }
            if matched_variants.is_empty() {
                return false;
            }
            matched_variants.into_iter().all(|v| {
                let Some(var) = def.variants.get(v as usize) else {
                    return false;
                };
                var.payload.iter().enumerate().all(|(i, p)| {
                    if !module.is_type_linear(p) {
                        return true;
                    }
                    let mut next = prefix.to_vec();
                    next.push(StaticProj::Downcast(v));
                    next.push(StaticProj::Field(i as u32));
                    linear_fields_all_moved(module, p, moved, &next)
                })
            })
        }
        _ => false,
    }
}

fn is_valid_unpacked_temp(module: &Module, func: &Function, local: LocalId) -> bool {
    if local.index() < func.param_count {
        return false;
    }
    if !module
        .unpacked_linear_temps
        .get(&func.id)
        .is_some_and(|set| set.contains(&local))
    {
        return false;
    }
    let mut defs = 0usize;
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if place.is_plain_local() && place.local == local {
                        defs += 1;
                    }
                    if let Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) = rvalue {
                        if p.is_plain_local() && p.local == local {
                            return false;
                        }
                    }
                    if let Rvalue::Borrow { mutable: true, place: bp } = rvalue {
                        if bp.local == local {
                            return false;
                        }
                    }
                }
                Statement::Drop { place, .. } if place.is_plain_local() && place.local == local => {
                    return false;
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(d), .. } = &block.terminator {
            if d.is_plain_local() && d.local == local {
                defs += 1;
            }
        }
    }
    defs == 1
}

fn unpacked_shell_fields_moved(
    module: &Module,
    ty: &Type,
    move_state: MoveStateView<'_>,
) -> bool {
    match (ty, move_state) {
        (Type::Struct(sid), MoveStateView::Init) => module.structs.get(sid.index()).is_some_and(|def| {
            def.fields.iter().all(|f| !module.is_type_linear(&f.ty))
        }),
        (Type::Tuple(elems), MoveStateView::Init) => elems.iter().all(|e| !module.is_type_linear(e)),
        (Type::Enum(_), MoveStateView::Init) => true,
        (Type::Struct(sid), MoveStateView::PartialMoved(moved)) => {
            module.structs.get(sid.index()).is_some_and(|def| {
                def.fields.iter().enumerate().all(|(i, f)| {
                    !module.is_type_linear(&f.ty)
                        || linear_fields_all_moved(module, &f.ty, moved, &[StaticProj::Field(i as u32)])
                })
            })
        }
        (Type::Tuple(elems), MoveStateView::PartialMoved(moved)) => {
            elems.iter().enumerate().all(|(i, e)| {
                !module.is_type_linear(e)
                    || linear_fields_all_moved(module, e, moved, &[StaticProj::Field(i as u32)])
            })
        }
        (Type::Enum(eid), MoveStateView::PartialMoved(moved)) => {
            module.enums.get(eid.index()).is_some_and(|def| {
                let mut touched = BTreeSet::new();
                for m in moved {
                    if let Some(StaticProj::Downcast(v)) = m.first() {
                        touched.insert(*v);
                    }
                }
                touched.into_iter().all(|v| {
                    def.variants.get(v as usize).is_some_and(|var| {
                        var.payload.iter().enumerate().all(|(i, p)| {
                            !module.is_type_linear(p)
                                || linear_fields_all_moved(
                                    module,
                                    p,
                                    moved,
                                    &[StaticProj::Downcast(v), StaticProj::Field(i as u32)],
                                )
                        })
                    })
                })
            })
        }
        _ => false,
    }
}

fn check_linear_unconsumed(
    module: &Module,
    func: &Function,
    local: LocalId,
    move_state: MoveStateView<'_>,
    span: Span,
    reason: &str,
    diags: &mut Vec<MirDiagnostic>,
) {
    let ty = &func.locals[local.index()].ty;
    if !module.is_type_linear(ty) {
        return;
    }
    if let MoveStateView::PartialMoved(moved) = move_state {
        if linear_fields_all_moved(module, ty, moved, &[]) {
            return;
        }
    }
    if is_valid_unpacked_temp(module, func, local)
        && unpacked_shell_fields_moved(module, ty, move_state)
    {
        return;
    }
    diags.push(
        MirDiagnostic::error(
            "E_LINEAR_UNCONSUMED",
            format!(
                "`@linear` value `{}` of type {:?} is unconsumed when {reason}",
                func.locals[local.index()].name, ty
            ),
            span,
        )
        .with_func(&func.name),
    );
}

#[allow(clippy::too_many_arguments)]
fn check_stmt(
    module: &Module,
    func: &Function,
    b: usize,
    si: usize,
    stmt: &Statement,
    state: &mut FlowState,
    diags: &mut Vec<MirDiagnostic>,
    plan: Option<&mut DropPlan>,
) {
    let err = |code: &'static str, msg: String, span: Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    let span = stmt.span();

    match stmt {
        Statement::Assign {
            place,
            rvalue,
            span,
        } => {
            let destination = (!place.projections.contains(&Projection::Deref))
                .then(|| loan_path(place, state.indices));
            // Check RHS reads/moves/borrows first.
            let mut new_borrows: Vec<ActiveBorrow> = Vec::new();
            let mut is_alloc = false;

            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp { operand: op, .. }
                | Rvalue::Cast { operand: op, .. } => check_operand(module, func, op, state, *span, diags),
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    check_operand(module, func, lhs, state, *span, diags);
                    check_operand(module, func, rhs, state, *span, diags);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        check_operand(module, func, op, state, *span, diags);
                    }
                }
                Rvalue::SliceOffset { base, sub } => {
                    check_place_initialized(func, base, state, *span, diags);
                    check_place_initialized(func, sub, state, *span, diags);
                }
                Rvalue::FreezeBuffer { table } => {
                    check_place_initialized(func, table, state, *span, diags);
                }
                Rvalue::BufferView { mutable, table: target }
                | Rvalue::Borrow { mutable, place: target } => {
                    check_place_initialized(func, target, state, *span, diags);
                    check_borrow_exclusivity(func, target, *mutable, None, None, state, *span, diags);
                    if destination.is_some() {
                        let is_view = matches!(rvalue, Rvalue::BufferView { .. });
                        new_borrows.push(ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            target: target.clone(),
                            mutable: *mutable,
                            is_view,
                            range: None,
                            col_fields: None,
                            span: *span,
                        });
                        // Follow inherited origins to the root owner. The new
                        // borrow's own mutability determines what access it grants
                        // through every inherited origin; an ancestor's exclusive
                        // permission must not turn sibling shared reborrows into
                        // overlapping writers.
                        state.inherit_loans(place.local, target, *mutable, is_view, &mut new_borrows);
                    }
                }
                Rvalue::Subslice { place: source, start, end, mutable } => {
                    check_place_initialized(func, source, state, *span, diags);
                    check_operand(module, func, start, state, *span, diags);
                    check_operand(module, func, end, state, *span, diags);
                    let range = BorrowRange {
                        start: operand_bound(start, state.indices, state.single_def),
                        end: operand_bound(end, state.indices, state.single_def),
                    };
                    check_borrow_exclusivity(func, source, *mutable, Some(range), None, state, *span, diags);
                    if destination.is_some() {
                        let inherited: Vec<_> = state.projected_loans(source).map(|(loan, _)| loan).collect();
                        // A shared slice is a copyable (pointer, length) header. A
                        // subrange keeps its original storage loans below. For
                        // external or static storage there may be no local loan
                        // at all. Rebinding the header cannot mutate that storage.
                        let shared_header = !*mutable && matches!(
                            place_type(module, func, source),
                            Ok((Type::Slice { mutable: false, .. }, _))
                        );
                        if inherited.is_empty() && !shared_header {
                            new_borrows.push(ActiveBorrow {
                                borrower: place.local,
                                borrower_path: Vec::new(),
                                target: source.clone(),
                                mutable: *mutable,
                                is_view: true,
                                range: Some(range),
                                col_fields: None,
                                span: *span,
                            });
                        } else {
                            for loan in inherited {
                                let sub_range = if loan.range.is_some() {
                                    loan.range
                                } else {
                                    Some(range)
                                };
                                new_borrows.push(ActiveBorrow {
                                    borrower: place.local,
                                    borrower_path: Vec::new(),
                                    target: loan.target.clone(),
                                    mutable: *mutable,
                                    is_view: true,
                                    range: sub_range,
                                    col_fields: loan.col_fields.clone(),
                                    span: *span,
                                });
                            }
                        }
                    }
                }
                Rvalue::EnumTag(p) => {
                    check_place_initialized(func, p, state, *span, diags);
                    check_read_exclusivity(func, p, false, state, *span, diags);
                }
                Rvalue::Len(p)
                | Rvalue::TableLen { table: p }
                | Rvalue::ColumnsLen { columns: p }
                | Rvalue::ColumnsCap { columns: p }
                | Rvalue::ColumnsViewLen { view: p } => {
                    check_place_initialized(func, p, state, *span, diags);
                    check_read_exclusivity(func, p, true, state, *span, diags);
                }
                Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
                Rvalue::TableNew { capacity, .. } => {
                    check_operand(module, func, capacity, state, *span, diags);
                }
                Rvalue::TableContains { table, handle }
                | Rvalue::TableGet { table, handle } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, handle, state, *span, diags);
                }
                Rvalue::TableGetMut { table, handle } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_operand(module, func, handle, state, *span, diags);
                    check_borrow_exclusivity(func, table, true, None, None, state, *span, diags);
                    if destination.is_some() {
                        new_borrows.push(ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            target: table.clone(),
                            mutable: true,
                            is_view: false,
                            range: None,
                            col_fields: None,
                            span: *span,
                        });
                        state.inherit_loans(place.local, table, true, false, &mut new_borrows);
                    }
                }
                Rvalue::TableInsert { table, value }
                | Rvalue::TableTryInsert { table, value, .. } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_write_exclusivity(func, table, state, *span, diags);
                    check_operand(module, func, value, state, *span, diags);
                }
                Rvalue::TableGetAt { table, dense_index }
                | Rvalue::TableHandleAt { table, dense_index }
                | Rvalue::ColumnsGetAt { columns: table, index: dense_index } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, dense_index, state, *span, diags);
                }
                Rvalue::ColumnsNew { capacity, .. } => {
                    check_operand(module, func, capacity, state, *span, diags);
                }
                Rvalue::ColumnsTryPush { columns, value, .. } => {
                    check_place_initialized(func, columns, state, *span, diags);
                    check_write_exclusivity(func, columns, state, *span, diags);
                    check_operand(module, func, value, state, *span, diags);
                }
                Rvalue::ColumnsProject { columns, fields, mutable } => {
                    check_place_initialized(func, columns, state, *span, diags);
                    check_borrow_exclusivity(
                        func,
                        columns,
                        *mutable,
                        None,
                        Some(fields.as_slice()),
                        state,
                        *span,
                        diags,
                    );
                    if destination.is_some() {
                        new_borrows.push(ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            target: columns.clone(),
                            mutable: *mutable,
                            is_view: true,
                            range: None,
                            col_fields: Some(fields.clone()),
                            span: *span,
                        });
                        state.inherit_loans(place.local, columns, *mutable, true, &mut new_borrows);
                    }
                }
                Rvalue::ColumnsViewField { view, field_pos } => {
                    check_place_initialized(func, view, state, *span, diags);
                    if destination.is_some() {
                        if let Ok((Type::ColumnsView { mutable, fields, .. }, _)) = place_type(module, func, view) {
                            if let Some(&fi) = fields.get(*field_pos as usize) {
                                let loans = state.borrows_for(view.local).to_vec();
                                for loan in loans {
                                    new_borrows.push(ActiveBorrow {
                                        borrower: place.local,
                                        borrower_path: Vec::new(),
                                        target: loan.target,
                                        mutable,
                                        is_view: true,
                                        range: loan.range,
                                        col_fields: Some(vec![fi]),
                                        span: *span,
                                    });
                                }
                            }
                        }
                    }
                }
                Rvalue::TableIntoColumns { table: src }
                | Rvalue::ColumnsIntoTable { columns: src, .. } => {
                    check_operand(module, func, &Operand::Move(src.clone()), state, *span, diags);
                }
                Rvalue::Alloc { count, .. } => {
                    check_operand(module, func, count, state, *span, diags);
                    is_alloc = true;
                }
            }

            // Keep the owner live through copies, aggregates, and narrower windows of a
            // borrowed buffer, preserving per-field paths so disjoint tuple/enum halves stay distinct.
            // Values whose types contain no reference or slice carry no borrow.
            if destination.is_some()
                && !state.borrows.is_empty()
                && matches!(rvalue, Rvalue::Use(_) | Rvalue::Aggregate { .. })
                && place_type(module, func, place)
                    .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
            {
                match rvalue {
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) => {
                        for (loan, suffix) in state.projected_loans(src) {
                            let next = ActiveBorrow {
                                borrower: place.local,
                                borrower_path: suffix.to_vec(),
                                ..loan.clone()
                            };
                            if !new_borrows.contains(&next) {
                                new_borrows.push(next);
                            }
                        }
                    }
                    Rvalue::Aggregate { kind, operands } => {
                        let variant = match kind {
                            crate::ir::AggregateKind::Enum { variant, .. } => Some(*variant),
                            _ => None,
                        };
                        for (field_idx, op) in operands.iter().enumerate() {
                            let (Operand::Copy(src) | Operand::Move(src)) = op else {
                                continue;
                            };
                            for (loan, suffix) in state.projected_loans(src) {
                                let mut path = Vec::new();
                                if let Some(v) = variant {
                                    path.push(StaticProj::Downcast(v));
                                }
                                path.push(match kind {
                                    crate::ir::AggregateKind::Array(_) => StaticProj::Element(field_idx as u32),
                                    _ => StaticProj::Field(field_idx as u32),
                                });
                                path.extend_from_slice(suffix);
                                let next = ActiveBorrow {
                                    borrower: place.local,
                                    borrower_path: path,
                                    ..loan.clone()
                                };
                                if !new_borrows.contains(&next) {
                                    new_borrows.push(next);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            state.record_sources(&new_borrows);
            // Now update LHS.
            if place.is_plain_local() {
                let l_idx = place.local.index();
                if module.has_linear_types() && state.moves.owns_storage(l_idx) {
                    check_linear_unconsumed(
                        module,
                        func,
                        place.local,
                        state.moves.get(l_idx),
                        *span,
                        "overwritten by assignment",
                        diags,
                    );
                }
                // Overwriting a previously initialized owning local drops the old value deterministically.
                let needs_drop = module.type_needs_drop(&func.locals[l_idx].ty)
                    || state.heap_allocs.contains(&place.local);
                if needs_drop && state.moves.owns_storage(l_idx) {
                    if let Some(p) = plan {
                        let mut reads_self = false;
                        visit_stmt_uses_and_def(stmt, |pl| {
                            reads_self |= place_mentions_local(pl, place.local);
                        });
                        let stage = reads_self.then(|| func.locals[l_idx].ty.clone());
                        p.before_stmt.insert((b, si), (place.clone(), stage));
                    }
                }
                // Ending previous borrow held by `place.local`.
                state.remove_borrow(place.local);
                // Reassigning a bound local widens any live borrow range that referenced its old value.
                invalidate_bound_local(state, place.local);
                // Reject writing to a plain local that is currently borrowed by another live ref.
                check_write_exclusivity(func, place, state, *span, diags);
                state.moves.set_init(l_idx);
                if is_alloc {
                    state.set_heap_alloc(place.local);
                } else {
                    state.remove_heap_alloc(place.local);
                }
                state.set_borrows(place.local, new_borrows);
            } else {
                // Writing through a field/index/deref projection.
                // Note: writing through `*r = ...` where `r` is a mutable Ref borrows `r` itself,
                // not conflicting with `r`'s own target borrow!
                check_write_exclusivity(func, place, state, *span, diags);
                // Overwriting an owned field must also destroy its old contents.
                // An earlier move cleared the slot, so cleanup is safe on either
                // side of a join where only one predecessor moved the field.
                if let Some(p) = plan {
                    let already_dropped = si > 0 && matches!(
                        &func.blocks[b].stmts[si - 1],
                        Statement::Drop { place: prev, .. } if prev == place
                    );
                    if state.moves.owns_storage(place.local.index()) && !already_dropped {
                        if let Ok((ty, _)) = place_type(module, func, place) {
                            if module.type_needs_drop(&ty) {
                                let stage = match rvalue {
                                    Rvalue::Use(Operand::Move(src)) if src.is_plain_local() && src.local != place.local => None,
                                    _ => Some(ty),
                                };
                                p.before_stmt.insert((b, si), (place.clone(), stage));
                            }
                        }
                    }
                }
                // Re-initializing a moved static projection restores it if PartialMoved.
                if module.has_linear_types() && state.moves.owns_storage(place.local.index()) {
                    if let Ok((ty, _)) = place_type(module, func, place) {
                        if module.is_type_linear(&ty) {
                            let path_moved = static_proj_path(&place.projections).is_some_and(|written| {
                                matches!(state.moves.get(place.local.index()), MoveStateView::PartialMoved(set)
                                    if set.iter().any(|m| m.len() <= written.len() && written[..m.len()] == m[..]))
                            });
                            if !path_moved {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_LINEAR_UNCONSUMED",
                                        format!(
                                            "`@linear` value at `{}` overwritten without being consumed",
                                            func.locals[place.local.index()].name
                                        ),
                                        *span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                    }
                }
                if let Some(written) = destination {
                    state.write_loans(place.local, &written, new_borrows);
                }
                if let Some(written) = static_proj_path(&place.projections) {
                    state.moves.restore_partial_move(place.local.index(), &written);
                }
            }
        }
        Statement::WriteGlobal { value, span, .. } => {
            check_operand(module, func, value, state, *span, diags);
        }
        Statement::TableReserve {
            table,
            additional,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            check_operand(module, func, additional, state, *span, diags);
        }
        Statement::TableSet {
            table,
            handle,
            value,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            check_operand(module, func, handle, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            check_operand(module, func, dense_index, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
        }
        Statement::TableRemove {
            table,
            handle,
            dst,
            span,
        }
        | Statement::TableSwapRemove {
            table,
            handle,
            dst,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            check_operand(module, func, handle, state, *span, diags);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(d.local.index());
                }
            }
        }
        Statement::TableRetainMut {
            table,
            extra_args,
            span,
            ..
        }
        | Statement::ColumnsRetainMut {
            columns: table,
            extra_args,
            span,
            ..
        }
        | Statement::TableForEachPairMut {
            table,
            extra_args,
            span,
            ..
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                let mut ps = Vec::new();
                operand_places(ea, &mut ps);
                for p in ps {
                    let loans = state.borrows_for(p.local);
                    if !loans.is_empty() {
                        for brw in loans {
                            if state.conflicts(&brw.target, table) {
                                diags.push(err(
                                    "E_ALIAS_CONFLICT",
                                    format!(
                                        "table callback extra arg `{}` aliases exclusively borrowed table",
                                        func.locals[p.local.index()].name
                                    ),
                                    *span,
                                ));
                            }
                        }
                    } else if state.conflicts(&p, table) {
                        diags.push(err(
                            "E_ALIAS_CONFLICT",
                            "table callback extra arg aliases exclusively borrowed table".to_string(),
                            *span,
                        ));
                    }
                }
            }
        }
        Statement::ColumnsReserve { columns, additional, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
            check_operand(module, func, additional, state, *span, diags);
        }
        Statement::ColumnsClear { columns, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
        }
        Statement::ColumnsPush { columns, value, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
        }
        Statement::ColumnsSetAt { columns, index, value, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
            check_operand(module, func, index, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
        }
        Statement::ColumnsPop { columns, dst, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(d.local.index());
                }
            }
        }
        Statement::ColumnsRemove { columns, index, dst, span }
        | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(func, columns, state, *span, diags);
            check_operand(module, func, index, state, *span, diags);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(d.local.index());
                }
            }
        }
        Statement::ColumnsWithAt {
            columns,
            index,
            mutable,
            extra_args,
            dst,
            span,
            ..
        } => {
            check_place_initialized(func, columns, state, *span, diags);
            if *mutable {
                check_write_exclusivity(func, columns, state, *span, diags);
            }
            check_operand(module, func, index, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                if *mutable {
                    let mut ps = Vec::new();
                    operand_places(ea, &mut ps);
                    for p in ps {
                        let loans = state.borrows_for(p.local);
                        if !loans.is_empty() {
                            for brw in loans {
                                if state.conflicts(&brw.target, columns) {
                                    diags.push(err(
                                        "E_ALIAS_CONFLICT",
                                        format!(
                                            "columns callback extra arg `{}` aliases exclusively borrowed columns",
                                            func.locals[p.local.index()].name
                                        ),
                                        *span,
                                    ));
                                }
                            }
                        } else if state.conflicts(&p, columns) {
                            diags.push(err(
                                "E_ALIAS_CONFLICT",
                                "columns callback extra arg aliases exclusively borrowed columns".to_string(),
                                *span,
                            ));
                        }
                    }
                }
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(d.local.index());
                }
            }
        }
        Statement::Swap { a, b, span } => {
            check_place_initialized(func, a, state, *span, diags);
            check_place_initialized(func, b, state, *span, diags);
            check_write_exclusivity(func, a, state, *span, diags);
            check_write_exclusivity(func, b, state, *span, diags);
            if (a.projections.contains(&Projection::Deref) || b.projections.contains(&Projection::Deref))
                && place_type(module, func, a).is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
            {
                diags.push(err("E_ALIAS_CONFLICT", "cannot exchange borrowed views through an inout parameter".into(), *span));
                return;
            }
            if !a.projections.contains(&Projection::Deref) && !b.projections.contains(&Projection::Deref) {
                // Both sides must snapshot the original loans before either side changes.
                let contents = |place: &Place| {
                    state.projected_loans(place)
                        .filter(|(loan, _)| loan.borrower_path.len() >= place.projections.len())
                        .map(|(loan, suffix)| ActiveBorrow {
                            borrower_path: suffix.to_vec(),
                            ..loan.clone()
                        })
                        .collect()
                };
                let left = contents(a);
                let right = contents(b);
                state.write_loans(a.local, &loan_path(a, state.indices), right);
                state.write_loans(b.local, &loan_path(b, state.indices), left);
            }
        }
        Statement::TablePairMut {
            table,
            handle_a,
            handle_b,
            extra_args,
            span,
            ..
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(func, table, state, *span, diags);
            check_operand(module, func, handle_a, state, *span, diags);
            check_operand(module, func, handle_b, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                let mut ps = Vec::new();
                operand_places(ea, &mut ps);
                for p in ps {
                    let loans = state.borrows_for(p.local);
                    if !loans.is_empty() {
                        for brw in loans {
                            if state.conflicts(&brw.target, table) {
                                diags.push(err(
                                    "E_ALIAS_CONFLICT",
                                    format!(
                                        "table pair_mut extra arg `{}` aliases exclusively borrowed table",
                                        func.locals[p.local.index()].name
                                    ),
                                    *span,
                                ));
                            }
                        }
                    } else if state.conflicts(&p, table) {
                        diags.push(err(
                            "E_ALIAS_CONFLICT",
                            "table pair_mut extra arg aliases exclusively borrowed table".to_string(),
                            *span,
                        ));
                    }
                }
            }
        }
        Statement::CapabilityCall {
            args, dst, span, ..
        } => {
            for a in args {
                check_operand(module, func, a, state, *span, diags);
            }
            check_call_arg_aliasing(func, args, state, *span, diags);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(d.local.index());
                }
            }
        }
        Statement::Print { value, span, .. } => {
            if let Some(v) = value {
                check_operand(module, func, v, state, *span, diags);
            }
        }
        Statement::Drop { place, span } => {
            if place.is_plain_local() {
                if module.has_linear_types() && state.moves.owns_storage(place.local.index()) {
                    check_linear_unconsumed(
                        module,
                        func,
                        place.local,
                        state.moves.get(place.local.index()),
                        *span,
                        "dropped implicitly",
                        diags,
                    );
                }
                check_write_exclusivity(func, place, state, *span, diags);
                invalidate_bound_local(state, place.local);
                state.moves.set_moved(place.local.index());
                state.remove_borrow(place.local);
                state.remove_heap_alloc(place.local);
            }
        }
        Statement::StorageLive { local, .. } => {
            invalidate_bound_local(state, *local);
            state.moves.set_uninit(local.index());
            state.remove_borrow(*local);
            state.remove_heap_alloc(*local);
        }
        Statement::StorageDead { local, span } => {
            let l_idx = local.index();
            if module.has_linear_types() && state.moves.owns_storage(l_idx) {
                check_linear_unconsumed(
                    module,
                    func,
                    *local,
                    state.moves.get(l_idx),
                    *span,
                    "dropped at StorageDead",
                    diags,
                );
            }
            let needs_drop =
                module.type_needs_drop(&func.locals[l_idx].ty) || state.heap_allocs.contains(local);
            if needs_drop && state.moves.owns_storage(l_idx) {
                if let Some(p) = plan {
                    p.before_stmt.insert((b, si), (Place::local(*local), None));
                }
            }
            invalidate_bound_local(state, *local);
            state.moves.set_uninit(l_idx);
            state.remove_borrow(*local);
            state.remove_heap_alloc(*local);
        }
        Statement::Assert { cond, span, .. } => {
            check_operand(module, func, cond, state, *span, diags);
        }
        Statement::Nop { .. } => {}
    }
    let _ = span;
}

fn check_terminator(
    module: &Module,
    func: &Function,
    b: usize,
    term: &Terminator,
    state: &mut FlowState,
    diags: &mut Vec<MirDiagnostic>,
    plan: Option<&mut DropPlan>,
) {
    match term {
        Terminator::Branch { cond, span, .. } => {
            check_operand(module, func, cond, state, *span, diags);
        }
        Terminator::SwitchInt { discr, span, .. } => {
            check_operand(module, func, discr, state, *span, diags);
        }
        Terminator::Call {
            callee,
            args,
            dst,
            span,
            ..
        } => {
            check_operand(module, func, callee, state, *span, diags);
            check_call_arg_aliasing(func, args, state, *span, diags);
            for a in args {
                check_operand(module, func, a, state, *span, diags);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    let l_idx = d.local.index();
                    let mut inherited_borrows: Vec<ActiveBorrow> = Vec::new();
                    if can_hold_borrow(module, &func.locals[l_idx].ty, &mut BTreeSet::new()) {
                        if let Operand::FuncRef(fid) = callee {
                            if let Some(target) = module.functions.get(fid.index()) {
                                let shared_mask = target.return_loan_shared_mask;
                                let mut_mask = target.return_loan_mut_mask;
                                for (i, arg) in args.iter().enumerate().take(64) {
                                    let shared = ((shared_mask >> i) & 1) != 0;
                                    let exclusive = ((mut_mask >> i) & 1) != 0;
                                    if !shared && !exclusive {
                                        continue;
                                    }
                                    let (Operand::Copy(src) | Operand::Move(src)) = arg else {
                                        continue;
                                    };
                                    for (loan, _) in state.projected_loans(src) {
                                        let mut next = ActiveBorrow {
                                            borrower: d.local,
                                            borrower_path: Vec::new(),
                                            ..loan.clone()
                                        };
                                        next.mutable = exclusive;
                                        if !inherited_borrows.contains(&next) {
                                            inherited_borrows.push(next);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if module.has_linear_types() && state.moves.owns_storage(l_idx) {
                        check_linear_unconsumed(
                            module,
                            func,
                            d.local,
                            state.moves.get(l_idx),
                            *span,
                            "overwritten by call result",
                            diags,
                        );
                    }
                    let needs_drop = module.type_needs_drop(&func.locals[l_idx].ty)
                        || state.heap_allocs.contains(&d.local);
                    if needs_drop && state.moves.owns_storage(l_idx) {
                        if let Some(p) = plan {
                            p.before_term.push((b, d.local, *span));
                        }
                    }
                    state.remove_borrow(d.local);
                    invalidate_bound_local(state, d.local);
                    state.moves.set_init(l_idx);
                    state.set_borrows(d.local, inherited_borrows);
                }
            }
        }
        Terminator::Return { span, .. } | Terminator::Trap { span, .. } => {
            if let Terminator::Return { value, .. } = term {
                check_operand(module, func, value, state, *span, diags);
            }
            if matches!(term, Terminator::Return { .. }) && module.has_linear_types() {
                state.moves.for_each_owning(func.locals.len(), |l_idx, move_state| {
                    check_linear_unconsumed(
                        module,
                        func,
                        LocalId(l_idx as u32),
                        move_state,
                        *span,
                        "function returns",
                        diags,
                    );
                });
            }
            // Deterministic LIFO RAII drop of all remaining initialized owning locals.
            if let Some(p) = plan {
                p.before_term.extend(exit_drops(module, func, state).map(|lid| (b, lid, *span)));
            }
        }
        Terminator::Goto(_) | Terminator::Unreachable { .. } => {}
    }
}

fn check_operand(
    module: &Module,
    func: &Function,
    op: &Operand,
    state: &mut FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    match op {
        Operand::Const(_) | Operand::FuncRef(_) => {}
        Operand::Copy(place) => {
            check_place_initialized(func, place, state, span, diags);
            check_read_exclusivity(func, place, false, state, span, diags);
            if let Ok((ty, _)) = place_type(module, func, place) {
                if !module.is_type_copy(&ty) {
                    diags.push(err(
                        "E_COPY_NON_COPY",
                        format!(
                            "cannot copy non-@copy value `{}` of type {:?}",
                            func.locals[place.local.index()].name, ty
                        ),
                    ));
                }
            }
        }
        Operand::Move(place) => {
            check_place_initialized(func, place, state, span, diags);
            if place.projections.iter().any(|p| matches!(p, Projection::Deref)) {
                diags.push(err(
                    "E_MOVE_OUT_OF_BORROW",
                    format!(
                        "cannot move out of borrowed place `{}`",
                        func.locals[place.local.index()].name
                    ),
                ));
                return;
            }
            if let Ok((ty, _)) = place_type(module, func, place) {
                if module.is_type_copy(&ty) {
                    check_read_exclusivity(func, place, false, state, span, diags);
                    return;
                }
            }
            check_write_exclusivity(func, place, state, span, diags);
            if place.is_plain_local() {
                state.moves.set_moved(place.local.index());
                state.remove_heap_alloc(place.local);
            } else if let Some(path) = static_proj_path(&place.projections) {
                state.moves.add_partial_move(place.local.index(), path);
            } else {
                state.moves.set_partial_unknown(place.local.index());
            }
        }
    }
}

fn display_local_label(func: &Function, local: LocalId) -> String {
    let decl = &func.locals[local.index()];
    if decl.is_temporary || crate::trap::is_internal_temp_name(&decl.name) {
        "this temporary expression".to_string()
    } else {
        format!("`{}`", decl.name)
    }
}

fn check_place_initialized(
    func: &Function,
    place: &Place,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    let name = display_local_label(func, place.local);
    match state.moves.get(place.local.index()) {
        MoveStateView::Init => {}
        MoveStateView::Uninit => diags.push(err(
            "E_USE_UNINIT",
            format!("use of possibly uninitialized value {name}"),
        )),
        MoveStateView::Moved | MoveStateView::PartialUnknown => diags.push(err(
            "E_USE_AFTER_MOVE",
            format!("use of moved value {name}"),
        )),
        MoveStateView::MaybeMoved => diags.push(err(
            "E_USE_AFTER_MOVE",
            format!("use of possibly moved value {name}"),
        )),
        MoveStateView::PartialMoved(set) => {
            if place.projections.is_empty() {
                diags.push(err(
                    "E_USE_AFTER_MOVE",
                    format!("use of partially moved value {name}"),
                ));
            } else {
                let prefix = static_proj_prefix(&place.projections);
                if set.iter().any(|moved| static_paths_conflict(&prefix, moved)) {
                    diags.push(err(
                        "E_USE_AFTER_MOVE",
                        format!("use of moved projection of {name}"),
                    ));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_borrow_exclusivity(
    func: &Function,
    target: &Place,
    mutable: bool,
    range: Option<BorrowRange>,
    col_fields: Option<&[u32]>,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    for brw in state.loans_on(target.local) {
        if state.conflicts(&brw.target, target)
            && ranges_overlap(brw.range, range)
            && col_fields_overlap(brw.col_fields.as_deref(), col_fields)
            && (mutable || brw.mutable)
        {
            let kind = if mutable { "mutable" } else { "shared" };
            let other = if brw.mutable { "mutable" } else { "shared" };
            let target_name = display_local_label(func, target.local);
            let borrower_name = display_local_label(func, brw.borrower);
            diags.push(
                MirDiagnostic::error(
                    "E_ALIAS_CONFLICT",
                    format!(
                        "cannot take {kind} borrow of {target_name} while an active {other} borrow ({borrower_name}) overlaps it",
                    ),
                    span,
                )
                .with_func(&func.name)
                .with_secondary(brw.span, "previous borrow created here"),
            );
        }
    }
}

fn check_read_exclusivity(
    func: &Function,
    place: &Place,
    len_only: bool,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    // Accessing through a borrowing local itself (e.g. `*r`) is allowed.
    if place.projections.first() == Some(&Projection::Deref) && state.borrows.contains_key(&place.local) {
        return;
    }
    for brw in state.loans_on(place.local) {
        if brw.borrower == place.local && place.is_plain_local() {
            continue;
        }
        // Slice views lock buffer length and allocation address, so reading the
        // container's length remains sound while a mutable view is active.
        if len_only && brw.is_view {
            continue;
        }
        if brw.mutable && state.conflicts(&brw.target, place) {
            let place_name = display_local_label(func, place.local);
            let borrower_name = display_local_label(func, brw.borrower);
            diags.push(
                MirDiagnostic::error(
                    "E_ALIAS_CONFLICT",
                    format!("cannot read {place_name} while exclusively borrowed by {borrower_name}"),
                    span,
                )
                .with_func(&func.name)
                .with_secondary(brw.span, "mutable borrow created here"),
            );
        }
    }
}

fn check_write_exclusivity(
    func: &Function,
    place: &Place,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    if place.projections.first() == Some(&Projection::Deref) && state.borrows.contains_key(&place.local) {
        return;
    }
    for brw in state.loans_on(place.local) {
        if state.conflicts(&brw.target, place) {
            let kind = if brw.mutable { "mutable" } else { "shared" };
            let place_name = display_local_label(func, place.local);
            let borrower_name = display_local_label(func, brw.borrower);
            diags.push(
                MirDiagnostic::error(
                    "E_ALIAS_CONFLICT",
                    format!("cannot mutate or move {place_name} while active {kind} borrow ({borrower_name}) overlaps it"),
                    span,
                )
                .with_func(&func.name)
                .with_secondary(brw.span, "borrow created here"),
            );
        }
    }
}

fn check_call_arg_aliasing(
    func: &Function,
    args: &[Operand],
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    type ResolvedArg<'a> = (Place, bool, Option<BorrowRange>, Option<&'a [u32]>);
    let resolved: Vec<Vec<ResolvedArg<'_>>> = args
        .iter()
        .map(|arg| match arg {
            Operand::Copy(p) | Operand::Move(p) => {
                if p.is_plain_local() {
                    let loans = state.borrows_for(p.local);
                    if !loans.is_empty() {
                        return loans
                            .iter()
                            .map(|brw| (brw.target.clone(), brw.mutable, brw.range, brw.col_fields.as_deref()))
                            .collect();
                    }
                }
                vec![(p.clone(), false, None, None)]
            }
            _ => Vec::new(),
        })
        .collect();

    for i in 0..resolved.len() {
        for j in (i + 1)..resolved.len() {
            'pair: for (pi, mi, ri, fi) in &resolved[i] {
                for (pj, mj, rj, fj) in &resolved[j] {
                    if (*mi || *mj)
                        && state.conflicts(pi, pj)
                        && ranges_overlap(*ri, *rj)
                        && col_fields_overlap(*fi, *fj)
                    {
                        let target_name = display_local_label(func, pi.local);
                        diags.push(
                            MirDiagnostic::error(
                                "E_ALIAS_CONFLICT",
                                format!(
                                    "call arguments {} and {} violate Law of Exclusivity (overlapping mutable access to {target_name})",
                                    i,
                                    j,
                                ),
                                span,
                            )
                            .with_func(&func.name),
                        );
                        break 'pair;
                    }
                }
            }
        }
    }
}

fn apply_drop_plan(func: &mut Function, plan: DropPlan, report: &mut OwnershipReport) {
    // Work backwards so inserting cleanup never shifts the next insertion.
    for ((b, si), (place, stage)) in plan.before_stmt.into_iter().rev() {
        let span = func.blocks[b].stmts[si].span();
        if let Some(ty) = stage {
            // Evaluate before dropping: the RHS may move fields out of the
            // destination, or a projected write may alias its source.
            let tmp = func.add_local("replacement", ty, false, span);
            let stmts = &mut func.blocks[b].stmts;
            let Statement::Assign { rvalue, .. } = &mut stmts[si] else {
                unreachable!("only assignments stage a replacement")
            };
            let original = std::mem::replace(rvalue, Rvalue::Use(Operand::move_local(tmp)));
            stmts.insert(si, Statement::Assign {
                place: Place::local(tmp), rvalue: original, span,
            });
            stmts.insert(si + 1, Statement::Drop { place, span });
        } else {
            func.blocks[b].stmts.insert(si, Statement::Drop { place, span });
        }
        report.drops_inserted += 1;
    }

    // The plan now contains exactly the drops of initialized temporaries.
    // A backend must not drop moved or extended temporaries at the marker.
    if func.locals.iter().any(|local| local.is_temporary) {
        for block in &mut func.blocks {
            block.stmts.retain(|stmt| !matches!(stmt, Statement::StorageDead { local, .. }
                if func.locals[local.index()].is_temporary));
        }
    }

    // A return projection has to be evaluated before destroying its owner.
    // Stage it before *all* return drops, including any index dependencies.
    // A projection through a slice can reference a different local from
    // its backing owner. Stage once whenever this exit performs cleanup.
    for &(b, _, span) in &plan.before_term {
        if let Terminator::Return { value: Operand::Move(p) | Operand::Copy(p), .. } =
            &func.blocks[b].terminator
        {
            if !p.is_plain_local() {
                let tmp = func.add_local("return_value", func.ret_ty.clone(), false, span);
                let block = &mut func.blocks[b];
                if let Terminator::Return { value, .. } = &mut block.terminator {
                    let original = std::mem::replace(value, Operand::move_local(tmp));
                    block.stmts.push(Statement::Assign {
                        place: Place::local(tmp), rvalue: Rvalue::Use(original), span,
                    });
                }
            }
        }
    }

    // 2. Insert before-term drops (for exits and Call dst overwrites).
    for (b, lid, span) in plan.before_term {
        func.blocks[b].stmts.push(Statement::Drop {
            place: Place::local(lid),
            span,
        });
        report.drops_inserted += 1;
    }

    // 3. Insert edge drops (splitting critical edges if predecessor has multiple successors).
    let mut edge_groups: BTreeMap<(usize, usize), Vec<(LocalId, Span)>> = BTreeMap::new();
    for (pred, succ, lid, span) in plan.on_edge {
        edge_groups.entry((pred, succ)).or_default().push((lid, span));
    }
    for ((pred, succ), drops) in edge_groups {
        // A call has a single successor, but its result is not initialized
        // until the call returns. Only an unconditional jump can be folded.
        if matches!(func.blocks[pred].terminator, Terminator::Goto(_)) {
            for (lid, span) in drops {
                func.blocks[pred].stmts.push(Statement::Drop {
                    place: Place::local(lid),
                    span,
                });
                report.drops_inserted += 1;
            }
        } else {
            let new_bid = BlockId(func.blocks.len() as u32);
            let mut stmts = Vec::with_capacity(drops.len());
            for (lid, span) in drops {
                stmts.push(Statement::Drop {
                    place: Place::local(lid),
                    span,
                });
                report.drops_inserted += 1;
            }
            func.blocks.push(BasicBlock {
                id: new_bid,
                stmts,
                terminator: Terminator::Goto(BlockId(succ as u32)),
            });
            redirect_successor(&mut func.blocks[pred].terminator, BlockId(succ as u32), new_bid);
            report.critical_edges_split += 1;
        }
    }
}

fn redirect_successor(term: &mut Terminator, from: BlockId, to: BlockId) {
    match term {
        Terminator::Goto(b) if *b == from => *b = to,
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } => {
            if *then_block == from {
                *then_block = to;
            }
            if *else_block == from {
                *else_block = to;
            }
        }
        Terminator::SwitchInt {
            targets, otherwise, ..
        } => {
            for (_, b) in targets.iter_mut() {
                if *b == from {
                    *b = to;
                }
            }
            if *otherwise == from {
                *otherwise = to;
            }
        }
        Terminator::Call { next, .. } if *next == from => *next = to,
        _ => {}
    }
}

#[test]
fn joins_propagate_new_loans_and_allocations_even_when_moves_are_stable() {
    let mut state = FlowState {
        indices: &[IndexFact::Dynamic; 4],
        single_def: &[false; 4],
        moves: MoveStates::entry(4, 4),
        borrows: Rc::new(BTreeMap::new()),
        targets: Rc::new(BTreeSet::new()),
        bounds: Rc::new(BTreeSet::new()),
        heap_allocs: Rc::new(BTreeSet::new()),
    };
    let mut incoming = state.clone();
    assert!(!state.join_from(&incoming));
    let borrower = LocalId(2);
    for owner in [LocalId(0), LocalId(1)] {
        Rc::make_mut(&mut incoming.targets).insert(owner);
        Rc::make_mut(&mut incoming.borrows).insert(borrower, vec![ActiveBorrow {
            borrower,
            borrower_path: Vec::new(),
            target: Place::local(owner),
            mutable: false,
            is_view: true,
            range: None,
            col_fields: None,
            span: Span::synthetic(),
        }]);
        assert!(state.join_from(&incoming));
        assert!(!state.join_from(&incoming));
    }
    assert_eq!(state.borrows_for(borrower).len(), 2);
    incoming.set_heap_alloc(LocalId(3));
    assert!(state.join_from(&incoming));
    assert!(state.heap_allocs.contains(&LocalId(3)));
    assert!(!state.join_from(&incoming));
}

#[test]
fn loop_propagates_a_late_owner_through_a_long_chain() {
    let span = Span::synthetic();
    let mut f = Function::new("shift", Type::U32, span);
    let first = f.add_param("first", Type::U32, true, span);
    let late = f.add_param("late", Type::U32, true, span);
    let repeat = f.add_param("repeat", Type::Bool, false, span);
    let entry = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    let borrow = |local| Rvalue::Borrow { place: Place::local(local), mutable: false };
    let chain: [LocalId; 80] = std::array::from_fn(|i| {
        let ty = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
        let local = f.add_local(format!("r{i}"), ty, true, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: borrow(first), span,
        });
        local
    });
    for pair in chain.windows(2) {
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(pair[0]), rvalue: Rvalue::Use(Operand::copy_local(pair[1])), span,
        });
    }
    f.block_mut(entry).set_term(Terminator::Goto(body));
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(chain[chain.len() - 1]), rvalue: borrow(late), span,
    });
    f.block_mut(body).set_term(Terminator::Branch {
        cond: Operand::copy_local(repeat), then_block: body, else_block: exit, span,
    });
    f.block_mut(exit).push(Statement::Assign {
        place: Place::local(late), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span,
    });
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(chain[0]).deref()), span,
    });
    let (errors, _) = analyze_function(&Module::new("chain"), &f);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
}

#[test]
fn array_rebuilds_consume_an_index_and_reborrows_follow_the_selected_owner() {
    use crate::ir::AggregateKind;
    let span = Span::synthetic();
    let shared = |inner| Type::Ref { mutable: false, inner: Box::new(inner) };
    let mut f = Function::new("array", Type::U32, span);
    let owners = ["x", "y"].map(|name| f.add_param(name, Type::U32, true, span));
    let dynamic = f.add_param("i", Type::U32, false, span);
    let repeat = f.add_param("repeat", Type::Bool, false, span);
    let zero = f.add_local("zero", Type::U32, false, span);
    let one = f.add_local("one", Type::U32, false, span);
    let array = f.add_local("array", Type::Array(Box::new(shared(Type::U32)), 2), true, span);
    let selected = f.add_local("selected", shared(shared(Type::U32)), false, span);
    let entry = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    for (local, n) in [(zero, 0), (one, 1)] {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(n))), span,
        });
    }
    let refs = owners.map(|owner| {
        let local = f.add_local(format!("r{}", owner.index()), shared(Type::U32), false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(owner) }, span,
        });
        Operand::copy_local(local)
    });
    let rebuild = |operands| Statement::Assign {
        place: Place::local(array),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Array(shared(Type::U32)), operands },
        span,
    };
    let element = |index| Place::local(array).index(index);
    f.block_mut(entry).push(rebuild(refs.to_vec()));
    f.block_mut(entry).set_term(Terminator::Goto(body));
    f.block_mut(body).push(rebuild(vec![Operand::Copy(element(zero)), Operand::Copy(element(one))]));
    f.block_mut(body).set_term(Terminator::Branch {
        cond: Operand::copy_local(repeat), then_block: body, else_block: exit, span,
    });

    // Check a finite transfer first so an ever-growing path fails before the fixpoint pass.
    let module = Module::new("array");
    let (rpo, cycles) = control_flow::order_and_cycles(&f);
    let live = compute_liveness(&f, &rpo, &cycles);
    let mut state = FlowState::entry_for(&f, &live.indices, &live.single_def);
    for block in [entry, body, body] {
        transfer_block(&module, &f, block.index(), &mut state, &live, &mut Vec::new(), None);
        let loans = state.borrows_for(array);
        assert_eq!(loans.len(), 2);
        assert!(loans.iter().all(|loan| loan.borrower_path.len() == 1));
    }

    let verify = |mut f: Function, index, owner| {
        f.block_mut(exit).push(Statement::Assign {
            place: Place::local(selected), rvalue: Rvalue::Borrow { mutable: false, place: element(index) }, span,
        });
        f.block_mut(exit).push(Statement::Assign {
            place: Place::local(owner), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))), span,
        });
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(selected).deref().deref()), span,
        });
        let mut m = Module::new("array");
        m.add_function(f);
        crate::verify_all(&mut m)
    };
    let rejects = |f, index, owner| {
        let errors = verify(f, index, owner).expect_err("the selected owner is still borrowed");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
    };
    verify(f.clone(), zero, owners[1]).expect("distinct constant element");
    rejects(f.clone(), zero, owners[0]);
    for owner in owners {
        rejects(f.clone(), dynamic, owner);
    }
    f.block_mut(exit).push(Statement::Swap { a: element(zero), b: element(one), span });
    verify(f.clone(), zero, owners[0]).expect("old owner moved to the other element");
    rejects(f.clone(), zero, owners[1]);
    rejects(f, one, owners[0]);
}

#[test]
fn reborrow_of_a_swapped_slice_field_keeps_its_backing_array_live() {
    let span = Span::synthetic();
    let slice = Type::Slice { mutable: false, elem: Box::new(Type::U32) };
    let mut f = Function::new("swap_views", Type::U32, span);
    let owners = ["x", "y"].map(|name| {
        f.add_param(name, Type::Array(Box::new(Type::U32), 2), true, span)
    });
    let index = f.add_param("index", Type::U32, false, span);
    let pair = f.add_local("pair", Type::Tuple(vec![slice.clone(), slice.clone()]), true, span);
    let item = f.add_local("item", Type::Ref { mutable: false, inner: Box::new(Type::U32) }, false, span);
    let entry = f.add_block();
    let views = owners.map(|owner| {
        let local = f.add_local(format!("v{}", owner.index()), slice.clone(), false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::Subslice {
                place: Place::local(owner),
                start: Operand::Const(ConstValue::U64(0)),
                end: Operand::Const(ConstValue::U64(2)),
                mutable: false,
            },
            span,
        });
        Operand::copy_local(local)
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(pair),
        rvalue: Rvalue::Aggregate { kind: crate::ir::AggregateKind::Tuple, operands: views.to_vec() },
        span,
    });
    let field = |i| Place::local(pair).field(i);
    f.block_mut(entry).push(Statement::Swap { a: field(0), b: field(1), span });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Borrow { place: field(0).index(index), mutable: false },
        span,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(item).deref()), span,
    });
    let verify = |mut f: Function, owner| {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(owner).index(index),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(7))),
            span,
        });
        let mut module = Module::new("swap");
        module.add_function(f);
        crate::verify_all(&mut module)
    };
    verify(f.clone(), owners[0]).expect("the old owner is now under the unused field");
    let errors = verify(f, owners[1]).expect_err("the reborrow retains the new owner");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
}

#[test]
fn sparse_live_words_survive_overlapping_unions_and_removals() {
    let mut a = LocalBitSet::with_len(8193);
    let mut b = a.clone();
    for bit in [0, 63, 64, 4095, 4096, 8192] {
        assert!(a.insert(bit));
        assert!(!a.insert(bit));
    }
    b.insert(3);
    b.insert(64);
    b.insert(8192);
    a.remove(0);
    a.remove(4096);
    assert!(b.union_from(&a));
    assert!(!b.union_from(&a));
    for bit in 0..8193 {
        assert_eq!(b.contains(bit), matches!(bit, 3 | 63 | 64 | 4095 | 8192));
    }
    b.clear();
    assert!(!b.union_from(&LocalBitSet::with_len(8193)));
    assert!(b.union_from(&a));
    assert!(a == b);
}
