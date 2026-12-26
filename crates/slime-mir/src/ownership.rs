use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    BasicBlock, ConstValue, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, LocalId, Type};
use crate::verify::place_type;

#[derive(Clone, Debug, Default)]
pub struct OwnershipReport {
    pub drops_inserted: usize,
    pub critical_edges_split: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum StaticProj {
    Field(u32),
    Downcast(u32),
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct FlowState<'a> {
    indices: &'a [IndexFact],
    single_def: &'a [bool],
    moves: Vec<MoveState>,
    borrows: BTreeMap<LocalId, Vec<ActiveBorrow>>,
    heap_allocs: BTreeSet<LocalId>,
}

impl<'a> FlowState<'a> {
    fn conflicts(&self, a: &Place, b: &Place) -> bool {
        places_conflict_with_indices(a, b, self.indices)
    }

    fn borrows_for(&self, local: LocalId) -> &[ActiveBorrow] {
        self.borrows.get(&local).map_or(&[], Vec::as_slice)
    }

    fn all_borrows(&self) -> impl Iterator<Item = &ActiveBorrow> {
        self.borrows.values().flatten()
    }

    fn entry_for(func: &Function, indices: &'a [IndexFact], single_def: &'a [bool]) -> Self {
        let mut moves = vec![MoveState::Uninit; func.locals.len()];
        for m in moves.iter_mut().take(func.param_count) {
            *m = MoveState::Init;
        }
        Self {
            indices,
            single_def,
            moves,
            borrows: BTreeMap::new(),
            heap_allocs: BTreeSet::new(),
        }
    }

