use super::*;

/// Checks whether two memory places can overlap/alias.
/// Distinct static struct/tuple fields and distinct enum downcast variants are disjoint.
/// Dynamic array indices conservatively overlap.
pub fn places_conflict(a: &Place, b: &Place) -> bool {
    places_conflict_with_indices(a, b, &[])
}

pub(crate) fn places_conflict_with_indices(a: &Place, b: &Place, indices: &[IndexFact]) -> bool {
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

pub(crate) fn operand_places(op: &Operand, out: &mut Vec<Place>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => out.push(p.clone()),
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct LocalBitSet {
    pub(crate) words: Vec<u64>,
    // Most blocks have only a handful of live locals. Record which words
    // contain any so a CFG edge need not visit every word in the function.
    pub(crate) occupied: Vec<u64>,
}

impl LocalBitSet {
    pub(crate) fn with_len(bits: usize) -> Self {
        let words = bits.div_ceil(64);
        Self {
            words: vec![0; words],
            occupied: vec![0; words.div_ceil(64)],
        }
    }

    pub(crate) fn clear(&mut self) {
        self.words.fill(0);
        self.occupied.fill(0);
    }

    pub(crate) fn contains(&self, bit: usize) -> bool {
        self.words
            .get(bit / 64)
            .is_some_and(|w| (w & (1u64 << (bit % 64))) != 0)
    }

    pub(crate) fn insert(&mut self, bit: usize) -> bool {
        let index = bit / 64;
        let word = &mut self.words[index];
        let mask = 1u64 << (bit % 64);
        let was_unset = (*word & mask) == 0;
        *word |= mask;
        self.occupied[index / 64] |= 1 << (index % 64);
        was_unset
    }

    pub(crate) fn remove(&mut self, bit: usize) {
        let index = bit / 64;
        if let Some(word) = self.words.get_mut(index) {
            *word &= !(1u64 << (bit % 64));
            if *word == 0 {
                self.occupied[index / 64] &= !(1 << (index % 64));
            }
        }
    }

    pub(crate) fn union_from(&mut self, other: &Self) -> bool {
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
pub(crate) struct LivePlaces {
    pub(crate) whole: LocalBitSet,
    pub(crate) fields: BTreeMap<LocalId, BTreeSet<Vec<StaticProj>>>,
}

impl LivePlaces {
    pub(crate) fn with_locals(num_locals: usize) -> Self {
        Self {
            whole: LocalBitSet::with_len(num_locals),
            fields: BTreeMap::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.whole.clear();
        self.fields.clear();
    }

    pub(crate) fn contains(&self, local: &LocalId) -> bool {
        self.whole.contains(local.index()) || self.fields.contains_key(local)
    }

    pub(crate) fn insert_whole(&mut self, local: LocalId) {
        if self.whole.insert(local.index()) && !self.fields.is_empty() {
            self.fields.remove(&local);
        }
    }

    pub(crate) fn remove(&mut self, local: &LocalId) {
        self.whole.remove(local.index());
        if !self.fields.is_empty() {
            self.fields.remove(local);
        }
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        if self.whole.union_from(&other.whole) && !self.fields.is_empty() {
            self.fields.retain(|local, _| !self.whole.contains(local.index()));
        }
        for (&local, paths) in &other.fields {
            if !self.whole.contains(local.index()) {
                self.fields.entry(local).or_default().extend(paths.iter().cloned());
            }
        }
    }

    pub(crate) fn add_place_read(&mut self, place: &Place) {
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

    pub(crate) fn kill_and_add_reads(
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

    pub(crate) fn before_stmt<'a>(
        &mut self,
        stmt: &'a Statement,
        reads: &mut Vec<&'a Place>,
        record: Option<(usize, &mut Vec<LoanEnd>)>,
        drop_reads: Option<&[bool]>,
    ) -> Option<LocalId> {
        reads.clear();
        // A compiler-inserted Drop of a plain local with no user-defined Drop
        // impl only releases the local's own backing storage and never reads
        // borrowed elements inside it. Treating it as a read would falsely
        // extend loans on reverification (e.g. `slime run --backend jit`).
        let def = match stmt {
            Statement::Drop { place, .. }
                if place.is_plain_local()
                    && drop_reads.is_some_and(|flags| !flags[place.local.index()]) =>
            {
                None
            }
            _ => visit_stmt_uses_and_def(stmt, |p| reads.push(p)),
        };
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

pub(crate) fn for_each_successor(term: &Terminator, mut f: impl FnMut(BlockId)) {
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

pub(crate) fn place_mentions_local(place: &Place, target: LocalId) -> bool {
    place.local == target
        || place
            .projections
            .iter()
            .any(|proj| matches!(proj, Projection::Index(idx) if *idx == target))
}

pub(crate) fn visit_op_places<'a>(op: &'a Operand, on_read: &mut impl FnMut(&'a Place)) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        on_read(p);
    }
}

pub(crate) fn visit_stmt_uses_and_def<'a>(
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
                Rvalue::HandleParts(op) => visit_op_places(op, &mut on_read),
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
                | Rvalue::TableLen { table } | Rvalue::BufferCapacity { table } | Rvalue::TableMetric { table, .. } => on_read(table),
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
        Statement::TableTake {
            table, handle, dst, ..
        } => {
            on_read(table);
            visit_op_places(handle, &mut on_read);
            if dst.is_plain_local() {
                def = Some(dst.local);
            } else {
                on_read(dst);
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

pub(crate) fn visit_term_uses_and_def<'a>(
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

pub(crate) struct LoanEnd {
    pub(crate) statement: usize,
    pub(crate) local: LocalId,
    pub(crate) remaining: BTreeSet<Vec<StaticProj>>,
}

pub(crate) struct Liveness {
    pub(crate) indices: Vec<IndexFact>,
    pub(crate) single_def: Vec<bool>,
    pub(crate) live_in: Vec<LivePlaces>,
    pub(crate) loan_ends: Vec<Vec<LoanEnd>>,
    pub(crate) extended: BTreeSet<(usize, usize)>,
}

fn before_terminator<'a>(
    block: &'a BasicBlock,
    live_in: &[LivePlaces],
    cur: &mut LivePlaces,
    reads: &mut Vec<&'a Place>,
) -> Option<LocalId> {
    cur.clear();
    for_each_successor(&block.terminator, |succ| {
        cur.merge(&live_in[succ.index()]);
    });
    reads.clear();
    let def = visit_term_uses_and_def(&block.terminator, |p| reads.push(p));
    if let Some(d) = def {
        cur.remove(&d);
    }
    for place in reads {
        cur.add_place_read(place);
    }
    def
}

fn block_entry<'a>(
    block: &'a BasicBlock,
    live_in: &[LivePlaces],
    cur: &mut LivePlaces,
    reads: &mut Vec<&'a Place>,
    drop_reads: Option<&[bool]>,
) {
    before_terminator(block, live_in, cur, reads);
    for stmt in block.stmts.iter().rev() {
        cur.before_stmt(stmt, reads, None, drop_reads);
    }
}

fn solve_live_in<'a>(
    func: &'a Function,
    rpo: &[usize],
    live_in: &mut [LivePlaces],
    cur: &mut LivePlaces,
    reads: &mut Vec<&'a Place>,
    drop_reads: Option<&[bool]>,
) {
    let n = func.blocks.len();
    // The initial worklist is already sorted. Keep its unvisited prefix
    // implicit and use the heap only for blocks that need another visit.
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_queue = vec![false; n];
    let mut revisits = BinaryHeap::new();
    for (pos, &b) in rpo.iter().enumerate() {
        in_queue[b] = true;
        for_each_successor(&func.blocks[b].terminator, |succ| {
            preds[succ.index()].push(pos);
        });
    }

    let mut initial = (0..rpo.len()).rev();
    while let Some(pos) = revisits.pop().or_else(|| initial.next()) {
        let b = rpo[pos];
        in_queue[b] = false;
        block_entry(&func.blocks[b], live_in, cur, reads, drop_reads);
        if *cur != live_in[b] {
            std::mem::swap(&mut live_in[b], cur);
            for &pred_pos in &preds[b] {
                let pred = rpo[pred_pos];
                if !in_queue[pred] {
                    in_queue[pred] = true;
                    revisits.push(pred_pos);
                }
            }
        }
    }
}

pub(crate) fn compute_liveness_for_module(
    module: &Module,
    func: &Function,
    rpo: &[usize],
    in_cycle: &[bool],
) -> Liveness {
    let flags: Vec<bool> = func
        .locals
        .iter()
        .map(|l| crate::cleanup::type_has_user_drop(module, &module.user_drops, &l.ty))
        .collect();
    compute_liveness_inner(func, rpo, in_cycle, Some(&flags))
}

pub(crate) fn compute_liveness(func: &Function, rpo: &[usize], in_cycle: &[bool]) -> Liveness {
    compute_liveness_inner(func, rpo, in_cycle, None)
}

fn compute_liveness_inner(
    func: &Function,
    rpo: &[usize],
    in_cycle: &[bool],
    drop_reads: Option<&[bool]>,
) -> Liveness {
    let n = func.blocks.len();
    let num_locals = func.locals.len();
    let mut live_in = vec![LivePlaces::with_locals(num_locals); n];
    let mut cur = LivePlaces::with_locals(num_locals);
    let mut reads = Vec::new();
    // In a fully reachable DAG every successor is final by the time we
    // record loan ends in postorder. Only the general case needs a worklist.
    let dag = rpo.len() == n && !in_cycle.contains(&true);
    if !dag {
        solve_live_in(func, rpo, &mut live_in, &mut cur, &mut reads, drop_reads);
    }

    let mut indices = vec![IndexFact::Unseen; num_locals];
    let mut def_counts = vec![0usize; num_locals];
    let mut aliased_or_swapped = vec![false; num_locals];
    indices[..func.param_count].fill(IndexFact::Dynamic);
    def_counts[..func.param_count].fill(1);
    let mut loan_ends: Vec<_> = (0..n).map(|_| Vec::new()).collect();
    let mut dependents = None;
    let mut extended = BTreeSet::new();
    for pos in 0..n {
        let b = if dag { rpo[n - 1 - pos] } else { pos };
        let block = &func.blocks[b];
        let old_extensions = extended.len();
        if let Some(d) = before_terminator(block, &live_in, &mut cur, &mut reads) {
            def_counts[d.index()] += 1;
            indices[d.index()] = IndexFact::Dynamic;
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
            if let Some(d) = cur.before_stmt(&stmts[i], &mut reads, Some((i, &mut ends)), drop_reads) {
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
        loan_ends[b] = ends;
        if dag {
            // A lifetime extension affects loan ends within this block. The
            // entry facts sent to predecessors still honor every StorageDead.
            if extended.len() != old_extensions {
                block_entry(block, &live_in, &mut cur, &mut reads, drop_reads);
            }
            std::mem::swap(&mut cur, &mut live_in[b]);
        }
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

/// Conservative closed storage intervals for compiler temporaries. A position
/// is a whole instruction: the destination must not overwrite an operand even
/// on its last use. The caller must also pin any implicit cleanup operands.
pub fn temporary_intervals(func: &Function) -> Vec<Option<(usize, usize)>> {
    let (order, _) = order_and_cycles(func);
    let mut live = vec![LivePlaces::with_locals(func.locals.len()); func.blocks.len()];
    let mut cur = LivePlaces::with_locals(func.locals.len());
    solve_live_in(func, &order, &mut live, &mut cur, &mut Vec::new(), None);

    let mut ranges = vec![(usize::MAX, 0usize); func.locals.len()];
    let mut pinned: Vec<_> = func
        .locals
        .iter()
        .enumerate()
        .map(|(i, l)| {
            i < func.param_count
                || !l.is_temporary
                || live[func.entry_block.index()].contains(&LocalId(i as u32))
        })
        .collect();

    // Both ends of every live edge count, including jumps over a use in
    // layout order and loop back edges. The order only affects compactness.
    let mut pos = 0;
    for &bi in &order {
        let bb = &func.blocks[bi];
        note_live(&live[bi], pos, &mut ranges);
        for stmt in &bb.stmts {
            match stmt {
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    pinned[local.index()] = true;
                }
                Statement::Assign { place, rvalue, .. } => {
                    if !place.is_plain_local() {
                        pinned[place.local.index()] = true;
                        note_place(place, pos, &mut ranges);
                    }
                    // Derived references and array slices can outlast the
                    // last direct use of the aggregate's address.
                    if let Rvalue::Borrow { place, .. } | Rvalue::Subslice { place, .. } = rvalue {
                        pinned[place.local.index()] = true;
                    }
                }
                _ => {}
            }
            if let Some(local) = visit_stmt_uses_and_def(stmt, |p| note_place(p, pos, &mut ranges))
            {
                note_local(local.index(), pos, &mut ranges);
            }
            pos += 1;
        }
        if let Some(local) =
            visit_term_uses_and_def(&bb.terminator, |p| note_place(p, pos, &mut ranges))
        {
            note_local(local.index(), pos, &mut ranges);
        }
        for_each_successor(&bb.terminator, |next| {
            note_live(&live[next.index()], pos, &mut ranges)
        });
        pos += 1;
    }
    ranges
        .into_iter()
        .zip(pinned)
        .map(|(range, fixed)| (!fixed && range.0 != usize::MAX).then_some(range))
        .collect()
}

fn note_place(p: &Place, pos: usize, ranges: &mut [(usize, usize)]) {
    note_local(p.local.index(), pos, ranges);
    for projection in &p.projections {
        if let Projection::Index(i) = projection {
            note_local(i.index(), pos, ranges);
        }
    }
}

fn note_live(live: &LivePlaces, pos: usize, ranges: &mut [(usize, usize)]) {
    for local in live.fields.keys() {
        note_local(local.index(), pos, ranges);
    }
    for (group, &mask) in live.whole.occupied.iter().enumerate() {
        let mut words = mask;
        while words != 0 {
            let word = group * 64 + words.trailing_zeros() as usize;
            let mut bits = live.whole.words[word];
            while bits != 0 {
                note_local(word * 64 + bits.trailing_zeros() as usize, pos, ranges);
                bits &= bits - 1;
            }
            words &= words - 1;
        }
    }
}

fn note_local(i: usize, pos: usize, ranges: &mut [(usize, usize)]) {
    let range = &mut ranges[i];
    range.0 = range.0.min(pos);
    range.1 = pos;
}
