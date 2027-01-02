use super::*;

impl<'a> MirLowerCtx<'a> {

    // MIR place operands are read when their enclosing instruction executes.
    // Save the value now if a later expression could change the source first.
    pub(super) fn capture_value(&self, bc: &mut BodyCtx, value: Operand, span: MirSpan) -> Operand {
        match &value {
            Operand::Copy(p) | Operand::Move(p)
                if !p.is_plain_local() || !bc.func.locals[p.local.index()].is_temporary =>
            {
                self.freeze_call_operand(bc, value, span)
            }
            _ => value,
        }
    }

    pub(super) fn may_change_place(expr: &HirExpr) -> bool {
        !matches!(expr.kind, HirExprKind::Literal(_)) && !Self::is_pure_place_read(expr)
    }

    pub(super) fn lower_ordered_values<'e>(
        &mut self,
        bc: &mut BodyCtx,
        elems: impl DoubleEndedIterator<Item = &'e HirExpr> + ExactSizeIterator + Clone,
        targets: Option<&[Type]>,
    ) -> Vec<Operand> {
        let last_effect = elems.clone().rposition(Self::may_change_place).unwrap_or(0);
        elems.enumerate().map(|(i, expr)| {
            let span = Self::mir_span(expr.span);
            let value = if let Some(types) = targets {
                self.lower_aggregate_value(bc, expr, &types[i], span)
            } else {
                self.lower_expr(bc, expr)
            };
            if i < last_effect { self.capture_value(bc, value, span) } else { value }
        }).collect()
    }

    fn lower_aggregate_value(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        ty: &Type,
        span: MirSpan,
    ) -> Operand {
        let value = self.lower_expr_coerced(bc, expr, ty, span);
        // A reference or slice in a payload borrows its backing local.
        if !matches!(ty, Type::Slice { .. } | Type::Ref { .. }) {
            t10::mark_moved_expr(bc, expr);
        }
        value
    }

    pub(crate) fn lower_expr_coerced(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        target_ty: &Type,
        span: MirSpan,
    ) -> Operand {
        match &expr.kind {
            HirExprKind::Closure { params, body, .. } => {
                if let Type::Func(id) = target_ty {
                    let sig = self.module.func_sigs[id.index()].clone();
                    let by_ref: Vec<_> = sig.params.iter().map(|ty| matches!(ty, Type::Ref { .. })).collect();
                    let (fid, captures) = self.synthesize_closure_callback(
                        bc, "fn_arg", sig.params, params, sig.ret, body, span, &by_ref, true,
                    );
                    if !captures.is_empty() {
                        return self.unsupported_value(span, "a callback with a captured environment cannot become a function pointer");
                    }
                    return bc.value(target_ty.clone(), Rvalue::Use(Operand::FuncRef(fid)), span);
                }
                match self.check.expr_types.get(&expr.id).cloned() {
                    Some(Ty::Closure { kind, params: p_chk, ret: r_chk, .. }) => {
                        return self.lower_closure_value(
                            bc,
                            params,
                            body,
                            t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                            span,
                        );
                    }
                    Some(Ty::Fn { params: p_chk, ret: r_chk, .. })
                        if matches!(target_ty, Type::Struct(sid) if self.closure_sig_for_struct(*sid).is_some()) =>
                    {
                        return self.lower_closure_value(
                            bc,
                            params,
                            body,
                            t10::ClosureSig { kind: slime_check::ClosureKind::Fn, params: &p_chk, ret: &r_chk },
                            span,
                        );
                    }
                    _ => {}
                }
            }
            HirExprKind::Path { res: Resolution::Local(hl), .. }
                if matches!(target_ty, Type::Struct(sid) if self.closure_sig_for_struct(*sid).is_some()) =>
            {
                if let Type::Struct(sid) = target_ty {
                    if let Some((slot_params, slot_ret)) = self.closure_sig_for_struct(*sid) {
                        if let Some((cb_fid, extra_args)) = bc.callbacks.get(hl).cloned() {
                            return self.wrap_callback_as_closure(
                                bc,
                                cb_fid,
                                extra_args,
                                slot_params,
                                slot_ret,
                                true,
                                false,
                                span,
                            );
                        }
                        if let Some(&ml) = bc.locals.get(hl) {
                            let lty = self.place_ty(&bc.func, &Place::local(ml));
                            if matches!(lty, Type::Func(_)) {
                                let fn_op = self.read_place_op(&bc.func, Place::local(ml));
                                return self.wrap_func_value_as_closure(
                                    bc, fn_op, slot_params, slot_ret, span,
                                );
                            }
                        }
                    }
                }
            }
            HirExprKind::Path { res: Resolution::Def(did), .. }
                if matches!(target_ty, Type::Struct(sid) if self.closure_sig_for_struct(*sid).is_some())
                    && matches!(self.check.expr_types.get(&expr.id), Some(Ty::Fn { .. })) =>
            {
                if let Type::Struct(sid) = target_ty {
                    if let (Some((slot_params, slot_ret)), Some(cb_fid)) = (
                        self.closure_sig_for_struct(*sid),
                        self.named_function_value(expr, *did),
                    ) {
                        return self.wrap_callback_as_closure(
                            bc, cb_fid, Vec::new(), slot_params, slot_ret, false, false, span,
                        );
                    }
                }
            }
            HirExprKind::Block(b) => {
                return self
                    .lower_block_coerced(bc, b, Some(target_ty))
                    .unwrap_or_else(|| default_const_for_type(target_ty));
            }
            HirExprKind::If { cond, then_branch, else_branch } => {
                return self.lower_if_expr(
                    bc,
                    expr.id,
                    cond,
                    then_branch,
                    else_branch.as_deref(),
                    Some(target_ty),
                    span,
                );
            }
            HirExprKind::Match { scrutinee, arms } => {
                return self.lower_match(bc, scrutinee, arms, expr.id, Some(target_ty), span);
            }
            HirExprKind::Tuple(elems) => {
                if let Type::Tuple(ts) = target_ty {
                    if ts.len() == elems.len() {
                        let ops = self.lower_ordered_values(bc, elems.iter(), Some(ts));
                        let tmp = bc.new_temp(target_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Tuple,
                                operands: ops,
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(tmp));
                    }
                }
            }
            HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::None), .. } => {
                if let Type::Enum(eid) = target_ty {
                    let tmp = bc.new_temp(Type::Enum(*eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: *eid, variant: 0 },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path { res: Resolution::Builtin(sym), .. } = &callee.kind {
                    if let Type::Enum(eid) = target_ty {
                        let edef = &self.module.enums[eid.index()];
                        let vidx = match sym {
                            BuiltinSym::Some if edef.variants.get(1).is_some_and(|v| v.name == "Some") => Some(1u32),
                            BuiltinSym::Ok if edef.variants.first().is_some_and(|v| v.name == "Ok") => Some(0u32),
                            BuiltinSym::Err if edef.variants.get(1).is_some_and(|v| v.name == "Err") => Some(1u32),
                            _ => None,
                        };
                        if let (Some(vi), Some(arg)) = (vidx, args.first()) {
                            let payload_ty = edef.variants[vi as usize].payload[0].clone();
                            let op = self.lower_expr_coerced(
                                bc,
                                &arg.value,
                                &payload_ty,
                                Self::mir_span(arg.span),
                            );
                            t10::mark_moved_expr(bc, &arg.value);
                            let tmp = bc.new_temp(Type::Enum(*eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum { enum_id: *eid, variant: vi },
                                    operands: vec![op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(tmp));
                        }
                    }
                }
            }
            HirExprKind::Path { res: Resolution::Local(hl), .. } => {
                if let Type::Ref { mutable, inner } = target_ty {
                    if let Some(&ml) = bc.locals.get(hl) {
                        if let Type::Ref { mutable: src_mut, inner: src_inner } =
                            self.place_ty(&bc.func, &Place::local(ml))
                        {
                            if src_inner == *inner {
                                if *mutable == src_mut {
                                    return self.read_place_op(&bc.func, Place::local(ml));
                                }
                                if src_mut && !*mutable {
                                    let tmp = bc.new_temp(target_ty.clone(), span);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(tmp),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: Place::local(ml).deref(),
                                        },
                                        span,
                                    });
                                    return self.read_place_op(&bc.func, Place::local(tmp));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        if let Type::Ref { mutable, inner } = target_ty {
            if let Some(place) = self.place_for_access(bc, expr, *mutable) {
                let pty = self.place_ty(&bc.func, &place);
                if pty == **inner {
                    let tmp = bc.new_temp(target_ty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Borrow { mutable: *mutable, place },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            let op = self.lower_expr(bc, expr);
            let op_ty = self.operand_ty(&bc.func, &op);
            if op_ty == *target_ty {
                return op;
            }
            if let Type::Ref { mutable: src_mut, inner: ref src_inner } = op_ty {
                if src_inner == inner && src_mut && !*mutable {
                    let inner_clone = src_inner.clone();
                    let tmp = bc.new_temp(
                        Type::Ref { mutable: true, inner: inner_clone },
                        span,
                    );
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    return bc.value(
                        target_ty.clone(),
                        Rvalue::Borrow {
                            mutable: false,
                            place: Place::local(tmp).deref(),
                        },
                        span,
                    );
                }
            }
            if op_ty == **inner {
                let tmp = bc.new_temp(op_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                let ref_tmp = bc.new_temp(target_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(ref_tmp),
                    rvalue: Rvalue::Borrow {
                        mutable: *mutable,
                        place: Place::local(tmp),
                    },
                    span,
                });
                return self.read_place_op(&bc.func, Place::local(ref_tmp));
            }
            return op;
        }

        let needs_buf_view = match self.check.expr_types.get(&expr.id) {
            Some(Ty::VecList(_) | Ty::String) => true,
            Some(Ty::View(inner) | Ty::MutView(inner)) => {
                matches!(inner.as_ref(), Ty::VecList(_) | Ty::String)
            }
            _ => false,
        };
        if matches!(target_ty, Type::Slice { mutable: false, .. }) && needs_buf_view {
            return Operand::Copy(self.as_view(bc, expr, false, span));
        }

        let op = self.lower_expr(bc, expr);
        if let Type::Struct(sid) = target_ty {
            if let Some(def) = self.module.fat_ptr_structs.get(sid).cloned() {
                if self.operand_ty(&bc.func, &op) != *target_ty {
                    if let Some(Ty::DynTrait(tid) | Ty::BoxDyn(tid)) =
                        self.check.expr_types.get(&expr.id).cloned()
                    {
                        return self.lower_dyn_coerce(bc, expr, tid, def.owned, span);
                    }
                    if let Some((&(tid, _), _)) = self
                        .t10
                        .fat_structs
                        .iter()
                        .find(|((_, owned), s)| *s == sid && *owned == def.owned)
                    {
                        return self.lower_dyn_coerce(bc, expr, tid, def.owned, span);
                    }
                }
            }
        }
        self.shared_slice_operand(bc, op, target_ty, span)
    }

    pub(crate) fn lower_stmt(&mut self, bc: &mut BodyCtx, stmt: &HirStmt) {
        let span = Self::mir_span(stmt.span);
        match &stmt.kind {
            HirStmtKind::Let {
                is_mut,
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                // Save closures into local variables with zero heap allocation:
                // capturing closures stay in `bc.callbacks` (env passed as extra args),
                // non-capturing closures also bind a first-class `FuncRef` local.
                if let HirPatternKind::Binding { local, name, subpattern: None, .. } = &pattern.kind {
                    if !*is_mut {
                        if let Some(alias) = self.template_alias(bc, init) {
                            // The call chooses the concrete callback. Binding the alias
                            // itself needs no executable pointer or closure storage.
                            bc.template_aliases.insert(*local, alias);
                            return;
                        }
                    }
                    if let HirExprKind::Closure { params, body, .. } = &init.kind {
                        if let Some(Ty::Fn { params: fn_params, ret, .. }) =
                            self.check.expr_types.get(&init.id).cloned()
                        {
                            let param_tys: Vec<Type> = fn_params
                                .iter()
                                .map(|(mode, t)| {
                                    let inner = self.lower_checked_ty(t);
                                    t10::abi_param_ty(&self.module, *mode, inner)
                                })
                                .collect();
                            let by_refs: Vec<bool> = param_tys
                                .iter()
                                .map(|t| matches!(t, Type::Ref { .. }))
                                .collect();
                            let ret_ty = self.lower_checked_ty(&ret);
                            let (fid, extra_args) = self.synthesize_closure_callback(
                                bc,
                                "let_closure",
                                param_tys,
                                params,
                                ret_ty,
                                body,
                                span,
                                &by_refs,
                                true,
                            );
                            let is_non_capturing = extra_args.is_empty();
                            if !*is_mut || !is_non_capturing {
                                bc.callbacks.insert(*local, (fid, extra_args));
                            }
                            if is_non_capturing {
                                let ty = self.function_value_type(fid);
                                let ml = bc.func.add_local(name.clone(), ty, *is_mut, span);
                                bc.locals.insert(*local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(Operand::FuncRef(fid)),
                                    span,
                                });
                            }
                            return;
                        }
                    } else if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(src),
                    } = &init.kind
                    {
                        if segments.len() == 1 {
                            if let Some(entry) = bc.callbacks.get(src).cloned() {
                                let is_non_capturing = entry.1.is_empty();
                                if !*is_mut || !is_non_capturing {
                                    bc.callbacks.insert(*local, entry);
                                }
                                if !is_non_capturing {
                                    return;
                                }
                            }
                        }
                    } else if let (false, HirExprKind::Path { res: Resolution::Def(did), .. }) =
                        (*is_mut, &init.kind)
                    {
                        if let Some(fid) = self.named_function_value(init, *did) {
                            let ty = self.function_value_type(fid);
                            let ml = bc.func.add_local(name.clone(), ty, false, span);
                            bc.locals.insert(*local, ml);
                            bc.callbacks.insert(*local, (fid, Vec::new()));
                            bc.emit(Statement::Assign {
                                place: Place::local(ml),
                                rvalue: Rvalue::Use(Operand::FuncRef(fid)),
                                span,
                            });
                            return;
                        }
                    }
                }
                let mut ann_ty = ty.as_ref().map(|t| self.lower_hir_type(t));
                // A local [T] annotation describes the element type. The
                // exclusive borrow comes from as_mut_slice, just as for an
                // inferred binding. Preserve it before coercion can turn
                // the operand into a shared view. A mutable binding alone
                // never upgrades a shared source.
                if let Some(Type::Slice { mutable, .. }) = &mut ann_ty {
                    if *is_mut && self.check.is_exclusive_slice_init(self.hir, init) {
                        *mutable = true;
                    }
                }
                let exclusive_range = matches!(init.kind, HirExprKind::Index { .. })
                    && self.check.is_exclusive_slice_init(self.hir, init);
                let init_op = if exclusive_range {
                    let window = self.range_argument(bc, init, true, &mut HashMap::new())
                        .expect("checked mutable range");
                    ann_ty = Some(self.place_ty(&bc.func, &window));
                    Operand::Move(window)
                } else if matches!(self.check.expr_types.get(&init.id), Some(Ty::VecList(_) | Ty::String))
                    && ann_ty.as_ref().is_some_and(Type::is_slice)
                {
                    Operand::Copy(self.as_view(bc, init, false, span))
                } else if *is_mut {
                    if let HirExprKind::MethodCall { base, method, args, .. } = &init.kind {
                        if method == "project" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_) | Ty::ColumnsView { .. })) {
                            self.lower_columns_project(bc, base, args, true, span)
                        } else if let Some(ref target_ty) = ann_ty {
                            self.lower_expr_coerced(bc, init, target_ty, span)
                        } else {
                            self.lower_expr(bc, init)
                        }
                    } else if let Some(ref target_ty) = ann_ty {
                        self.lower_expr_coerced(bc, init, target_ty, span)
                    } else {
                        self.lower_expr(bc, init)
                    }
                } else if let Some(ref target_ty) = ann_ty {
                    self.lower_expr_coerced(bc, init, target_ty, span)
                } else {
                    self.lower_expr(bc, init)
                };
                let init_ty = ann_ty.unwrap_or_else(|| self.operand_ty(&bc.func, &init_op));
                let init_op = self.shared_slice_operand(bc, init_op, &init_ty, span);
                // As in match, both the discriminant and successful bindings
                // must refer to the same borrowed element. Evaluate indices once.
                if let Operand::Move(place) = &init_op {
                    if place.projections.iter().any(|p| matches!(p, Projection::Deref | Projection::Index(_)))
                        && !matches!(pattern.kind, HirPatternKind::Binding { subpattern: None, .. })
                    {
                        if let Some(fallback) = else_branch {
                            let fail = bc.func.add_block();
                            self.require_pattern(bc, place.clone(), &init_ty, pattern, fail);
                            let matched = bc.cur_block;
                            bc.cur_block = fail;
                            let _ = self.lower_block(bc, fallback);
                            bc.cur_block = matched;
                            bc.terminated = false;
                        }
                        self.bind_pattern_by_ref(bc, place.clone(), &init_ty, pattern, span);
                        return;
                    }
                }
                if let Some(fallback) = else_branch {
                    let tmp = bc.new_temp(init_ty.clone(), span);
                    if let Some(ty) = self.check.expr_types.get(&init.id) {
                        let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                        if let Some(shape) = crate::mir_lower::core::types::ty_view_shape(&concrete) {
                            crate::mir_lower::core::types::insert_local_shape(&mut bc.func, tmp, shape);
                        }
                        self.track_secret_local(bc, tmp, ty);
                        self.collect_secret_pattern_locals(bc, ty, pattern);
                    }
                    if self.module.is_type_linear(&init_ty) {
                        self.module
                            .unpacked_linear_temps
                            .entry(bc.func.id)
                            .or_default()
                            .insert(tmp);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp), rvalue: Rvalue::Use(init_op), span,
                    });
                    let fail = bc.func.add_block();
                    self.require_pattern(bc, Place::local(tmp), &init_ty, pattern, fail);
                    let matched = bc.cur_block;
                    bc.cur_block = fail;
                    let _ = self.lower_block(bc, fallback);
                    bc.cur_block = matched;
                    bc.terminated = false;
                    self.bind_pattern_mir(bc, Place::local(tmp), &init_ty, pattern, span);
                    return;
                }
                match &pattern.kind {
                    HirPatternKind::Binding { local, name, subpattern, .. } => {
                        let is_ref = matches!(init_ty, Type::Ref { .. });
                        let ml = bc.func.add_local(name.clone(), init_ty, *is_mut, span);
                        if let Some(ty) = self.check.expr_types.get(&init.id) {
                            let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                            if let Some(shape) = crate::mir_lower::core::types::ty_view_shape(&concrete) {
                                crate::mir_lower::core::types::insert_local_shape(&mut bc.func, ml, shape);
                            }
                        }
                        bc.locals.insert(*local, ml);
                        if is_ref {
                            bc.is_ref_param.insert(ml, true);
                        } else {
                            t10::mark_moved_expr(bc, init);
                            t10::track_owned_local(&self.module, bc, ml);
                            if let Some(ty) = self.check.expr_types.get(&init.id) {
                                self.track_secret_local(bc, ml, ty);
                            }
                            self.track_conc_local(bc, self.check.expr_types.get(&init.id), ml);
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(ml),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                        if let Some(inner) = subpattern {
                            if let Some(ty) = self.check.expr_types.get(&init.id) {
                                self.collect_secret_pattern_locals(bc, ty, inner);
                            }
                            let ty = bc.func.locals[ml.index()].ty.clone();
                            self.bind_pattern_mir(bc, Place::local(ml), &ty, inner, span);
                        }
                    }
                    HirPatternKind::Wildcard => {
                        // An anonymous binding owns the initializer until scope
                        // exit just like a named let. Reuse its result slot.
                        if let Operand::Move(place) = init_op {
                            let is_secret = place.projections.is_empty()
                                && bc.func.locals[place.local.index()].is_temporary
                                && self.check.expr_types.get(&init.id).is_some_and(|ty| {
                                    self.mark_secret_local(bc, place.local, ty)
                                });
                            let tracked = {
                                let result = &mut bc.func.locals[place.local.index()];
                                if place.projections.is_empty() && result.is_temporary && (self.module.type_needs_drop(&result.ty) || is_secret) {
                                    result.name = "_".to_owned();
                                    result.is_temporary = false;
                                    is_secret
                                        || slime_mir::cleanup::type_has_user_drop(
                                            &self.module,
                                            &self.module.user_drops,
                                            &result.ty,
                                        )
                                } else {
                                    false
                                }
                            };
                            if tracked {
                                if let Some((_, drops)) = bc.scope_drop_locals.last_mut() {
                                    if !drops.contains(&place.local) {
                                        drops.push(place.local);
                                    }
                                }
                            }
                        }
                    }
                    // The checker already proved every plain let irrefutable.
                    _ => {
                        let tmp = bc.new_temp(init_ty.clone(), span);
                        if let Some(ty) = self.check.expr_types.get(&init.id) {
                            let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                            if let Some(shape) = crate::mir_lower::core::types::ty_view_shape(&concrete) {
                                crate::mir_lower::core::types::insert_local_shape(&mut bc.func, tmp, shape);
                            }
                            self.track_secret_local(bc, tmp, ty);
                            self.collect_secret_pattern_locals(bc, ty, pattern);
                        }
                        if self.module.is_type_linear(&init_ty) {
                            self.module
                                .unpacked_linear_temps
                                .entry(bc.func.id)
                                .or_default()
                                .insert(tmp);
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                        self.bind_pattern_mir(bc, Place::local(tmp), &init_ty, pattern, span);
                    }
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                if let HirExprKind::Path { res: Resolution::Local(id), .. } = &target.kind {
                    if bc.callbacks.contains_key(id) && !bc.locals.contains_key(id) {
                        self.unsupported_value(span, "cannot reassign a specialized callback");
                        return;
                    }
                }
                // Coerce inside each RHS branch, while the chosen array is still
                // available. Distinct array lengths share the same slice header.
                let slice = match (op, self.check.expr_types.get(&target.id)) {
                    (AssignOp::Assign, Some(ty @ Ty::Slice(_))) => match &target.kind {
                        HirExprKind::Path { res: Resolution::Local(id), .. } => bc
                            .locals
                            .get(id)
                            .map(|&local| self.place_ty(&bc.func, &Place::local(local))),
                        HirExprKind::Field { .. } | HirExprKind::FieldProject { .. } => {
                            Some(self.lower_checked_ty(ty))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                let rhs = match slice {
                    Some(ty @ Type::Slice { mutable: false, .. }) => self.lower_expr_coerced(bc, value, &ty, span),
                    _ => self.lower_expr(bc, value),
                };
                // Freeze a projected source before taking a mutable view of
                // the destination, e.g. rows[i].x = rows[j].y.
                let rhs = if matches!(&rhs, Operand::Copy(p) if !p.is_plain_local()) {
                    bc.value(self.operand_ty(&bc.func, &rhs), Rvalue::Use(rhs), span)
                } else { rhs };
                if let HirExprKind::Field { base, field, .. } = &target.kind {
                    if field.len() > 1 && matches!(self.check.expr_types.get(&base.id), Some(Ty::Vec(..))) {
                        if let Some(dst) = self.place_for_access(bc, base, true) {
                            self.assign_swizzle(bc, dst, field, *op, rhs, span);
                        }
                        return;
                    }
                }
                if let HirExprKind::Index { base, index } = &target.kind {
                    if matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
                        if let Some(cols_place) = self.place_for_access(bc, base, true) {
                            let raw_idx = self.lower_expr(bc, index);
                            let idx = self.coerce_u32_index(bc, raw_idx, span);
                            let final_op = match op {
                                AssignOp::Assign => rhs,
                                other => {
                                    let elem_ty = self.columns_elem_ty(&bc.func, &cols_place);
                                    let cur_op = bc.value(
                                        elem_ty.clone(),
                                        Rvalue::ColumnsGetAt {
                                            columns: cols_place.clone(),
                                            index: idx.clone(),
                                        },
                                        span,
                                    );
                                    let rhs_ty = self.operand_ty(&bc.func, &rhs);
                                    let source_ty = self.check.expr_types.get(&target.id);
                                    let bop = assign_op_to_binop(*other, &elem_ty, &rhs_ty);
                                    let rhs = if elem_ty.is_vec() && rhs_ty == Type::F32 && bop != BinOp::VecScale {
                                        vectors::splat(bc, rhs, &elem_ty, span)
                                    } else { rhs };
                                    emit_source_binary(bc, elem_ty, source_ty, bop, cur_op, rhs, span)
                                }
                            };
                            bc.emit(Statement::ColumnsSetAt {
                                columns: cols_place,
                                index: idx,
                                value: final_op,
                                span,
                            });
                        }
                        return;
                    }
                }
                if let Some(mut place) = self.place_for_access(bc, target, true) {
                    if let Type::Ref { mutable: true, inner } = self.place_ty(&bc.func, &place) {
                        let rhs_ty = self.operand_ty(&bc.func, &rhs);
                        if !matches!(rhs_ty, Type::Ref { .. }) && rhs_ty == *inner {
                            place = place.deref();
                        }
                    }
                    let final_op = match op {
                        AssignOp::Assign => rhs,
                        other => {
                            let cur_op = Operand::Copy(place.clone());
                            let cur_ty = self.place_ty(&bc.func, &place);
                            let rhs_ty = self.operand_ty(&bc.func, &rhs);
                            let source_ty = self.check.expr_types.get(&target.id);
                            if let Some(is_bf16) = numeric::half_float::is_half_ty(source_ty) {
                                let bop = match other {
                                    AssignOp::AddAssign => BinOp::FAdd,
                                    AssignOp::SubAssign => BinOp::FSub,
                                    AssignOp::MulAssign => BinOp::FMul,
                                    AssignOp::DivAssign => BinOp::FDiv,
                                    AssignOp::RemAssign => BinOp::FRem,
                                    _ => return,
                                };
                                self.half_binary(bc, is_bf16, bop, cur_op, rhs, span)
                            } else if let Some(signed) = numeric::wide128::is_wide128_ty(source_ty) {
                                let Some(bop) = numeric::wide128_methods::assign_to_binary(*other) else { return };
                                self.w128_binary(bc, bop, cur_op, rhs, signed, span)
                            } else if let Some((is_wrap, inner_ty)) = numeric::wide128::unwrap_wrapper_ty(source_ty) {
                                let Some(bop) = numeric::wide128_methods::assign_to_binary(*other) else { return };
                                let inner_ty = inner_ty.clone();
                                self.lower_wrapper_binary(bc, is_wrap, &inner_ty, bop, (cur_op, rhs), span)
                            } else if matches!(source_ty, Some(Ty::Decimal)) {
                                let Some(bop) = numeric::wide128_methods::assign_to_binary(*other) else { return };
                                self.lower_decimal_binary(bc, bop, cur_op, rhs, span)
                            } else if matches!(source_ty, Some(Ty::BigInt)) {
                                let Some(bop) = numeric::wide128_methods::assign_to_binary(*other) else { return };
                                let rp = self.materialize_place(bc, value, false, span); let lp = place.clone(); self.lower_bigint_binary_p(bc, bop, &lp, &rp, span)
                            } else if let (Some(Ty::Vec(..)), Type::Array(elem, n)) = (source_ty, &cur_ty) {
                                let bop = assign_op_to_binop(*other, elem, elem);
                                vectors::binary(bc, *elem.clone(), *n, bop, (cur_op, cur_ty), (rhs, rhs_ty), span)
                            } else {
                                let bop = assign_op_to_binop(*other, &cur_ty, &rhs_ty);
                                let rhs = if cur_ty.is_vec() && rhs_ty == Type::F32 && bop != BinOp::VecScale {
                                    vectors::splat(bc, rhs, &cur_ty, span)
                                } else { rhs };
                                emit_source_binary(bc, cur_ty, source_ty, bop, cur_op, rhs, span)
                            }
                        }
                    };
                    let mut replaced_by_swap = false;
                    if *op == AssignOp::Assign {
                        let is_self_assign = place.is_plain_local()
                            && matches!(
                                &value.kind,
                                HirExprKind::Path { res: Resolution::Local(hl), .. }
                                    if bc.locals.get(hl) == Some(&place.local)
                            );
                        if is_self_assign {
                            return;
                        }
                        let pty = self.place_ty(&bc.func, &place);
                        if t10::t10_owned_contains(&self.module, &pty) {
                            t10::mark_moved_expr(bc, value);
                            let old_live = place.is_plain_local() && !bc.moved_owned.contains(&place.local);
                            if old_live || !place.is_plain_local() {
                                self.emit_t10_drop_place(bc, place.clone(), &pty, span);
                                if place.is_plain_local() {
                                    bc.moved_owned.remove(&place.local);
                                }
                            }
                        } else if place.is_plain_local() && bc.conc_locals.contains_key(&place.local) {
                            t10::mark_moved_expr(bc, value);
                            if !bc.moved_owned.contains(&place.local) {
                                let _ = self.emit_conc_drop_local(bc, place.local, span);
                            }
                            bc.moved_owned.remove(&place.local);
                        }
                        let is_secret_assign = self.module.contains_secrets
                            && !matches!(pty, Type::Ref { .. })
                            && self.check.expr_types.get(&target.id).is_some_and(|ty| {
                                let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                                slime_check::ty_contains_secret(self.hir, &concrete)
                            });
                        if is_secret_assign {
                            if place.is_plain_local() {
                                if let Some(target_ty) = self.check.expr_types.get(&target.id) {
                                    self.mark_secret_local(bc, place.local, target_ty);
                                }
                                let reads_self = matches!(
                                    &final_op,
                                    Operand::Copy(p) | Operand::Move(p) if p.local == place.local
                                );
                                if reads_self {
                                    let rhs_tmp = bc.func.add_local(
                                        "__secret_rhs".to_owned(),
                                        pty.clone(),
                                        true,
                                        span,
                                    );
                                    bc.func.secret_locals.insert(rhs_tmp);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(rhs_tmp),
                                        rvalue: Rvalue::Use(final_op.clone()),
                                        span,
                                    });
                                    bc.emit(Statement::StorageDead { local: place.local, span });
                                    bc.emit(Statement::Assign {
                                        place: place.clone(),
                                        rvalue: Rvalue::Use(Operand::Move(Place::local(rhs_tmp))),
                                        span,
                                    });
                                    bc.emit(Statement::StorageDead { local: rhs_tmp, span });
                                    replaced_by_swap = true;
                                } else {
                                    bc.emit(Statement::StorageDead { local: place.local, span });
                                }
                            } else {
                                let swap_tmp = bc.func.add_local(
                                    "__secret_swap".to_owned(),
                                    pty,
                                    true,
                                    span,
                                );
                                bc.func.secret_locals.insert(swap_tmp);
                                bc.emit(Statement::Assign {
                                    place: Place::local(swap_tmp),
                                    rvalue: Rvalue::Use(final_op.clone()),
                                    span,
                                });
                                bc.emit(Statement::Swap {
                                    a: place.clone(),
                                    b: Place::local(swap_tmp),
                                    span,
                                });
                                bc.emit(Statement::StorageDead { local: swap_tmp, span });
                                replaced_by_swap = true;
                            }
                        }
                    }
                    if !replaced_by_swap {
                        bc.emit(Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(final_op),
                            span,
                        });
                    }
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.lower_expr(bc, expr);
            }
            HirStmtKind::Defer { body } => {
                self.cleanup_record(bc, false, body.clone());
            }
            HirStmtKind::ErrDefer { body } => {
                self.cleanup_record(bc, true, body.clone());
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    pub(crate) fn lower_place(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Option<Place> {
        self.place_for_access(bc, expr, false)
    }

    pub(crate) fn place_for_access(&mut self, bc: &mut BodyCtx, expr: &HirExpr, mutable: bool) -> Option<Place> {
        // Validate the entire path before emitting code. A temporary base (e.g.
        // a constant array) takes the expression path, which evaluates its own indices.
        pub(crate) enum Step<'a> {
            Field(u32),
            VariantField(u32, u32),
            Index(&'a HirExpr, &'a HirExpr),
        }
        let mut steps = Vec::new();
        let mut cur = expr;
        let (local, override_deref) = loop {
            if let Some(&ml) = bc.row_overrides.get(&cur.id) {
                break (ml, true);
            }
            match &cur.kind {
                HirExprKind::Path { res: Resolution::Local(hl), .. } => break (*bc.locals.get(hl)?, false),
                HirExprKind::Field { base, field, .. } => {
                    let ty = self.check.expr_types.get(&base.id)?;
                    steps.push((Step::Field(self.field_idx_for_ty(ty, field)? as u32), cur));
                    cur = base;
                }
                HirExprKind::FieldProject { base, field_local, .. } => {
                    let (variant_index, idx, _) = self.resolve_comptime_proj(base, *field_local)?;
                    let step = match variant_index {
                        Some(vi) => Step::VariantField(vi, idx as u32),
                        None => Step::Field(idx as u32),
                    };
                    steps.push((step, cur));
                    cur = base;
                }
                HirExprKind::Index { base, index } => {
                    if matches!(index.kind, HirExprKind::Range { .. }) {
                        return None;
                    }
                    steps.push((Step::Index(base, index), cur));
                    cur = base;
                }
                _ if matches!(self.check.expr_types.get(&cur.id), Some(Ty::MutView(_) | Ty::View(_))) => {
                    let op = self.lower_expr(bc, cur);
                    let ty = self.operand_ty(&bc.func, &op);
                    let tmp = bc.new_temp(ty, Self::mir_span(cur.span));
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(op),
                        span: Self::mir_span(cur.span),
                    });
                    break (tmp, true);
                }
                _ => return None,
            }
        };
        if local.index() < bc.func.param_count
            || !bc.is_ref_param.get(&local).copied().unwrap_or(false)
        {
            self.record_view_width(bc, local, cur);
        }
        let mut place = Place::local(local);
        if override_deref || bc.is_ref_param.get(&local).copied().unwrap_or(false) {
            place = place.deref();
        }
        // A projected parallel row has no storage for omitted fields.
        // Resolve the first field by its declaration index before applying
        // any remaining projections into the selected value.
        if let Type::Struct(id) = bc.func.locals[local.index()].ty {
            if let Some(fields) = self.t12.projected_rows.get(&id) {
                let Some((Step::Field(field), _)) = steps.last_mut() else {
                    self.unsupported_value(Self::mir_span(cur.span), "select a field of the partial column row");
                    return None;
                };
                let Some(position) = fields.iter().position(|i| i == field) else {
                    self.unsupported_value(Self::mir_span(expr.span), "field is absent from the column projection");
                    return None;
                };
                *field = position as u32;
            }
        }
        for (step, projected) in steps.into_iter().rev() {
            // Field and index access auto-dereference the current base.
            // Leave a final reference intact when the caller needs the loan itself.
            let mut ty = self.place_ty(&bc.func, &place);
            while let Type::Ref { inner, .. } = ty {
                place = place.deref();
                ty = *inner;
            }
            match step {
                Step::Field(i) => {
                    if let Type::ColumnsView { mutable: vmut, elem_type, fields } = ty {
                        let span = Self::mir_span(projected.span);
                        let &fi = fields.get(i as usize)?;
                        let col_ty = self.column_field_ty(elem_type, fi);
                        let slice_ty = Type::Slice { mutable: vmut, elem: Box::new(col_ty) };
                        let tmp = bc.new_temp(slice_ty, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsViewField {
                                view: place,
                                field_pos: i,
                            },
                            span,
                        });
                        place = Place::local(tmp);
                    } else if matches!(ty, Type::Table(id) if self.module.table_types[id.index()].buffer.is_some()) {
                        let span = Self::mir_span(projected.span);
                        let view = self.buffer_view(bc, place, mutable, span);
                        let idx0 = bc.new_temp(Type::U32, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(idx0),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                            span,
                        });
                        place = Place::local(view).index(idx0).field(i);
                    } else {
                        place = vectors::lane(place, &ty, i, bc, Self::mir_span(expr.span));
                    }
                }
                Step::VariantField(vi, i) => {
                    place = place.downcast(vi).field(i);
                }
                Step::Index(base_expr, index) => {
                    if matches!(ty, Type::ColumnsView { .. }) {
                        return None;
                    }
                    let span = Self::mir_span(index.span);
                    if let Some(map_ty) = self.check.expr_types.get(&base_expr.id).cloned() {
                        let inner_map = match &map_ty {
                            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                            other => other,
                        };
                        if matches!(inner_map, Ty::Map(..)) {
                            place = self.lower_map_index_place(bc, place, &map_ty, index, mutable, span);
                            continue;
                        }
                    }
                    let op = self.lower_expr(bc, index);
                    let idx = bc.new_temp(self.operand_ty(&bc.func, &op), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    if let Type::Table(id) = ty {
                        if self.module.table_types[id.index()].buffer.is_some() {
                            place = Place::local(self.buffer_view(bc, place, mutable, span));
                        }
                    }
                    place.projections.push(Projection::Index(idx));
                }
            }
            // A nested shared descriptor owns its stride independently of
            // the enclosing aggregate. Keep a write to the descriptor itself
            // on the original aggregate so it replaces the stored header.
            if (!mutable || projected.id != expr.id)
                && matches!(self.check.expr_types.get(&projected.id), Some(Ty::Slice(_) | Ty::Str))
            {
                let ty = self.place_ty(&bc.func, &place);
                if matches!(ty, Type::Slice { mutable: false, .. }) {
                    let span = Self::mir_span(projected.span);
                    let view = bc.new_temp(ty, span);
                    self.record_view_width(bc, view, projected);
                    bc.emit(Statement::Assign {
                        place: Place::local(view),
                        rvalue: Rvalue::Use(Operand::Copy(place)),
                        span,
                    });
                    place = Place::local(view);
                }
            }
        }
        Some(place)
    }

    pub(crate) fn field_idx_for_ty(&self, ty: &Ty, field: &str) -> Option<usize> {
        match ty {
            Ty::View(inner) | Ty::MutView(inner) | Ty::Box(inner) => self.field_idx_for_ty(inner, field),
            Ty::Named(did, _) => {
                self.hir.structs.get(did)?.fields.iter().position(|f| f.name == field)
            }
            Ty::TableStats => Ty::TABLE_STATS_FIELDS.iter().position(|f| *f == field),
            Ty::ColumnsView { fields, .. } => fields.iter().position(|f| f == field),
            Ty::Vec(_, _) => match field {
                "x" | "r" => Some(0),
                "y" | "g" => Some(1),
                "z" | "b" => Some(2),
                "w" | "a" => Some(3),
                _ => None,
            },
            Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => match field {
                "start" => Some(0),
                "len" => Some(1),
                _ => None,
            },
            Ty::DiffWitness(_) => match field {
                "tick" => Some(0),
                "left" => Some(1),
                "right" => Some(2),
                _ => None,
            },
            Ty::Tuple(_) => field.parse::<usize>().ok(),
            _ => None,
        }
    }

    pub(crate) fn lower_literal(&mut self, lit: &Literal, id: HirId, span: SrcSpan, negated: bool) -> ConstValue {
        let ty = self.check.expr_types.get(&id).unwrap_or(&Ty::Error);
        match lit {
            Literal::Bool(b) => ConstValue::Bool(*b),
            Literal::Int { text, suffix, base } => {
                let kind = match ty {
                    Ty::Int(t) => *t,
                    _ => suffix.as_deref().and_then(IntTy::from_suffix).unwrap_or(IntTy::I32),
                };
                // Parse the unsigned magnitude and apply the sign before
                // conversion, so -2^63 never needs a positive i64 temporary.
                let magnitude = u64::from_str_radix(&text.replace('_', ""), base.radix()).ok();
                if magnitude == Some(0) {
                    match ty {
                        Ty::Float(FloatTy::F16) => return ConstValue::U32(if negated { 0x8000 } else { 0 }),
                        Ty::Float(FloatTy::Bf16) => return ConstValue::U32(if negated { 0x8000 } else { 0 }),
                        Ty::Float(FloatTy::F32) => return ConstValue::F32(if negated { -0.0 } else { 0.0 }),
                        Ty::Float(FloatTy::F64) => return ConstValue::F64(if negated { -0.0 } else { 0.0 }),
                        _ => {}
                    }
                }
                let value = magnitude.and_then(|m| {
                    let n = if negated { -i128::from(m) } else { i128::from(m) };
                    Some(match kind {
                        IntTy::Isize if self.check.pointer_width == PointerWidth::W64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::Usize if self.check.pointer_width == PointerWidth::W64 => ConstValue::U64(u64::try_from(n).ok()?),
                        IntTy::I8 => ConstValue::I32(i8::try_from(n).ok()?.into()),
                        IntTy::I16 => ConstValue::I32(i16::try_from(n).ok()?.into()),
                        IntTy::I32 | IntTy::Isize => ConstValue::I32(i32::try_from(n).ok()?),
                        IntTy::I64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::U8 => ConstValue::U32(u8::try_from(n).ok()?.into()),
                        IntTy::U16 => ConstValue::U32(u16::try_from(n).ok()?.into()),
                        IntTy::U32 | IntTy::Usize => ConstValue::U32(u32::try_from(n).ok()?),
                        IntTy::U64 => ConstValue::U64(u64::try_from(n).ok()?),
                        IntTy::I128 | IntTy::U128 => return None,
                    })
                });
                value.unwrap_or_else(|| {
                    self.diagnostics.push(
                        Diagnostic::error(format!("integer literal out of range for `{}`", kind.as_str()))
                            .with_code("E0319").with_primary(span, "cannot lower integer literal"),
                    );
                    ConstValue::Unit
                })
            }
            Literal::Float { text, suffix } => {
                let clean = text.replace('_', "");
                if matches!(suffix.as_deref(), Some("f16" | "bf16"))
                    || matches!(ty, Ty::Float(FloatTy::F16 | FloatTy::Bf16))
                {
                    let is_bf16 = suffix.as_deref() == Some("bf16")
                        || matches!(ty, Ty::Float(FloatTy::Bf16));
                    let value = clean.parse::<f64>().unwrap_or(0.0);
                    let signed = if negated { -value } else { value };
                    ConstValue::U32(numeric::half_float::f64_to_half_bits(signed, is_bf16))
                } else if suffix.as_deref() == Some("f64") || matches!(ty, Ty::Float(FloatTy::F64)) {
                    let value = clean.parse::<f64>().unwrap_or(0.0);
                    ConstValue::F64(if negated { -value } else { value })
                } else {
                    let value = clean.parse::<f32>().unwrap_or(0.0);
                    ConstValue::F32(if negated { -value } else { value })
                }
            }
            Literal::Char(c) => ConstValue::U32(*c as u32),
            Literal::String(_) | Literal::RawString { .. } => {
                self.diagnostics.push(Diagnostic::error("a string cannot be used as a scalar bound")
                    .with_code("E0323").with_primary(span, "expected a scalar"));
                ConstValue::Unit
            }
        }
    }

    pub(crate) fn integer_constant(&mut self, did: DefId) -> Option<ConstValue> {
        let did = self.resolve_active_def(did);
        let c = self.hir.consts.get(&did)?;
        let n = c.integer?;
        Some(match self.lower_hir_type(&c.ty) {
            Type::I32 => ConstValue::I32(n as i32),
            Type::I64 => ConstValue::I64(n as i64),
            Type::U32 => ConstValue::U32(n as u32),
            Type::U64 => ConstValue::U64(n as u64),
            _ => return None,
        })
    }

    pub(crate) fn lower_constant(&mut self, bc: &mut BodyCtx, did: DefId) -> Operand {
        let did = self.resolve_active_def(did);
        if self.hir.consts.get(&did).is_some_and(|c| c.is_once) {
            let getter = self.ensure_once_getter(did);
            let span = Self::mir_span(self.hir.consts[&did].span);
            return self.emit_direct_call(bc, getter, Vec::new(), span);
        }
        if let Some(value) = self.integer_constant(did) {
            return Operand::Const(value);
        }
        let value = self.hir.consts[&did].value.as_ref().expect("validated constant initializer");
        self.lower_expr(bc, value)
    }

    pub(crate) fn pattern_bound(&mut self, bc: &mut BodyCtx, bound: &HirPattern) -> Operand {
        match &bound.kind {
            HirPatternKind::Literal { lit, negated } => {
                Operand::Const(self.lower_literal(lit, bound.id, bound.span, *negated))
            }
            HirPatternKind::Path(Resolution::Def(did), _) if self.hir.consts.contains_key(did) => {
                self.lower_constant(bc, *did)
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("range patterns require numeric bounds")
                        .with_code("E0301").with_primary(bound.span, "expected a numeric constant"),
                );
                Operand::Const(ConstValue::Unit)
            }
        }
    }

    pub(crate) fn eval_const_value(&mut self, expr: &HirExpr) -> Option<ConstValue> {
        match &expr.kind {
            HirExprKind::Literal(l) => Some(self.lower_literal(l, expr.id, expr.span, false)),
            HirExprKind::Path { res: Resolution::Def(did), .. } => self.integer_constant(*did)
                .or_else(|| {
                    let active = self.resolve_active_def(*did);
                    let c = self.hir.consts.get(&active)?;
                    if c.is_once {
                        return None;
                    }
                    self.eval_const_value(c.value.as_ref()?)
                }),
            HirExprKind::Unary { op: UnaryOp::Neg, expr: inner } => {
                if let HirExprKind::Literal(l @ Literal::Int { .. }) = &inner.kind {
                    return Some(self.lower_literal(l, inner.id, expr.span, true));
                }
                match self.eval_const_value(inner)? {
                    ConstValue::I32(v) => v.checked_neg().map(ConstValue::I32),
                    ConstValue::I64(v) => v.checked_neg().map(ConstValue::I64),
                    ConstValue::F32(v) => Some(ConstValue::F32(-v)),
                    ConstValue::F64(v) => Some(ConstValue::F64(-v)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn unsupported_value(&mut self, span: MirSpan, reason: &str) -> Operand {
        let src = SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end);
        self.diagnostics.push(Diagnostic::error(reason).with_code("E0323")
            .with_primary(src, "cannot lower this expression"));
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn record_view_width(&self, bc: &mut BodyCtx, local: LocalId, expr: &HirExpr) {
        if let Some(ty) = self.check.expr_types.get(&expr.id) {
            let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
            if let Some(shape) = crate::mir_lower::core::types::ty_view_shape(&concrete) {
                crate::mir_lower::core::types::insert_local_shape(&mut bc.func, local, shape);
            }
        }
    }

    pub(crate) fn panic_with_cleanup(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        let start = bc.cur_block;
        self.emit_all_owned_drops(bc, span);
        bc.func.trap_cleanup.insert(start, bc.cur_block);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span,
        });
    }

    pub(crate) fn lower_expr(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Operand {
        let op = self.lower_expr_inner(bc, expr);
        if let Operand::Move(p) | Operand::Copy(p) = &op {
            if p.is_plain_local() {
                self.record_view_width(bc, p.local, expr);
            }
        }
        op
    }

    // Evaluate explicit initializers in source order. Only the final
    // aggregate uses declaration order. A failed `?` must leave later fields
    // untouched and the already-evaluated owners visible to MIR drop planning.
    pub(crate) fn named_operands(
        &mut self,
        bc: &mut BodyCtx,
        declared: &[slime_hir::HirField],
        fields: &[(String, HirExpr, SrcSpan)],
        aggregate: AggregateKind,
        rest: Option<&HirExpr>,
    ) -> Vec<Operand> {
        let field_type = |module: &Module, index: usize| match aggregate {
            AggregateKind::Struct(sid) => module.structs[sid.index()].fields[index].ty.clone(),
            AggregateKind::Enum { enum_id, variant } => {
                module.enums[enum_id.index()].variants[variant as usize].payload[index].clone()
            }
            _ => unreachable!("named fields require a struct or enum variant"),
        };
        let mut slots = vec![None; declared.len()];
        for (name, expr, _) in fields {
            let Some(index) = declared.iter().position(|f| f.name == *name) else { continue };
            let ty = field_type(&self.module, index);
            let mut value = self.lower_aggregate_value(bc, expr, &ty, Self::mir_span(expr.span));
            if bc.terminated { return Vec::new(); }
            value = self.capture_value(bc, value, Self::mir_span(expr.span));
            slots[index] = Some(value);
        }
        let base_local = if let Some(rest_expr) = rest {
            if slots.iter().any(Option::is_none) {
                let bval = self.lower_expr(bc, rest_expr);
                if bc.terminated { return Vec::new(); }
                let bty = self.operand_ty(&bc.func, &bval);
                let bspan = Self::mir_span(rest_expr.span);
                let tmp = bc.new_temp(bty, bspan);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(bval),
                    span: bspan,
                });
                Some(tmp)
            } else {
                None
            }
        } else {
            None
        };
        let mut operands = Vec::with_capacity(slots.len());
        for (index, (field, slot)) in declared.iter().zip(slots).enumerate() {
            let value = if let Some(value) = slot {
                value
            } else if let Some(b_lid) = base_local {
                let mut bp = Place::local(b_lid);
                if matches!(self.place_ty(&bc.func, &bp), Type::Ref { .. }) {
                    bp = bp.deref();
                }
                self.read_place_op(&bc.func, bp.field(index as u32))
            } else if let Some(expr) = &field.default {
                let ty = field_type(&self.module, index);
                self.lower_expr_coerced(bc, expr, &ty, Self::mir_span(expr.span))
            } else {
                default_const_for_type(&field_type(&self.module, index))
            };
            if bc.terminated { return Vec::new(); }
            operands.push(value);
        }
        operands
    }

    // Keep this recursive dispatcher small. In debug builds the stack frame
    // otherwise reserves the temporaries of every arm at every nested call.
    pub(crate) fn lower_expr_inner(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Operand {
        let span = Self::mir_span(expr.span);
        if let Some(&ml) = bc.row_overrides.get(&expr.id) {
            let mut p = Place::local(ml);
            if bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                p = p.deref();
            }
            return self.read_place_op(&bc.func, p);
        }
        match &expr.kind {
            HirExprKind::Literal(Literal::String(value) | Literal::RawString { value, .. }) => {
                let slice = bc.value(text_type(), Rvalue::StaticBytes(value.as_bytes().to_vec()), span);
                if self.check.is_coerced_string_literal(expr.id) {
                    let sp = bc.new_temp(text_type(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(sp),
                        rvalue: Rvalue::Use(slice),
                        span,
                    });
                    self.copy_str_to_string(bc, &Place::local(sp), span)
                } else {
                    slice
                }
            }
            HirExprKind::Literal(lit @ Literal::Int { text, base, suffix }) => {
                let ty = self.check.expr_types.get(&expr.id).cloned().unwrap_or(Ty::Error);
                if matches!(ty, Ty::Int(IntTy::I128 | IntTy::U128))
                    || matches!(suffix.as_deref(), Some("i128" | "u128"))
                {
                    let bits = u128::from_str_radix(&text.replace('_', ""), base.radix()).unwrap_or(0);
                    self.w128_const(bc, bits, span)
                } else {
                    Operand::Const(self.lower_literal(lit, expr.id, expr.span, false))
                }
            }
            HirExprKind::Literal(lit) => {
                Operand::Const(self.lower_literal(lit, expr.id, expr.span, false))
            }
            HirExprKind::Path { res, .. } => self.lower_path_expr(bc, expr, res, span),
            HirExprKind::EnumShorthand { name, args } => self.lower_shorthand(bc, expr, name, args.as_deref(), span),
            HirExprKind::Range { start: Some(lo), end: Some(hi), inclusive } => {
                self.range_literal(bc, lo, hi, *inclusive, span)
            }
            HirExprKind::Tuple(elems) => self.lower_tuple_expr(bc, elems, span),
            HirExprKind::Array(elems) => self.lower_array_expr(bc, expr, elems, span),
            HirExprKind::ArrayRepeat { value, const_len, .. } => self.lower_array_repeat(bc, expr, value, *const_len, span),
            HirExprKind::StructLit { res, fields, rest, .. } => self.lower_struct_expr(bc, expr, res, fields, rest.as_deref(), span),
            HirExprKind::Unary { op, expr: inner } => self.lower_unary_expr(bc, expr, op, inner, span),
            HirExprKind::Binary { op, lhs, rhs } => self.lower_binary_expr(bc, expr, op, lhs, rhs, span),
            HirExprKind::Try(inner) => self.lower_try_expr(bc, expr, inner, span),
            HirExprKind::Field { base, field, .. } => self.lower_field_expr(bc, expr, base, field, span),
            HirExprKind::Index { base, index } => self.lower_index_expr(bc, expr, base, index, span),
            HirExprKind::Block(b) => self
                .lower_block(bc, b)
                .unwrap_or(Operand::Const(ConstValue::Unit)),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if let Some(taken) = self.eval_comptime_bool(cond) {
                    return if taken {
                        self.lower_block(bc, then_branch)
                            .unwrap_or(Operand::Const(ConstValue::Unit))
                    } else if let Some(eb) = else_branch {
                        self.lower_expr(bc, eb)
                    } else {
                        Operand::Const(ConstValue::Unit)
                    };
                }
                self.lower_if_expr(
                    bc,
                    expr.id,
                    cond,
                    then_branch,
                    else_branch.as_deref(),
                    None,
                    span,
                )
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.lower_match(bc, scrutinee, arms, expr.id, None, span)
            }
            HirExprKind::While { label, cond, body } => {
                self.lower_while_expr(bc, label.as_deref(), cond, body, span)
            }
            HirExprKind::Loop { label, body } => {
                self.lower_loop_expr(bc, expr, label.as_deref(), body, span)
            }
            HirExprKind::For {
                label,
                binders,
                iter,
                body,
            } => self.lower_for(bc, label.as_deref(), binders, iter, body, span),
            HirExprKind::Break { label, value } => {
                self.lower_break_expr(bc, label.as_deref(), value.as_deref(), span)
            }
            HirExprKind::Continue { label } => {
                self.lower_continue_expr(bc, label.as_deref(), span)
            }
            HirExprKind::Yield(val) => {
                let v = self.lower_expr(bc, val);
                if let Some(ystub) = bc.yield_stub {
                    if !bc.terminated {
                        let defers = self.cleanup_snapshot_to_loop(bc, 0);
                        if !defers.is_empty() {
                            bc.yield_defers.push((bc.cur_block, defers));
                        }
                        let next_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                            callee: Operand::FuncRef(ystub),
                            args: vec![v],
                            dst: None,
                            next: next_bb,
                            span,
                        });
                        bc.cur_block = next_bb;
                        bc.terminated = false;
                    }
                }
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Return(val) => self.lower_return_expr(bc, val.as_deref(), span),
            HirExprKind::Assert { cond, message } => {
                if let Some(HirExprKind::Literal(Literal::String(text) | Literal::RawString { value: text, .. })) =
                    message.as_ref().map(|m| &m.kind)
                {
                    self.module.assertion_messages.insert(span, text.clone());
                }
                let c_op = self.lower_expr(bc, cond);
                bc.emit(Statement::Assert {
                    cond: c_op,
                    code: TrapCode::AssertFailed,
                    span,
                });
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Call { callee, args, .. } => {
                self.lower_call(bc, callee, args, expr.id, span)
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => self.lower_method_call(bc, base, method, args, expr.id, span),
            HirExprKind::FieldProject {
                base,
                field_local,
                ..
            } => self.lower_comptime_proj_read(bc, base, *field_local, span),
            HirExprKind::FormatString { parts } => self.lower_format_string(bc, parts, span),
            HirExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
                ..
            } => {
                if *kind == slime_syntax::ast::ReflectKind::Block {
                    self.lower_comptime_block(bc, expr.id, body, span)
                } else {
                    self.lower_comptime_for(bc, *binder, target, *kind, body, span)
                }
            }
            HirExprKind::When {
                cond,
                cond_span,
                then_branch,
                else_branch,
            } => {
                if cond.eval(self.target_ctx_for_file(cond_span.file)) {
                    self.lower_block(bc, then_branch)
                        .unwrap_or(Operand::Const(ConstValue::Unit))
                } else if let Some(eb) = else_branch {
                    self.lower_expr(bc, eb)
                } else {
                    Operand::Const(ConstValue::Unit)
                }
            }
            HirExprKind::Provide { providers, body } => self.lower_provide(bc, providers, body),
            _ => self.unsupported_value(span, "unsupported expression"),
        }
    }
}
