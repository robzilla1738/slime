use super::*;


pub(crate) fn check_terminator(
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

pub(crate) fn check_operand(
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
            check_write_exclusivity(module, func, place, state, span, diags);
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

pub(crate) fn display_local_label(func: &Function, local: LocalId) -> String {
    let decl = &func.locals[local.index()];
    if decl.is_temporary || crate::trap::is_internal_temp_name(&decl.name) {
        "this temporary expression".to_string()
    } else {
        format!("`{}`", decl.name)
    }
}

pub(crate) fn check_place_initialized(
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
pub(crate) fn check_borrow_exclusivity(
    func: &Function,
    target: &Place,
    mutable: bool,
    range: Option<BorrowRange>,
    col_fields: Option<&[u32]>,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    check_borrow_exclusivity_excluding(func, target, mutable, range, col_fields, state, span, diags, None);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_borrow_exclusivity_excluding(
    func: &Function,
    target: &Place,
    mutable: bool,
    range: Option<BorrowRange>,
    col_fields: Option<&[u32]>,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
    skip_view_borrower: Option<LocalId>,
) {
    for brw in state.loans_on(target.local) {
        if skip_view_borrower == Some(brw.borrower) && brw.target == *target && brw.is_view {
            continue;
        }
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

pub(crate) fn check_read_exclusivity(
    func: &Function,
    place: &Place,
    len_only: bool,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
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

pub(crate) fn check_write_exclusivity(
    module: &Module,
    func: &Function,
    place: &Place,
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    // Reject writes through shared references or immutable slices even if
    // `check_and_insert_drops` runs without `verify_module`.
    let mut cur_ty = &func.locals[place.local.index()].ty;
    for proj in &place.projections {
        match (cur_ty, proj) {
            (Type::Ref { mutable: false, .. } | Type::Slice { mutable: false, .. }, Projection::Deref | Projection::Index(_)) => {
                let place_name = display_local_label(func, place.local);
                diags.push(
                    MirDiagnostic::error(
                        "E_ALIAS_CONFLICT",
                        format!("cannot mutate through immutable borrow {place_name}"),
                        span,
                    )
                    .with_func(&func.name),
                );
                break;
            }
            (Type::Ref { inner, .. }, Projection::Deref) => cur_ty = inner,
            (Type::Slice { elem, .. } | Type::Array(elem, _), Projection::Index(_)) => cur_ty = elem,
            (Type::Tuple(elems), Projection::Field(i)) => {
                let Some(next) = elems.get(*i as usize) else { break };
                cur_ty = next;
            }
            (Type::Struct(sid), Projection::Field(i)) => {
                let Some(next) = module.structs.get(sid.index()).and_then(|s| s.fields.get(*i as usize)) else { break };
                cur_ty = &next.ty;
            }
            (Type::Enum(_), Projection::Downcast(_)) => {
                break;
            }
            _ => break,
        }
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

pub(crate) fn check_call_arg_aliasing(
    func: &Function,
    args: &[Operand],
    state: &FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    pub(crate) type ResolvedArg<'a> = (Place, bool, Option<BorrowRange>, Option<&'a [u32]>);
    let resolved: Vec<Vec<ResolvedArg<'_>>> = args
        .iter()
        .map(|arg| match arg {
            Operand::Copy(p) | Operand::Move(p) => {
                let loans: Vec<_> = state.projected_loans(p).map(|(brw, _)| brw).collect();
                if !loans.is_empty() {
                    return loans
                        .into_iter()
                        .map(|brw| (brw.target.clone(), brw.mutable, brw.range, brw.col_fields.as_deref()))
                        .collect();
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

pub(crate) fn apply_drop_plan(func: &mut Function, plan: DropPlan, report: &mut OwnershipReport) {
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

pub(crate) fn redirect_successor(term: &mut Terminator, from: BlockId, to: BlockId) {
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
