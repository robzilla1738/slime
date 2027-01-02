use super::*;


#[allow(clippy::too_many_arguments)]
pub(crate) fn linear_fields_all_moved(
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

pub(crate) fn is_valid_unpacked_temp(module: &Module, func: &Function, local: LocalId) -> bool {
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

pub(crate) fn unpacked_shell_fields_moved(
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

pub(crate) fn check_linear_unconsumed(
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

fn compose_borrow_range(parent: Option<BorrowRange>, sub: BorrowRange) -> Option<BorrowRange> {
    let Some(p) = parent else {
        return Some(sub);
    };
    let Some(BoundVal::Const(base)) = p.start else {
        return Some(p);
    };
    let start = match sub.start {
        Some(BoundVal::Const(s)) => base.checked_add(s).map(BoundVal::Const),
        _ => Some(BoundVal::Const(base)),
    };
    let end = match sub.end {
        Some(BoundVal::Const(e)) => base.checked_add(e).map(BoundVal::Const),
        _ => p.end,
    };
    Some(BorrowRange { start, end })
}

fn append_container_loans(
    module: &Module,
    func: &Function,
    state: &mut FlowState,
    container: &Place,
    value: &Operand,
) {
    let (Operand::Copy(src) | Operand::Move(src)) = value else {
        return;
    };
    if !place_type(module, func, src)
        .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
    {
        return;
    }
    let path = loan_path(container, state.indices);
    let incoming: Vec<_> = state
        .projected_loans(src)
        .map(|(loan, _)| ActiveBorrow {
            borrower: container.local,
            borrower_path: path.clone(),
            ..loan.clone()
        })
        .collect();
    if incoming.is_empty() {
        return;
    }
    state.record_sources(&incoming);
    let loans = Rc::make_mut(&mut state.borrows).entry(container.local).or_default();
    for loan in incoming {
        if !loans.iter().any(|existing| existing.same_obligation(&loan)) {
            loans.push(loan);
        }
    }
}

fn record_or_escape_deref_loans(
    func: &Function,
    place: &Place,
    incoming: Vec<ActiveBorrow>,
    state: &mut FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    if incoming.is_empty() {
        return;
    }
    let slot_targets: Vec<Place> = state
        .borrows_for(place.local)
        .iter()
        .map(|b| b.target.clone())
        .collect();
    if slot_targets.is_empty() {
        for loan in &incoming {
            if loan.target.local.index() >= func.param_count {
                let target_name = display_local_label(func, loan.target.local);
                let slot_name = display_local_label(func, place.local);
                diags.push(
                    MirDiagnostic::error(
                        "E_BORROW_ESCAPE",
                        format!("cannot store borrow of local {target_name} through {slot_name}"),
                        span,
                    )
                    .with_func(&func.name)
                    .with_secondary(loan.span, "borrow created here"),
                );
            }
        }
        return;
    }
    for slot_target in slot_targets {
        if slot_target.local.index() < func.param_count {
            for loan in &incoming {
                if loan.target.local.index() >= func.param_count {
                    let target_name = display_local_label(func, loan.target.local);
                    let slot_name = display_local_label(func, place.local);
                    diags.push(
                        MirDiagnostic::error(
                            "E_BORROW_ESCAPE",
                            format!("cannot store borrow of local {target_name} through {slot_name}"),
                            span,
                        )
                        .with_func(&func.name)
                        .with_secondary(loan.span, "borrow created here"),
                    );
                }
            }
        } else {
            let slot_path = loan_path(&slot_target, state.indices);
            let propagated: Vec<_> = incoming
                .iter()
                .map(|loan| ActiveBorrow {
                    borrower: slot_target.local,
                    borrower_path: slot_path.clone(),
                    ..loan.clone()
                })
                .collect();
            state.record_sources(&propagated);
            let loans = Rc::make_mut(&mut state.borrows).entry(slot_target.local).or_default();
            for loan in propagated {
                if !loans.iter().any(|existing| existing.same_obligation(&loan)) {
                    loans.push(loan);
                }
            }
        }
    }
}

fn stmt_reads_conflict(stmt: &Statement, dst: &Place, state: &FlowState) -> bool {
    let op_hits = |op: &Operand| match op {
        Operand::Copy(pl) | Operand::Move(pl) => state.conflicts(pl, dst),
        Operand::Const(_) | Operand::FuncRef(_) => false,
    };
    match stmt {
        Statement::TableRemove { table, handle, .. }
        | Statement::TableSwapRemove { table, handle, .. }
        | Statement::TableTake { table, handle, .. } => {
            state.conflicts(table, dst) || op_hits(handle)
        }
        Statement::ColumnsPop { columns, .. } => state.conflicts(columns, dst),
        Statement::ColumnsRemove { columns, index, .. }
        | Statement::ColumnsSwapRemove { columns, index, .. } => {
            state.conflicts(columns, dst) || op_hits(index)
        }
        Statement::ColumnsWithAt { columns, index, extra_args, .. } => {
            state.conflicts(columns, dst) || op_hits(index) || extra_args.iter().any(op_hits)
        }
        Statement::CapabilityCall { args, .. } => args.iter().any(op_hits),
        _ => {
            let mut hit = false;
            visit_stmt_uses_and_def(stmt, |pl| hit |= state.conflicts(pl, dst));
            hit
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_stmt_dst(
    module: &Module,
    func: &Function,
    b: usize,
    si: usize,
    stmt: &Statement,
    dst: &Place,
    container: Option<&Place>,
    state: &mut FlowState,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
    plan: Option<&mut DropPlan>,
) {
    let overlaps_self = stmt_reads_conflict(stmt, dst, state);
    let collect_container_loans = |state: &FlowState| -> Vec<ActiveBorrow> {
        let Some(src) = container else {
            return Vec::new();
        };
        if !place_type(module, func, dst)
            .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
        {
            return Vec::new();
        }
        let mut out: Vec<ActiveBorrow> = Vec::new();
        for (loan, _) in state.projected_loans(src) {
            let next = ActiveBorrow {
                borrower: dst.local,
                borrower_path: Vec::new(),
                ..loan.clone()
            };
            if !out.iter().any(|existing| existing.same_obligation(&next)) {
                out.push(next);
            }
        }
        out
    };
    let incoming = collect_container_loans(state);
    state.record_sources(&incoming);
    if dst.is_plain_local() {
        let l_idx = dst.local.index();
        if module.has_linear_types() && state.moves.owns_storage(l_idx) {
            check_linear_unconsumed(
                module,
                func,
                dst.local,
                state.moves.get(l_idx),
                span,
                "overwritten by statement",
                diags,
            );
        }
        let ty = &func.locals[l_idx].ty;
        let is_heap = state.heap_allocs.contains(&dst.local);
        if (module.type_needs_drop(ty) || is_heap) && state.moves.owns_storage(l_idx) {
            if let Some(p) = plan {
                let places = if is_heap {
                    vec![dst.clone()]
                } else {
                    drop_places_for_state(module, ty, dst.clone(), state.moves.get(l_idx))
                };
                if !places.is_empty() {
                    let stage = overlaps_self.then(|| ty.clone());
                    p.before_stmt.insert((b, si), (places, stage));
                }
            }
        }
        state.remove_borrow(dst.local);
        invalidate_bound_local(state, dst.local);
        check_write_exclusivity(module, func, dst, state, span, diags);
        state.moves.set_init(l_idx);
        state.remove_heap_alloc(dst.local);
        state.set_borrows(dst.local, incoming);
    } else {
        check_write_exclusivity(module, func, dst, state, span, diags);
        if state.moves.owns_storage(dst.local.index()) {
            if let Some(p) = plan {
                if let Ok((ty, _)) = place_type(module, func, dst) {
                    let places = drop_places_for_projected_dst(
                        module,
                        &ty,
                        dst,
                        state.moves.get(dst.local.index()),
                    );
                    if !places.is_empty() {
                        let stage = overlaps_self.then_some(ty);
                        p.before_stmt.insert((b, si), (places, stage));
                    }
                }
            }
        }
        if dst.projections.contains(&Projection::Deref) {
            record_or_escape_deref_loans(func, dst, incoming, state, span, diags);
        } else {
            state.write_loans(dst.local, &loan_path(dst, state.indices), incoming);
        }
        if let Some(written) = static_proj_path(&dst.projections) {
            state.moves.restore_partial_move(dst.local.index(), &written);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_stmt(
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
            let is_deref_dst = place.projections.contains(&Projection::Deref);
            let destination = (!is_deref_dst).then(|| loan_path(place, state.indices));
            let track_loans = destination.is_some()
                || place_type(module, func, place)
                    .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()));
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
                    if track_loans {
                        let is_view = matches!(rvalue, Rvalue::BufferView { .. });
                        // Indexing a shared slice addresses its backing storage,
                        // never the copyable header. Replacing that header (for
                        // example on the next loop iteration) leaves the item
                        // in place. A borrow of the header itself is different.
                        let through_shared_slice = !*mutable
                            && matches!(target.projections.first(), Some(Projection::Index(_)))
                            && matches!(func.locals[target.local.index()].ty, Type::Slice { mutable: false, .. });
                        if !through_shared_slice {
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
                        }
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
                    let shared_header = !*mutable && matches!(
                        place_type(module, func, source),
                        Ok((Type::Slice { mutable: false, .. }, _))
                    );
                    let inherited: Vec<_> = state.projected_loans(source).map(|(loan, _)| loan.clone()).collect();
                    check_borrow_exclusivity(func, source, *mutable, Some(range), None, state, *span, diags);
                    for loan in &inherited {
                        // Narrowing an already shared slice grants no new access
                        // to its backing storage. Its parent was checked when the
                        // shared loan was created. Re-acquiring that root here
                        // would conflict with the very mutable view that lent it.
                        // Keep checking the source itself and propagate every
                        // inherited obligation below, including the original view.
                        if shared_header && loan.is_view && !loan.mutable {
                            continue;
                        }
                        let sub_range = compose_borrow_range(loan.range, range);
                        check_borrow_exclusivity_excluding(
                            func,
                            &loan.target,
                            *mutable,
                            sub_range,
                            loan.col_fields.as_deref(),
                            state,
                            *span,
                            diags,
                            Some((source.local, &loan.borrower_path)),
                        );
                    }
                    if track_loans {
                        // A shared slice is a copyable (pointer, length) header. A
                        // subrange keeps its original storage loans below. For
                        // external or static storage there may be no local loan
                        // at all. Rebinding the header cannot mutate that storage.
                        if !shared_header && source.local != place.local {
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
                        }
                        for loan in inherited {
                            let sub_range = compose_borrow_range(loan.range, range);
                            let next = ActiveBorrow {
                                borrower: place.local,
                                borrower_path: Vec::new(),
                                target: loan.target,
                                mutable: *mutable,
                                is_view: true,
                                range: sub_range,
                                col_fields: loan.col_fields,
                                span: *span,
                            };
                            if !new_borrows.iter().any(|existing| existing.same_obligation(&next)) {
                                new_borrows.push(next);
                            }
                        }
                    }
                }
                Rvalue::EnumTag(p) => {
                    check_place_initialized(func, p, state, *span, diags);
                    check_read_exclusivity(func, p, false, state, *span, diags);
                }
                Rvalue::HandleParts(op) => {
                    check_operand(module, func, op, state, *span, diags);
                }
                Rvalue::Len(p)
                | Rvalue::TableLen { table: p }
                | Rvalue::BufferCapacity { table: p }
                | Rvalue::TableMetric { table: p, .. }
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
                Rvalue::TableContains { table, handle } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, handle, state, *span, diags);
                }
                Rvalue::TableGet { table, handle } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, handle, state, *span, diags);
                    if destination.is_some() && place_type(module, func, place)
                        .is_ok_and(|(ty, _)| matches!(ty, Type::Ref { mutable: false, .. }))
                    {
                        new_borrows.push(ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            target: table.clone(),
                            mutable: false,
                            is_view: true,
                            range: None,
                            col_fields: None,
                            span: *span,
                        });
                        state.inherit_loans(place.local, table, false, true, &mut new_borrows);
                    }
                    if destination.is_some()
                        && place_type(module, func, place)
                            .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
                    {
                        for (loan, _) in state.projected_loans(table) {
                            let next = ActiveBorrow {
                                borrower: place.local,
                                borrower_path: Vec::new(),
                                ..loan.clone()
                            };
                            if !new_borrows.iter().any(|existing| existing.same_obligation(&next)) {
                                new_borrows.push(next);
                            }
                        }
                    }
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
                    check_write_exclusivity(module, func, table, state, *span, diags);
                    check_operand(module, func, value, state, *span, diags);
                    append_container_loans(module, func, state, table, value);
                }
                Rvalue::TableHandleAt { table, dense_index } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, dense_index, state, *span, diags);
                }
                Rvalue::TableGetAt { table, dense_index }
                | Rvalue::ColumnsGetAt { columns: table, index: dense_index } => {
                    check_place_initialized(func, table, state, *span, diags);
                    check_read_exclusivity(func, table, false, state, *span, diags);
                    check_operand(module, func, dense_index, state, *span, diags);
                    if destination.is_some()
                        && place_type(module, func, place)
                            .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
                    {
                        for (loan, _) in state.projected_loans(table) {
                            let next = ActiveBorrow {
                                borrower: place.local,
                                borrower_path: Vec::new(),
                                ..loan.clone()
                            };
                            if !new_borrows.iter().any(|existing| existing.same_obligation(&next)) {
                                new_borrows.push(next);
                            }
                        }
                    }
                }
                Rvalue::ColumnsNew { capacity, .. } => {
                    check_operand(module, func, capacity, state, *span, diags);
                }
                Rvalue::ColumnsTryPush { columns, value, .. } => {
                    check_place_initialized(func, columns, state, *span, diags);
                    check_write_exclusivity(module, func, columns, state, *span, diags);
                    check_operand(module, func, value, state, *span, diags);
                    append_container_loans(module, func, state, columns, value);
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
                    let loans: Vec<_> = if destination.is_some()
                        && place_type(module, func, place)
                            .is_ok_and(|(ty, _)| can_hold_borrow(module, &ty, &mut BTreeSet::new()))
                    {
                        state.projected_loans(src).map(|(l, _)| l.clone()).collect()
                    } else {
                        Vec::new()
                    };
                    check_operand(module, func, &Operand::Move(src.clone()), state, *span, diags);
                    for loan in loans {
                        let next = ActiveBorrow {
                            borrower: place.local,
                            borrower_path: Vec::new(),
                            ..loan
                        };
                        if !new_borrows.iter().any(|existing| existing.same_obligation(&next)) {
                            new_borrows.push(next);
                        }
                    }
                }
                Rvalue::Alloc { count, .. } => {
                    check_operand(module, func, count, state, *span, diags);
                    is_alloc = true;
                }
            }

            // Keep the owner live through copies, aggregates, and narrower windows of a
            // borrowed buffer, preserving per-field paths so disjoint tuple/enum halves stay distinct.
            // Values whose types contain no reference or slice carry no borrow.
            if track_loans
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
                // Overwriting a previously initialized owning local drops its live fields deterministically.
                let ty = &func.locals[l_idx].ty;
                let is_heap = state.heap_allocs.contains(&place.local);
                if (module.type_needs_drop(ty) || is_heap) && state.moves.owns_storage(l_idx) {
                    if let Some(p) = plan {
                        let places = if is_heap {
                            vec![place.clone()]
                        } else {
                            drop_places_for_state(module, ty, place.clone(), state.moves.get(l_idx))
                        };
                        if !places.is_empty() {
                            let mut reads_self = false;
                            visit_stmt_uses_and_def(stmt, |pl| {
                                reads_self |= place_mentions_local(pl, place.local);
                            });
                            let stage = reads_self.then(|| ty.clone());
                            p.before_stmt.insert((b, si), (places, stage));
                        }
                    }
                }
                // Ending previous borrow held by `place.local`.
                state.remove_borrow(place.local);
                // Reassigning a bound local widens any live borrow range that referenced its old value.
                invalidate_bound_local(state, place.local);
                // Reject writing to a plain local that is currently borrowed by another live ref.
                check_write_exclusivity(module, func, place, state, *span, diags);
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
                check_write_exclusivity(module, func, place, state, *span, diags);
                // Overwriting an owned field must destroy only its currently
                // initialized sub-places; moved fields are already dropped on
                // the moving path (and on join edges when moved conditionally).
                if let Some(p) = plan {
                    let already_dropped = si > 0 && matches!(
                        &func.blocks[b].stmts[si - 1],
                        Statement::Drop { place: prev, .. } if prev == place
                    );
                    if state.moves.owns_storage(place.local.index()) && !already_dropped {
                        if let Ok((ty, _)) = place_type(module, func, place) {
                            let places = drop_places_for_projected_dst(
                                module,
                                &ty,
                                place,
                                state.moves.get(place.local.index()),
                            );
                            if !places.is_empty() {
                                let stage = match rvalue {
                                    Rvalue::Use(Operand::Move(src)) if src.is_plain_local() && src.local != place.local => None,
                                    _ => Some(ty),
                                };
                                p.before_stmt.insert((b, si), (places, stage));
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
                } else {
                    record_or_escape_deref_loans(func, place, new_borrows, state, *span, diags);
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
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, additional, state, *span, diags);
        }
        Statement::TableSet {
            table,
            handle,
            value,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, handle, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
            append_container_loans(module, func, state, table, value);
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            span,
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, dense_index, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
            append_container_loans(module, func, state, table, value);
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
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, handle, state, *span, diags);
            if let Some(d) = dst {
                finish_stmt_dst(module, func, b, si, stmt, d, Some(table), state, *span, diags, plan);
            }
        }
        Statement::TableTake {
            table,
            handle,
            dst,
            span,
            ..
        } => {
            check_place_initialized(func, table, state, *span, diags);
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, handle, state, *span, diags);
            finish_stmt_dst(module, func, b, si, stmt, dst, Some(table), state, *span, diags, plan);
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
            check_write_exclusivity(module, func, table, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                let mut ps = Vec::new();
                operand_places(ea, &mut ps);
                for p in ps {
                    let loans: Vec<_> = state.projected_loans(&p).map(|(brw, _)| brw).collect();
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
            check_write_exclusivity(module, func, columns, state, *span, diags);
            check_operand(module, func, additional, state, *span, diags);
        }
        Statement::ColumnsClear { columns, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(module, func, columns, state, *span, diags);
        }
        Statement::ColumnsPush { columns, value, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(module, func, columns, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
            append_container_loans(module, func, state, columns, value);
        }
        Statement::ColumnsSetAt { columns, index, value, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(module, func, columns, state, *span, diags);
            check_operand(module, func, index, state, *span, diags);
            check_operand(module, func, value, state, *span, diags);
            append_container_loans(module, func, state, columns, value);
        }
        Statement::ColumnsPop { columns, dst, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(module, func, columns, state, *span, diags);
            if let Some(d) = dst {
                finish_stmt_dst(module, func, b, si, stmt, d, Some(columns), state, *span, diags, plan);
            }
        }
        Statement::ColumnsRemove { columns, index, dst, span }
        | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
            check_place_initialized(func, columns, state, *span, diags);
            check_write_exclusivity(module, func, columns, state, *span, diags);
            check_operand(module, func, index, state, *span, diags);
            if let Some(d) = dst {
                finish_stmt_dst(module, func, b, si, stmt, d, Some(columns), state, *span, diags, plan);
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
                check_write_exclusivity(module, func, columns, state, *span, diags);
            }
            check_operand(module, func, index, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                if *mutable {
                    let mut ps = Vec::new();
                    operand_places(ea, &mut ps);
                    for p in ps {
                        let loans: Vec<_> = state.projected_loans(&p).map(|(brw, _)| brw).collect();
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
                finish_stmt_dst(module, func, b, si, stmt, d, None, state, *span, diags, plan);
            }
        }
        Statement::Swap { a, b, span } => {
            check_place_initialized(func, a, state, *span, diags);
            check_place_initialized(func, b, state, *span, diags);
            check_write_exclusivity(module, func, a, state, *span, diags);
            check_write_exclusivity(module, func, b, state, *span, diags);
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
            check_write_exclusivity(module, func, table, state, *span, diags);
            check_operand(module, func, handle_a, state, *span, diags);
            check_operand(module, func, handle_b, state, *span, diags);
            for ea in extra_args {
                check_operand(module, func, ea, state, *span, diags);
                let mut ps = Vec::new();
                operand_places(ea, &mut ps);
                for p in ps {
                    let loans: Vec<_> = state.projected_loans(&p).map(|(brw, _)| brw).collect();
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
                finish_stmt_dst(module, func, b, si, stmt, d, None, state, *span, diags, plan);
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
                check_write_exclusivity(module, func, place, state, *span, diags);
                invalidate_bound_local(state, place.local);
                state.moves.set_moved(place.local.index());
                state.remove_borrow(place.local);
                state.remove_heap_alloc(place.local);
            } else {
                check_write_exclusivity(module, func, place, state, *span, diags);
                if let Some(path) = static_proj_path(&place.projections) {
                    state.moves.add_partial_move(place.local.index(), path);
                }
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
            let ty = &func.locals[l_idx].ty;
            let is_heap = state.heap_allocs.contains(local);
            if (module.type_needs_drop(ty) || is_heap) && state.moves.owns_storage(l_idx) {
                if let Some(p) = plan {
                    let places = if is_heap {
                        vec![Place::local(*local)]
                    } else {
                        drop_places_for_state(module, ty, Place::local(*local), state.moves.get(l_idx))
                    };
                    if !places.is_empty() {
                        p.before_stmt.insert((b, si), (places, None));
                    }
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
