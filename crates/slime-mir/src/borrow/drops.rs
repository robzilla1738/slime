use super::*;


// A call writes its destination only after the callee has consumed the
// arguments. Stage projected results and owning locals that alias an argument
// so ordinary assignment handles loan transfer and overwrite drops.
pub(crate) fn stage_call_results(module: &mut Module, fi: usize) {
    for b in 0..module.functions[fi].blocks.len() {
        let f = &module.functions[fi];
        let term = &f.blocks[b].terminator;
        let Terminator::Call { dst: Some(dst), next, span, .. } = term else {
            continue;
        };
        if dst.is_plain_local() {
            let Some(local) = f.locals.get(dst.local.index()) else { continue };
            if !module.type_needs_drop(&local.ty) {
                continue;
            }
            let mut reads_dst = false;
            visit_term_uses_and_def(term, |p| {
                reads_dst |= place_mentions_local(p, dst.local);
            });
            if !reads_dst {
                continue;
            }
        }
        let Ok((ty, _)) = place_type(module, f, dst) else { continue };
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

#[derive(Default)]
pub(crate) struct DropPlan {
    /// (block, statement) -> (old destination sub-places, optional RHS staging type).
    pub(crate) before_stmt: BTreeMap<(usize, usize), (Vec<Place>, Option<Type>)>,
    /// Insert `Drop(place)` right before the terminator of block `block_idx`.
    pub(crate) before_term: Vec<(usize, Place, Span)>,
    /// Insert `Drop(place)` along CFG edge `(pred, succ)`.
    pub(crate) on_edge: Vec<(usize, usize, Place, Span)>,
}

fn collect_live_drop_places(
    module: &Module,
    ty: &Type,
    place: &Place,
    prefix: &mut Vec<StaticProj>,
    moved: &BTreeSet<Vec<StaticProj>>,
    out: &mut Vec<Place>,
) {
    if moved.iter().any(|m| m.len() <= prefix.len() && prefix.starts_with(m)) {
        return;
    }
    let has_moved_child = moved.iter().any(|m| m.len() > prefix.len() && m.starts_with(prefix));
    if !has_moved_child {
        if module.type_needs_drop(ty) {
            out.push(place.clone());
        }
        return;
    }
    match ty {
        Type::Struct(sid) => {
            if let Some(def) = module.structs.get(sid.index()) {
                for (i, f) in def.fields.iter().enumerate().rev() {
                    prefix.push(StaticProj::Field(i as u32));
                    collect_live_drop_places(module, &f.ty, &place.clone().field(i as u32), prefix, moved, out);
                    prefix.pop();
                }
            }
        }
        Type::Tuple(elems) => {
            for (i, elem) in elems.iter().enumerate().rev() {
                prefix.push(StaticProj::Field(i as u32));
                collect_live_drop_places(module, elem, &place.clone().field(i as u32), prefix, moved, out);
                prefix.pop();
            }
        }
        _ => {}
    }
}

pub(crate) fn drop_places_for_state(
    module: &Module,
    ty: &Type,
    base: Place,
    view: MoveStateView<'_>,
) -> Vec<Place> {
    match view {
        MoveStateView::Init | MoveStateView::PartialUnknown => vec![base],
        MoveStateView::PartialMoved(moved) => {
            let mut out = Vec::new();
            let mut prefix = Vec::new();
            collect_live_drop_places(module, ty, &base, &mut prefix, moved, &mut out);
            out
        }
        MoveStateView::Uninit | MoveStateView::Moved | MoveStateView::MaybeMoved => Vec::new(),
    }
}

pub(crate) fn drop_places_for_projected_dst(
    module: &Module,
    ty: &Type,
    dst: &Place,
    view: MoveStateView<'_>,
) -> Vec<Place> {
    if !module.type_needs_drop(ty) {
        return Vec::new();
    }
    match view {
        MoveStateView::Init | MoveStateView::PartialUnknown => vec![dst.clone()],
        MoveStateView::Uninit | MoveStateView::Moved | MoveStateView::MaybeMoved => Vec::new(),
        MoveStateView::PartialMoved(moved) => {
            if let Some(mut prefix) = static_proj_path(&dst.projections) {
                let mut out = Vec::new();
                collect_live_drop_places(module, ty, dst, &mut prefix, moved, &mut out);
                out
            } else {
                let static_prefix: Vec<StaticProj> = dst
                    .projections
                    .iter()
                    .take_while(|p| !matches!(p, Projection::Index(_) | Projection::Deref))
                    .filter_map(|p| match p {
                        Projection::Field(i) => Some(StaticProj::Field(*i)),
                        Projection::Downcast(v) => Some(StaticProj::Downcast(*v)),
                        _ => None,
                    })
                    .collect();
                if moved
                    .iter()
                    .any(|m| m.len() <= static_prefix.len() && static_prefix.starts_with(m))
                {
                    Vec::new()
                } else {
                    vec![dst.clone()]
                }
            }
        }
    }
}

fn collect_moved_diff_drops(
    module: &Module,
    ty: &Type,
    place: &Place,
    prefix: &mut Vec<StaticProj>,
    pred_moved: Option<&BTreeSet<Vec<StaticProj>>>,
    succ_moved: &BTreeSet<Vec<StaticProj>>,
    out: &mut Vec<Place>,
) {
    if pred_moved.is_some_and(|pm| pm.iter().any(|m| m.len() <= prefix.len() && prefix.starts_with(m))) {
        return;
    }
    if succ_moved.iter().any(|m| m.len() <= prefix.len() && prefix.starts_with(m)) {
        // Moved in successor, still initialized in predecessor (or partially moved inside).
        match pred_moved {
            None => {
                if module.type_needs_drop(ty) {
                    out.push(place.clone());
                }
            }
            Some(pm) => collect_live_drop_places(module, ty, place, prefix, pm, out),
        }
        return;
    }
    let descends = succ_moved.iter().any(|m| m.len() > prefix.len() && m.starts_with(prefix));
    if !descends {
        return;
    }
    match ty {
        Type::Struct(sid) => {
            if let Some(def) = module.structs.get(sid.index()) {
                for (i, f) in def.fields.iter().enumerate().rev() {
                    prefix.push(StaticProj::Field(i as u32));
                    collect_moved_diff_drops(
                        module,
                        &f.ty,
                        &place.clone().field(i as u32),
                        prefix,
                        pred_moved,
                        succ_moved,
                        out,
                    );
                    prefix.pop();
                }
            }
        }
        Type::Tuple(elems) => {
            for (i, elem) in elems.iter().enumerate().rev() {
                prefix.push(StaticProj::Field(i as u32));
                collect_moved_diff_drops(
                    module,
                    elem,
                    &place.clone().field(i as u32),
                    prefix,
                    pred_moved,
                    succ_moved,
                    out,
                );
                prefix.pop();
            }
        }
        _ => {}
    }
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
        let mut seen = BTreeSet::new();
        let locals = exit_drops(module, func, &state)
            .map(|p| p.local)
            .filter(|l| Some(*l) != result && seen.insert(*l));
        drops.insert(id, locals.collect());
    }
    drops
}

pub(crate) fn exit_drops<'a>(
    module: &'a Module,
    func: &'a Function,
    state: &'a FlowState<'_>,
) -> impl Iterator<Item = Place> + 'a {
    func.locals.iter().rev().flat_map(move |local| {
        let id = local.id;
        let idx = id.index();
        if !state.moves.owns_storage(idx) {
            return Vec::new();
        }
        if state.heap_allocs.contains(&id) {
            return vec![Place::local(id)];
        }
        if !module.type_needs_drop(&local.ty) {
            return Vec::new();
        }
        drop_places_for_state(module, &local.ty, Place::local(id), state.moves.get(idx))
    })
}