    fn join(&self, other: &Self) -> Self {
        let moves = self
            .moves
            .iter()
            .zip(&other.moves)
            .map(|(a, b)| a.join(b))
            .collect();
        let mut borrows = self.borrows.clone();
        for (k, vs) in &other.borrows {
            let entry = borrows.entry(*k).or_default();
            for v in vs {
                if !entry.contains(v) {
                    entry.push(v.clone());
                }
            }
        }
        let heap_allocs = self
            .heap_allocs
            .union(&other.heap_allocs)
            .copied()
            .collect();
        Self {
            indices: self.indices,
            single_def: self.single_def,
            moves,
            borrows,
            heap_allocs,
        }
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

fn place_read_locals(p: &Place, out: &mut BTreeSet<LocalId>) {
    out.insert(p.local);
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

fn add_op_locals(op: &Operand, uses: &mut BTreeSet<LocalId>) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        place_read_locals(p, uses);
    }
}

fn stmt_uses_and_def(stmt: &Statement) -> (BTreeSet<LocalId>, Option<LocalId>) {
    let mut uses = BTreeSet::new();
    let mut def = None;
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if place.is_plain_local() {
                def = Some(place.local);
            } else {
                place_read_locals(place, &mut uses);
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp { operand: op, .. }
                | Rvalue::Cast { operand: op, .. } => add_op_locals(op, &mut uses),
                Rvalue::Subslice { place, start, end, .. } => {
                    place_read_locals(place, &mut uses);
                    add_op_locals(start, &mut uses);
                    add_op_locals(end, &mut uses);
                }
                Rvalue::Borrow { place: bp, .. } | Rvalue::EnumTag(bp) | Rvalue::Len(bp) => {
                    place_read_locals(bp, &mut uses)
                }
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    add_op_locals(lhs, &mut uses);
                    add_op_locals(rhs, &mut uses);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        add_op_locals(op, &mut uses);
                    }
                }
                Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
                Rvalue::TableNew { capacity, .. } => add_op_locals(capacity, &mut uses),
                Rvalue::SliceOffset { base, sub } => {
                    place_read_locals(base, &mut uses);
                    place_read_locals(sub, &mut uses);
                }
                Rvalue::BufferView { table, .. }
                | Rvalue::FreezeBuffer { table }
                | Rvalue::TableLen { table } => place_read_locals(table, &mut uses),
                Rvalue::TableContains { table, handle }
                | Rvalue::TableGet { table, handle }
                | Rvalue::TableGetMut { table, handle } => {
                    place_read_locals(table, &mut uses);
                    add_op_locals(handle, &mut uses);
                }
                Rvalue::TableInsert { table, value }
                | Rvalue::TableTryInsert { table, value, .. } => {
                    place_read_locals(table, &mut uses);
                    add_op_locals(value, &mut uses);
                }
                Rvalue::TableGetAt { table, dense_index }
                | Rvalue::TableHandleAt { table, dense_index }
                | Rvalue::ColumnsGetAt { columns: table, index: dense_index } => {
                    place_read_locals(table, &mut uses);
                    add_op_locals(dense_index, &mut uses);
                }
                Rvalue::ColumnsNew { capacity, .. } => add_op_locals(capacity, &mut uses),
                Rvalue::ColumnsLen { columns: table }
                | Rvalue::ColumnsCap { columns: table }
                | Rvalue::ColumnsProject { columns: table, .. }
                | Rvalue::ColumnsViewLen { view: table }
                | Rvalue::ColumnsViewField { view: table, .. }
                | Rvalue::TableIntoColumns { table }
                | Rvalue::ColumnsIntoTable { columns: table, .. } => {
                    place_read_locals(table, &mut uses)
                }
                Rvalue::ColumnsTryPush { columns, value, .. } => {
                    place_read_locals(columns, &mut uses);
                    add_op_locals(value, &mut uses);
                }
                Rvalue::Alloc { count, .. } => add_op_locals(count, &mut uses),
            }
        }
        Statement::WriteGlobal { value, .. } => add_op_locals(value, &mut uses),
        Statement::TableReserve {
            table, additional, ..
        } => {
            place_read_locals(table, &mut uses);
            add_op_locals(additional, &mut uses);
        }
        Statement::TableSet {
            table,
            handle,
            value,
            ..
        } => {
            place_read_locals(table, &mut uses);
            add_op_locals(handle, &mut uses);
            add_op_locals(value, &mut uses);
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            ..
        } => {
            place_read_locals(table, &mut uses);
            add_op_locals(dense_index, &mut uses);
            add_op_locals(value, &mut uses);
        }
        Statement::TableRemove {
            table, handle, dst, ..
        }
        | Statement::TableSwapRemove {
            table, handle, dst, ..
        } => {
            place_read_locals(table, &mut uses);
            add_op_locals(handle, &mut uses);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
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
            place_read_locals(table, &mut uses);
            for a in extra_args {
                add_op_locals(a, &mut uses);
            }
        }
        Statement::ColumnsReserve { columns, additional, .. } => {
            place_read_locals(columns, &mut uses);
            add_op_locals(additional, &mut uses);
        }
        Statement::ColumnsClear { columns, .. } => place_read_locals(columns, &mut uses),
        Statement::ColumnsPush { columns, value, .. } => {
            place_read_locals(columns, &mut uses);
            add_op_locals(value, &mut uses);
        }
        Statement::ColumnsSetAt { columns, index, value, .. } => {
            place_read_locals(columns, &mut uses);
            add_op_locals(index, &mut uses);
            add_op_locals(value, &mut uses);
        }
        Statement::ColumnsPop { columns, dst, .. } => {
            place_read_locals(columns, &mut uses);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
                }
            }
        }
        Statement::ColumnsRemove { columns, index, dst, .. }
        | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
            place_read_locals(columns, &mut uses);
            add_op_locals(index, &mut uses);
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
                }
            }
        }
        Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
            place_read_locals(columns, &mut uses);
            add_op_locals(index, &mut uses);
            for a in extra_args {
                add_op_locals(a, &mut uses);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
                }
            }
        }
        Statement::Swap { a, b, .. } => {
            place_read_locals(a, &mut uses);
            place_read_locals(b, &mut uses);
        }
        Statement::TablePairMut {
            table,
            handle_a,
            handle_b,
            extra_args,
            ..
        } => {
            place_read_locals(table, &mut uses);
            add_op_locals(handle_a, &mut uses);
            add_op_locals(handle_b, &mut uses);
            for a in extra_args {
                add_op_locals(a, &mut uses);
            }
        }
        Statement::CapabilityCall { args, dst, .. } => {
            for a in args {
                add_op_locals(a, &mut uses);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
                }
            }
        }
        Statement::Print { value, .. } => {
            if let Some(v) = value {
                add_op_locals(v, &mut uses);
            }
        }
        Statement::Drop { place, .. } => place_read_locals(place, &mut uses),
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
            def = Some(*local);
        }
        Statement::Assert { cond, .. } => add_op_locals(cond, &mut uses),
        Statement::Nop { .. } => {}
    }
    (uses, def)
}