pub(crate) fn entry_states<'a>(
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
            // This pass only propagates facts to successors. The final pass
            // still checks every reachable exit and emits its exact drops.
            if matches!(
                func.blocks[b].terminator,
                Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. }
            ) {
                continue;
            }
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

pub(crate) type Analysis = (Vec<MirDiagnostic>, Option<DropPlan>);

pub(crate) fn apply_analysis(analysis: Analysis, func: &mut Function, report: &mut OwnershipReport, diags: &mut Vec<MirDiagnostic>) {
    let (errors, plan) = analysis;
    diags.extend(errors);
    if let Some(plan) = plan {
        apply_drop_plan(func, plan, report);
    }
}

pub(crate) fn analyze_bodies(module: &Module, mut fresh: Vec<usize>, workers: usize) -> Vec<(usize, Analysis)> {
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

pub(crate) fn analyze_function(module: &Module, func: &Function) -> Analysis {
    let mut diags = Vec::new();
    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        return (diags, None);
    }

    let (rpo, in_cycle) = control_flow::order_and_cycles(func);
    let liveness = compute_liveness_for_module(module, func, &rpo, &in_cycle);
    // In a forward chain each destination has exactly one reachable
    // predecessor. There are no joins or edge drops, and block order is
    // already diagnostic order. Carry the state through each call once.
    if rpo.windows(2).all(|pair| pair[0] < pair[1])
        && rpo.iter().all(|&b| !in_cycle[b] && !matches!(
            func.blocks[b].terminator, Terminator::Branch { .. } | Terminator::SwitchInt { .. }
        ))
    {
        let mut state = FlowState::entry_for(func, &liveness.indices, &liveness.single_def);
        let mut plan = DropPlan::default();
        for b in rpo {
            prune_dead_borrows(&mut state, &liveness.live_in[b]);
            transfer_block(module, func, b, &mut state, &liveness, &mut diags, Some(&mut plan));
        }
        let plan = diags.is_empty().then_some(plan);
        return (diags, plan);
    }
    let in_states = entry_states(module, func, &rpo, &liveness);
    let n = func.blocks.len();

    // Only an owning type or a tracked raw allocation can require an edge
    // drop. Compute the static half once instead of scanning every changed
    // move-state word on each edge of a scalar function.
    let has_drop_types = func.locals.iter().any(|local| module.type_needs_drop(&local.ty));

    // Final pass: collect exact diagnostics and drop insertion plan.
    let mut plan = DropPlan::default();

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
                // Drop live fields initialized on exit from `b` that are moved/maybe-moved/partially-moved in `succ`.
                state.moves.edge_drop_candidates_with_partial(&succ_in.moves, |l_idx| {
                    let lid = LocalId(l_idx as u32);
                    let ty = &func.locals[l_idx].ty;
                    let is_heap = state.heap_allocs.contains(&lid);
                    if !module.type_needs_drop(ty) && !is_heap {
                        return;
                    }
                    let span = func.blocks[b].terminator.span();
                    let pred_view = state.moves.get(l_idx);
                    match succ_in.moves.get(l_idx) {
                        MoveStateView::PartialMoved(succ_moved) => {
                            let pred_moved = match pred_view {
                                MoveStateView::PartialMoved(pm) => Some(pm),
                                MoveStateView::Init => None,
                                _ => return,
                            };
                            let mut places = Vec::new();
                            let mut prefix = Vec::new();
                            collect_moved_diff_drops(
                                module,
                                ty,
                                &Place::local(lid),
                                &mut prefix,
                                pred_moved,
                                succ_moved,
                                &mut places,
                            );
                            for place in places {
                                plan.on_edge.push((b, s, place, span));
                            }
                        }
                        MoveStateView::Moved | MoveStateView::MaybeMoved => {
                            if liveness.live_in[s].contains(&lid) {
                                return;
                            }
                            if is_heap {
                                plan.on_edge.push((b, s, Place::local(lid), span));
                            } else {
                                for place in drop_places_for_state(module, ty, Place::local(lid), pred_view) {
                                    plan.on_edge.push((b, s, place, span));
                                }
                            }
                        }
                        _ => {}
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

pub(crate) fn prune_dead_borrows(state: &mut FlowState, live: &LivePlaces) {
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

pub(crate) fn transfer_block(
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

pub(crate) fn can_hold_borrow(module: &Module, ty: &Type, seen: &mut BTreeSet<(u8, usize)>) -> bool {
    match ty {
        Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } => true,
        Type::Tuple(elems) => elems.iter().any(|t| can_hold_borrow(module, t, seen)),
        Type::Array(elem, _) => can_hold_borrow(module, elem, seen),
        Type::Table(id) | Type::Columns(id) => {
            if !seen.insert((2, id.index())) {
                return false;
            }
            module
                .table_types
                .get(id.index())
                .is_some_and(|tt| can_hold_borrow(module, &tt.elem_ty, seen))
        }
        Type::Struct(sid) => {
            if !seen.insert((0, sid.index())) {
                return false;
            }
            module.structs[sid.index()]
                .fields
                .iter()
                .any(|f| can_hold_borrow(module, &f.ty, seen))
        }
        Type::Enum(eid) => {
            if !seen.insert((1, eid.index())) {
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

pub(crate) fn can_hold_mut_borrow(module: &Module, ty: &Type, seen: &mut BTreeSet<(u8, usize)>) -> bool {
    match ty {
        Type::Ref { mutable, inner } => *mutable || can_hold_mut_borrow(module, inner, seen),
        Type::Slice { mutable, elem } => *mutable || can_hold_mut_borrow(module, elem, seen),
        Type::ColumnsView { mutable, .. } => *mutable,
        Type::Tuple(elems) => elems.iter().any(|t| can_hold_mut_borrow(module, t, seen)),
        Type::Array(elem, _) => can_hold_mut_borrow(module, elem, seen),
        Type::Table(id) | Type::Columns(id) => {
            if !seen.insert((2, id.index())) {
                return false;
            }
            module
                .table_types
                .get(id.index())
                .is_some_and(|tt| can_hold_mut_borrow(module, &tt.elem_ty, seen))
        }
        Type::Struct(sid) => {
            if !seen.insert((0, sid.index())) {
                return false;
            }
            module.structs[sid.index()]
                .fields
                .iter()
                .any(|f| can_hold_mut_borrow(module, &f.ty, seen))
        }
        Type::Enum(eid) => {
            if !seen.insert((1, eid.index())) {
                return false;
            }
            module.enums[eid.index()]
                .variants
                .iter()
                .flat_map(|v| &v.payload)
                .any(|t| can_hold_mut_borrow(module, t, seen))
        }
        _ => false,
    }
}

pub(crate) fn invalidate_bound_local(state: &mut FlowState, local: LocalId) {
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