fn term_uses_and_def(term: &Terminator) -> (BTreeSet<LocalId>, Option<LocalId>) {
    let mut uses = BTreeSet::new();
    let mut def = None;
    let mut add_op = |op: &Operand| {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            place_read_locals(p, &mut uses);
        }
    };
    match term {
        Terminator::Branch { cond, .. } => add_op(cond),
        Terminator::SwitchInt { discr, .. } => add_op(discr),
        Terminator::Call {
            callee, args, dst, ..
        } => {
            add_op(callee);
            for a in args {
                add_op(a);
            }
            if let Some(d) = dst {
                if d.is_plain_local() {
                    def = Some(d.local);
                } else {
                    place_read_locals(d, &mut uses);
                }
            }
        }
        Terminator::Return { value, .. } => add_op(value),
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
    (uses, def)
}

struct Liveness {
    indices: Vec<IndexFact>,
    single_def: Vec<bool>,
    live_in: Vec<BTreeSet<LocalId>>,
    live_after_stmt: Vec<Vec<BTreeSet<LocalId>>>,
    live_before_term: Vec<BTreeSet<LocalId>>,
}

fn compute_liveness(func: &Function) -> Liveness {
    let n = func.blocks.len();
    let mut live_in = vec![BTreeSet::new(); n];
    let mut live_out = vec![BTreeSet::new(); n];

    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..n).rev() {
            let mut out = BTreeSet::new();
            for succ in func.blocks[b].terminator.successors() {
                out.extend(&live_in[succ.index()]);
            }
            let mut cur = out.clone();
            let (t_uses, t_def) = term_uses_and_def(&func.blocks[b].terminator);
            if let Some(d) = t_def {
                cur.remove(&d);
            }
            cur.extend(t_uses);

            for stmt in func.blocks[b].stmts.iter().rev() {
                let (s_uses, s_def) = stmt_uses_and_def(stmt);
                if let Some(d) = s_def {
                    cur.remove(&d);
                }
                cur.extend(s_uses);
            }

            if out != live_out[b] || cur != live_in[b] {
                live_out[b] = out;
                live_in[b] = cur;
                changed = true;
            }
        }
    }

    let mut indices = vec![IndexFact::Unseen; func.locals.len()];
    let mut def_counts = vec![0usize; func.locals.len()];
    let mut mut_borrowed = vec![false; func.locals.len()];
    indices[..func.param_count].fill(IndexFact::Dynamic);
    def_counts[..func.param_count].fill(1);
    let mut live_after_stmt = Vec::with_capacity(n);
    let mut live_before_term = Vec::with_capacity(n);
    for b in 0..n {
        let mut cur = live_out[b].clone();
        let (t_uses, t_def) = term_uses_and_def(&func.blocks[b].terminator);
        if let Some(d) = t_def {
            def_counts[d.index()] += 1;
            indices[d.index()] = IndexFact::Dynamic;
            cur.remove(&d);
        }
        cur.extend(t_uses);
        live_before_term.push(cur.clone());

        let stmts = &func.blocks[b].stmts;
        let mut after = vec![BTreeSet::new(); stmts.len()];
        for i in (0..stmts.len()).rev() {
            after[i] = cur.clone();
            let (s_uses, s_def) = stmt_uses_and_def(&stmts[i]);
            if let Some(d) = s_def {
                def_counts[d.index()] += 1;
                indices[d.index()].define(&stmts[i]);
                cur.remove(&d);
            }
            if let Statement::Assign { rvalue: Rvalue::Borrow { mutable: true, place }, .. } = &stmts[i] {
                mut_borrowed[place.local.index()] = true;
                indices[place.local.index()] = IndexFact::Dynamic;
            }
            cur.extend(s_uses);
        }
        live_after_stmt.push(after);
    }

    let in_cycle: Vec<bool> = (0..n)
        .map(|start| {
            let mut seen = vec![false; n];
            let mut stack: Vec<usize> = func.blocks[start]
                .terminator
                .successors()
                .into_iter()
                .map(|s| s.index())
                .collect();
            while let Some(cur) = stack.pop() {
                if cur == start {
                    return true;
                }
                if cur < n && !seen[cur] {
                    seen[cur] = true;
                    for next in func.blocks[cur].terminator.successors() {
                        stack.push(next.index());
                    }
                }
            }
            false
        })
        .collect();
    let single_def: Vec<bool> = def_counts
        .iter()
        .zip(&mut_borrowed)
        .map(|(&defs, &borrowed)| defs == 1 && !borrowed)
        .collect();
    // Propagate constant values across plain copies, widening casts, and checked adds
    // of acyclic single-definition temporaries so constant slice bounds stay exact on 32/64-bit targets.
    let mut propagated = true;
    while propagated {
        propagated = false;
        for (bi, block) in func.blocks.iter().enumerate() {
            if in_cycle[bi] {
                continue;
            }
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
        live_after_stmt,
        live_before_term,
    }
}

// A call writes its destination only after the callee has consumed the
// arguments. Make the write explicit when the destination owns resources and
// either aliases an argument or is a projection. The normal assignment pass
// then handles reinitialization, overwrite drops and borrow checking.
fn stage_call_results(module: &mut Module, fi: usize) {
    for b in 0..module.functions[fi].blocks.len() {
        let f = &module.functions[fi];
        let term = &f.blocks[b].terminator;
        let Terminator::Call { dst: Some(dst), next, span, .. } = term else {
            continue;
        };
        let Ok((ty, _)) = place_type(module, f, dst) else { continue };
        if !module.type_needs_drop(&ty)
            || (dst.is_plain_local() && !term_uses_and_def(term).0.contains(&dst.local))
        {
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
    for fi in 0..func_count {
        if already_verified[fi] {
            continue;
        }
        stage_call_results(module, fi);
        // Check against immutable snapshot of module for type/copy/drop queries.
        let (func_diags, plan) = {
            let func = &module.functions[fi];
            analyze_function(module, func)
        };
        if !func_diags.is_empty() {
            diags.extend(func_diags);
            continue;
        }
        if let Some(plan) = plan {
            apply_drop_plan(&mut module.functions[fi], plan, &mut report);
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

fn compute_rpo(func: &Function) -> Vec<usize> {
    let n = func.blocks.len();
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    let entry = func.entry_block.index();
    visited[entry] = true;
    let mut stack = vec![(entry, 0usize)];
    while let Some((b, next_i)) = stack.last_mut() {
        let succs = func.blocks[*b].terminator.successors();
        if *next_i < succs.len() {
            let s = succs[*next_i].index();
            *next_i += 1;
            if s < n && !visited[s] {
                visited[s] = true;
                stack.push((s, 0));
            }
        } else {
            postorder.push(*b);
            stack.pop();
        }
    }
    postorder.reverse();
    postorder
}

fn analyze_function(module: &Module, func: &Function) -> (Vec<MirDiagnostic>, Option<DropPlan>) {
    let mut diags = Vec::new();
    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        return (diags, None);
    }

    let liveness = compute_liveness(func);
    let n = func.blocks.len();
    let rpo = compute_rpo(func);
    let mut in_states: Vec<Option<FlowState>> = vec![None; n];
    in_states[func.entry_block.index()] = Some(FlowState::entry_for(
        func,
        &liveness.indices,
        &liveness.single_def,
    ));

    // Fixpoint dataflow in reverse postorder so sequential loops converge in a
    // few passes without dropping late-block states.
    let mut dirty = vec![false; n];
    dirty[func.entry_block.index()] = true;
    let mut rounds = 0usize;
    let max_rounds = n.saturating_mul(2).max(64);
    while rounds < max_rounds {
        rounds += 1;
        let mut changed = false;
        for &b in &rpo {
            if !dirty[b] {
                continue;
            }
            dirty[b] = false;
            let Some(mut state) = in_states[b].clone() else {
                continue;
            };
            prune_dead_borrows(&mut state, &liveness.live_in[b]);
            let mut dummy = Vec::new();
            transfer_block(module, func, b, &mut state, &liveness, &mut dummy, None);

            for succ in func.blocks[b].terminator.successors() {
                let s = succ.index();
                let next = match &in_states[s] {
                    None => Some(state.clone()),
                    Some(existing) => {
                        let joined = existing.join(&state);
                        if joined != *existing {
                            Some(joined)
                        } else {
                            None
                        }
                    }
                };
                if let Some(updated) = next {
                    in_states[s] = Some(updated);
                    dirty[s] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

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

        // Edge drops for locals initialized on exit from `b` but moved/maybe-moved on entry to `succ`.
        for succ in func.blocks[b].terminator.successors() {
            let s = succ.index();
            if let Some(ref succ_in) = in_states[s] {
                // Only needed when `succ_in` is MaybeMoved/Moved while `b`'s exit is Init.
                for l_idx in (0..func.locals.len()).rev() {
                    let lid = LocalId(l_idx as u32);
                    let needs_drop =
                        module.type_needs_drop(&func.locals[l_idx].ty) || state.heap_allocs.contains(&lid);
                    if !needs_drop {
                        continue;
                    }
                    if state.moves[l_idx].owns_storage()
                        && matches!(succ_in.moves[l_idx], MoveState::Moved | MoveState::MaybeMoved)
                        && !liveness.live_in[s].contains(&lid)
                    {
                        plan.on_edge.push((b, s, lid, func.blocks[b].terminator.span()));
                    }
                }
            }
        }
    }

    if diags.is_empty() {
        (diags, Some(plan))
    } else {
        (diags, None)
    }
}

fn prune_dead_borrows(state: &mut FlowState, live: &BTreeSet<LocalId>) {
    state.borrows.retain(|borrower, _| live.contains(borrower));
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
    for (si, stmt) in block.stmts.iter().enumerate() {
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
        prune_dead_borrows(state, &liveness.live_after_stmt[b][si]);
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
    prune_dead_borrows(state, &liveness.live_before_term[b]);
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
    let target = BoundVal::Local(local);
    for loans in state.borrows.values_mut() {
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
    move_state: &MoveState,
) -> bool {
    match (ty, move_state) {
        (Type::Struct(sid), MoveState::Init) => module.structs.get(sid.index()).is_some_and(|def| {
            def.fields.iter().all(|f| !module.is_type_linear(&f.ty))
        }),
        (Type::Tuple(elems), MoveState::Init) => elems.iter().all(|e| !module.is_type_linear(e)),
        (Type::Enum(_), MoveState::Init) => true,
        (Type::Struct(sid), MoveState::PartialMoved(moved)) => {
            module.structs.get(sid.index()).is_some_and(|def| {
                def.fields.iter().enumerate().all(|(i, f)| {
                    !module.is_type_linear(&f.ty)
                        || linear_fields_all_moved(module, &f.ty, moved, &[StaticProj::Field(i as u32)])
                })
            })
        }
        (Type::Tuple(elems), MoveState::PartialMoved(moved)) => {
            elems.iter().enumerate().all(|(i, e)| {
                !module.is_type_linear(e)
                    || linear_fields_all_moved(module, e, moved, &[StaticProj::Field(i as u32)])
            })
        }
        (Type::Enum(eid), MoveState::PartialMoved(moved)) => {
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
    move_state: &MoveState,
    span: Span,
    reason: &str,
    diags: &mut Vec<MirDiagnostic>,
) {
    let ty = &func.locals[local.index()].ty;
    if !module.is_type_linear(ty) {
        return;
    }
    if let MoveState::PartialMoved(moved) = move_state {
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
                    if place.is_plain_local() {
                        new_borrows.push(ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            target: target.clone(),
                            mutable: *mutable,
                            is_view: matches!(rvalue, Rvalue::BufferView { .. }),
                            range: None,
                            col_fields: None,
                            span: *span,
                        });
                        if matches!(rvalue, Rvalue::Borrow { .. }) {
                            if target.is_plain_local() {
                                for loan in state.borrows_for(target.local) {
                                    if loan.borrower_path.is_empty() {
                                        new_borrows.push(ActiveBorrow {
                                            borrower: place.local,
                                            ..loan.clone()
                                        });
                                    }
                                }
                            } else if func.locals[target.local.index()].ty.is_slice() {
                                for loan in state.borrows_for(target.local) {
                                    if loan.borrower_path.is_empty() && loan.is_view {
                                        new_borrows.push(ActiveBorrow {
                                            borrower: place.local,
                                            mutable: *mutable,
                                            is_view: false,
                                            ..loan.clone()
                                        });
                                    }
                                }
                            }
                        }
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
                    if place.is_plain_local() && func.locals[place.local.index()].ty.is_slice() {
                        let source_prefix = static_proj_prefix(&source.projections);
                        let inherited: Vec<&ActiveBorrow> = state
                            .borrows_for(source.local)
                            .iter()
                            .filter(|loan| static_paths_conflict(&loan.borrower_path, &source_prefix))
                            .collect();
                        if inherited.is_empty() {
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
                    if place.is_plain_local() {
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
                    if place.is_plain_local() {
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
                    }
                }
                Rvalue::ColumnsViewField { view, field_pos } => {
                    check_place_initialized(func, view, state, *span, diags);
                    if place.is_plain_local() {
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
            if place.is_plain_local()
                && can_hold_borrow(
                    module,
                    &func.locals[place.local.index()].ty,
                    &mut BTreeSet::new(),
                )
            {
                match rvalue {
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) => {
                        let src_prefix = static_proj_prefix(&src.projections);
                        for loan in state.borrows_for(src.local) {
                            if static_paths_conflict(&loan.borrower_path, &src_prefix) {
                                let remaining = if loan.borrower_path.len() > src_prefix.len() {
                                    loan.borrower_path[src_prefix.len()..].to_vec()
                                } else {
                                    Vec::new()
                                };
                                let next = ActiveBorrow {
                                    borrower: place.local,
                                    borrower_path: remaining,
                                    ..loan.clone()
                                };
                                if !new_borrows.contains(&next) {
                                    new_borrows.push(next);
                                }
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
                            let src_prefix = static_proj_prefix(&src.projections);
                            for loan in state.borrows_for(src.local) {
                                if !static_paths_conflict(&loan.borrower_path, &src_prefix) {
                                    continue;
                                }
                                let mut path = Vec::new();
                                if let Some(v) = variant {
                                    path.push(StaticProj::Downcast(v));
                                }
                                path.push(StaticProj::Field(field_idx as u32));
                                if loan.borrower_path.len() > src_prefix.len() {
                                    path.extend_from_slice(&loan.borrower_path[src_prefix.len()..]);
                                }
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

            // Now update LHS.
            if place.is_plain_local() {
                let l_idx = place.local.index();
                if module.has_linear_types() && state.moves[l_idx].owns_storage() {
                    check_linear_unconsumed(
                        module,
                        func,
                        place.local,
                        &state.moves[l_idx],
                        *span,
                        "overwritten by assignment",
                        diags,
                    );
                }
                // Overwriting a previously initialized owning local drops the old value deterministically.
                let needs_drop = module.type_needs_drop(&func.locals[l_idx].ty)
                    || state.heap_allocs.contains(&place.local);
                if needs_drop && state.moves[l_idx].owns_storage() {
                    if let Some(p) = plan {
                        let stage = stmt_uses_and_def(stmt).0.contains(&place.local)
                            .then(|| func.locals[l_idx].ty.clone());
                        p.before_stmt.insert((b, si), (place.clone(), stage));
                    }
                }
                // Ending previous borrow held by `place.local`.
                state.borrows.remove(&place.local);
                // Reassigning a bound local widens any live borrow range that referenced its old value.
                invalidate_bound_local(state, place.local);
                // Reject writing to a plain local that is currently borrowed by another live ref.
                check_write_exclusivity(func, place, state, *span, diags);
                state.moves[l_idx] = MoveState::Init;
                if is_alloc {
                    state.heap_allocs.insert(place.local);
                } else {
                    state.heap_allocs.remove(&place.local);
                }
                if !new_borrows.is_empty() {
                    state.borrows.insert(place.local, new_borrows);
                }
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
                    if state.moves[place.local.index()].owns_storage() && !already_dropped {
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
                if module.has_linear_types() && state.moves[place.local.index()].owns_storage() {
                    if let Ok((ty, _)) = place_type(module, func, place) {
                        if module.is_type_linear(&ty) {
                            let path_moved = static_proj_path(&place.projections).is_some_and(|written| {
                                matches!(&state.moves[place.local.index()], MoveState::PartialMoved(set)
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
                if let Some(written) = static_proj_path(&place.projections) {
                    if !written.is_empty() {
                        if let MoveState::PartialMoved(ref mut set) = state.moves[place.local.index()] {
                            set.retain(|moved| !(moved.len() >= written.len() && moved[..written.len()] == written[..]));
                            if set.is_empty() {
                                state.moves[place.local.index()] = MoveState::Init;
                            }
                        }
                    }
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
                    state.moves[d.local.index()] = MoveState::Init;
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
                    state.moves[d.local.index()] = MoveState::Init;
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
                    state.moves[d.local.index()] = MoveState::Init;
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
                    state.moves[d.local.index()] = MoveState::Init;
                }
            }
        }
        Statement::Swap { a, b, span } => {
            check_place_initialized(func, a, state, *span, diags);
            check_place_initialized(func, b, state, *span, diags);
            check_write_exclusivity(func, a, state, *span, diags);
            check_write_exclusivity(func, b, state, *span, diags);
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
                    state.moves[d.local.index()] = MoveState::Init;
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
                if module.has_linear_types() && state.moves[place.local.index()].owns_storage() {
                    check_linear_unconsumed(
                        module,
                        func,
                        place.local,
                        &state.moves[place.local.index()],
                        *span,
                        "dropped implicitly",
                        diags,
                    );
                }
                check_write_exclusivity(func, place, state, *span, diags);
                invalidate_bound_local(state, place.local);
                state.moves[place.local.index()] = MoveState::Moved;
                state.borrows.remove(&place.local);
                state.heap_allocs.remove(&place.local);
            }
        }
        Statement::StorageLive { local, .. } => {
            invalidate_bound_local(state, *local);
            state.moves[local.index()] = MoveState::Uninit;
            state.borrows.remove(local);
            state.heap_allocs.remove(local);
        }
        Statement::StorageDead { local, span } => {
            let l_idx = local.index();
            if module.has_linear_types() && state.moves[l_idx].owns_storage() {
                check_linear_unconsumed(
                    module,
                    func,
                    *local,
                    &state.moves[l_idx],
                    *span,
                    "dropped at StorageDead",
                    diags,
                );
            }
            let needs_drop =
                module.type_needs_drop(&func.locals[l_idx].ty) || state.heap_allocs.contains(local);
            if needs_drop && state.moves[l_idx].owns_storage() {
                if let Some(p) = plan {
                    p.before_stmt.insert((b, si), (Place::local(*local), None));
                }
            }
            invalidate_bound_local(state, *local);
            state.moves[l_idx] = MoveState::Uninit;
            state.borrows.remove(local);
            state.heap_allocs.remove(local);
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
                                let loan_mask =
                                    target.return_loan_shared_mask | target.return_loan_mut_mask;
                                for (i, arg) in args.iter().enumerate().take(64) {
                                    if ((loan_mask >> i) & 1) == 0 {
                                        continue;
                                    }
                                    let (Operand::Copy(src) | Operand::Move(src)) = arg else {
                                        continue;
                                    };
                                    let src_prefix = static_proj_prefix(&src.projections);
                                    for loan in state.borrows_for(src.local) {
                                        if !static_paths_conflict(&loan.borrower_path, &src_prefix)
                                        {
                                            continue;
                                        }
                                        let next = ActiveBorrow {
                                            borrower: d.local,
                                            borrower_path: Vec::new(),
                                            ..loan.clone()
                                        };
                                        if !inherited_borrows.contains(&next) {
                                            inherited_borrows.push(next);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if module.has_linear_types() && state.moves[l_idx].owns_storage() {
                        check_linear_unconsumed(
                            module,
                            func,
                            d.local,
                            &state.moves[l_idx],
                            *span,
                            "overwritten by call result",
                            diags,
                        );
                    }
                    let needs_drop = module.type_needs_drop(&func.locals[l_idx].ty)
                        || state.heap_allocs.contains(&d.local);
                    if needs_drop && state.moves[l_idx].owns_storage() {
                        if let Some(p) = plan {
                            p.before_term.push((b, d.local, *span));
                        }
                    }
                    state.borrows.remove(&d.local);
                    invalidate_bound_local(state, d.local);
                    state.moves[l_idx] = MoveState::Init;
                    if !inherited_borrows.is_empty() {
                        state.borrows.insert(d.local, inherited_borrows);
                    }
                }
            }
        }
        Terminator::Return { value, span } => {
            check_operand(module, func, value, state, *span, diags);
            if module.has_linear_types() {
                for (l_idx, move_state) in state.moves.iter().enumerate().take(func.locals.len()) {
                    if move_state.owns_storage() {
                        check_linear_unconsumed(
                            module,
                            func,
                            LocalId(l_idx as u32),
                            move_state,
                            *span,
                            "function returns",
                            diags,
                        );
                    }
                }
            }
            // Deterministic LIFO RAII drop of all remaining initialized owning locals.
            if let Some(p) = plan {
                for l_idx in (0..func.locals.len()).rev() {
                    let lid = LocalId(l_idx as u32);
                    let needs_drop = module.type_needs_drop(&func.locals[l_idx].ty)
                        || state.heap_allocs.contains(&lid);
                    if needs_drop && state.moves[l_idx].owns_storage() {
                        p.before_term.push((b, lid, *span));
                    }
                }
            }
        }
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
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
                state.moves[place.local.index()] = MoveState::Moved;
                state.heap_allocs.remove(&place.local);
            } else if let Some(path) = static_proj_path(&place.projections) {
                let entry = &mut state.moves[place.local.index()];
                match entry {
                    MoveState::Init => {
                        let mut set = BTreeSet::new();
                        set.insert(path);
                        *entry = MoveState::PartialMoved(set);
                    }
                    MoveState::PartialMoved(ref mut set) => {
                        set.insert(path);
                    }
                    _ => {}
                }
            } else {
                state.moves[place.local.index()] = MoveState::PartialUnknown;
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
    match &state.moves[place.local.index()] {
        MoveState::Init => {}
        MoveState::Uninit => diags.push(err(
            "E_USE_UNINIT",
            format!("use of possibly uninitialized value {name}"),
        )),
        MoveState::Moved | MoveState::PartialUnknown => diags.push(err(
            "E_USE_AFTER_MOVE",
            format!("use of moved value {name}"),
        )),
        MoveState::MaybeMoved => diags.push(err(
            "E_USE_AFTER_MOVE",
            format!("use of possibly moved value {name}"),
        )),
        MoveState::PartialMoved(set) => {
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
    for brw in state.all_borrows() {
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
                .with_note(format!("previous borrow created at {}", brw.span)),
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
    for brw in state.all_borrows() {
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
                .with_note(format!("mutable borrow created at {}", brw.span)),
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
    for brw in state.all_borrows() {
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
                .with_note(format!("borrow created at {}", brw.span)),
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

    // 2. Insert before-term drops (for Return and Call dst overwrites).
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
