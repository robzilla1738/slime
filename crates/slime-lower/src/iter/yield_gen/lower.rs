use super::*;

pub(crate) fn hir_block_contains_yield(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, else_branch, .. } => {
            hir_expr_contains_yield(init)
                || else_branch.as_deref().is_some_and(hir_block_contains_yield)
        }
        HirStmtKind::Assign { target, value, .. } => {
            hir_expr_contains_yield(target) || hir_expr_contains_yield(value)
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => hir_expr_contains_yield(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(hir_expr_contains_yield)
}

fn hir_expr_contains_yield(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Yield(_) => true,
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } | HirExprKind::ComptimeFor { body: b, .. } => {
            hir_block_contains_yield(b)
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            hir_expr_contains_yield(cond)
                || hir_block_contains_yield(then_branch)
                || else_branch.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            hir_block_contains_yield(then_branch)
                || else_branch.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::While { cond, body, .. } => {
            hir_expr_contains_yield(cond) || hir_block_contains_yield(body)
        }
        HirExprKind::For { iter, body, .. } => {
            hir_expr_contains_yield(iter) || hir_block_contains_yield(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            hir_expr_contains_yield(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(hir_expr_contains_yield)
                        || hir_expr_contains_yield(&a.body)
                })
        }
        HirExprKind::Provide { providers, body } => {
            providers.iter().any(hir_expr_contains_yield) || hir_block_contains_yield(body)
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            hir_expr_contains_yield(lhs) || hir_expr_contains_yield(rhs)
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. } => hir_expr_contains_yield(e),
        HirExprKind::Call { callee, args, .. } => {
            hir_expr_contains_yield(callee) || args.iter().any(|a| hir_expr_contains_yield(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            hir_expr_contains_yield(base) || args.iter().any(|a| hir_expr_contains_yield(&a.value))
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(hir_expr_contains_yield),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| hir_expr_contains_yield(e))
                || rest.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::MapLit(ps) => ps.iter().any(|(k, v)| hir_expr_contains_yield(k) || hir_expr_contains_yield(v)),
        HirExprKind::ArrayRepeat { value, count, .. } => {
            hir_expr_contains_yield(value) || hir_expr_contains_yield(count)
        }
        HirExprKind::Assert { cond, message } => {
            hir_expr_contains_yield(cond) || message.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::Closure { .. }
        | HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::EnumShorthand { .. }
        | HirExprKind::Range { .. }
        | HirExprKind::FormatString { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => false,
    }
}

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn lower_generator_fn_body(
        &mut self,
        hfn: &HirFn,
        fid: FuncId,
        body: &HirBlock,
        mut bc: BodyCtx,
        elem_chk: &Ty,
    ) {
        let span = Self::mir_span(body.span);
        for (i, p) in hfn.params.iter().enumerate() {
            let ml = LocalId(i as u32);
            bc.locals.insert(p.local, ml);
            if matches!(bc.func.locals[i].ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            } else if let Some(pty) = p.ty.as_ref() {
                let chk_ty = slime_check::resolve_hir_type(self.hir, pty);
                if slime_check::ty_contains_secret(self.hir, &chk_ty) {
                    self.module.contains_secrets = true;
                }
                self.mark_secret_local(&mut bc, ml, &chk_ty);
            }
        }
        let elem_ty = self.lower_checked_ty(elem_chk);
        let opt_eid = self.ensure_option_enum(elem_ty.clone());
        let mut stub = Function::new(format!("__yield_stub_{}", fid.0), Type::Unit, span);
        stub.add_param("val", elem_ty.clone(), false, span);
        let sbb = stub.add_block();
        stub.entry_block = sbb;
        stub.block_mut(sbb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let yield_stub = self.module.add_function(stub);
        bc.yield_stub = Some(yield_stub);
        bc.func.ret_ty = Type::Unit;
        let _ = self.lower_block_with_root(&mut bc, body, None, true);
        if !bc.terminated {
            self.emit_all_owned_drops(&mut bc, span);
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
        }
        let yield_defers = std::mem::take(&mut bc.yield_defers);
        let artifacts = split_generator_cfg(&mut self.module, &bc.func, yield_stub, &elem_ty, opt_eid);
        let gen_struct = artifacts.gen_struct;
        let mut init_fn = artifacts.init_fn;
        init_fn.id = fid;
        self.module.functions[fid.index()] = init_fn;
        let next_fid = self.module.add_function(artifacts.next_fn);
        let drop_fid = if yield_defers.is_empty() && artifacts.secret_slots.is_empty() {
            None
        } else {
            let gen_ty = Type::Struct(gen_struct);
            let mut df = Function::new(format!("__gen_drop_{}", fid.0), Type::Unit, span);
            df.is_no_alloc = hfn.attrs.is_no_alloc;
            let self_ml = df.add_param(
                "self",
                Type::Ref { mutable: true, inner: Box::new(gen_ty) },
                true,
                span,
            );
            let entry_bb = df.add_block();
            df.entry_block = entry_bb;
            let done_bb = df.add_block();
            let mut dbc = BodyCtx::empty(df, entry_bb);
            dbc.is_ref_param.insert(self_ml, true);
            let state_op = dbc.value(
                Type::U32,
                Rvalue::Use(Operand::Copy(Place::local(self_ml).deref().field(0))),
                span,
            );
            dbc.emit(Statement::Assign {
                place: Place::local(self_ml).deref().field(0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::MAX))),
                span,
            });
            let mut targets = Vec::new();
            for (bb, defers) in yield_defers {
                if let Some(&(_, sid)) = artifacts.yield_states.iter().find(|(b, _)| *b == bb) {
                    let arm_bb = dbc.func.add_block();
                    dbc.cur_block = arm_bb;
                    dbc.terminated = false;
                    self.emit_cleanup_exprs(&mut dbc, &defers);
                    if !dbc.terminated {
                        dbc.jumps(done_bb);
                    }
                    targets.push((u64::from(sid), arm_bb));
                }
            }
            dbc.func.block_mut(entry_bb).set_term(Terminator::SwitchInt {
                discr: state_op,
                targets,
                otherwise: done_bb,
                span,
            });
            dbc.cur_block = done_bb;
            dbc.terminated = false;
            for slot in &artifacts.secret_slots {
                emit_wipe_secret_slot(
                    &mut dbc.func,
                    done_bb,
                    self_ml,
                    slot,
                    &format!("drop_f{}", slot.field_idx),
                    span,
                );
            }
            dbc.func.block_mut(done_bb).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
            dbc.func.needs = self.helper_needs(&dbc.func);
            Some(self.module.add_function(dbc.func))
        };
        self.t10.generators.insert(hfn.def_id, (gen_struct, next_fid, elem_ty, drop_fid));
    }

    pub(crate) fn try_lower_generator_for(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        iter: &HirExpr,
        binders: &[(bool, HirPattern)],
        body: &HirBlock,
        span: MirSpan,
    ) -> bool {
        let HirExprKind::Call { callee, args, .. } = &iter.kind else { return false };
        let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind else { return false };
        let Some(hfn) = self.hir.fns.get(did).cloned() else { return false };
        let (Some(hbody), Some(ret_hir)) = (hfn.body.as_ref(), hfn.ret.as_ref()) else { return false };
        if !hir_block_contains_yield(hbody) {
            return false;
        }
        let Ty::Iter(elem_chk) = slime_check::resolve_hir_type(self.hir, ret_hir) else {
            return false;
        };
        let Some(fid) = self.lookup_func(did) else { return false };
        if !self.t10.generators.contains_key(did) {
            let mut func = self.module.functions[fid.index()].clone();
            func.is_real_time = hfn.attrs.is_real_time;
            func.is_may_park = hfn.attrs.is_may_park;
            func.is_worker_blocking = hfn.attrs.is_worker_blocking;
            let entry = func.add_block();
            func.entry_block = entry;
            let mut gbc = BodyCtx::empty(func, entry);
            gbc.owned_scopes.push(Vec::new());
            self.lower_generator_fn_body(&hfn, fid, hbody, gbc, &elem_chk);
        }
        let (gen_struct, next_fid, elem_ty, gen_drop_fid) = self.t10.generators[did].clone();
        let param_tys: Vec<Type> = self.module.functions[fid.index()]
            .locals
            .iter()
            .take(self.module.functions[fid.index()].param_count)
            .map(|l| l.ty.clone())
            .collect();
        let call_args = self.lower_function_arguments(bc, &param_tys, args, span);
        let secret_temps = self.collect_secret_arg_temps(bc, &call_args, args);
        let gen_ty = Type::Struct(gen_struct);
        let gen_has_secrets = !self.module.functions[next_fid.index()].secret_locals.is_empty();
        let g_needs_drop = self.module.type_needs_drop(&gen_ty);
        let g_ml = bc.func.add_local("__gen_state".to_owned(), gen_ty, true, span);
        let after_init = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: call_args,
            dst: Some(Place::local(g_ml)),
            next: after_init,
            span,
        });
        bc.cur_block = after_init;
        bc.terminated = false;
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        if gen_has_secrets {
            bc.func.secret_locals.insert(g_ml);
            if let Some((_, drops)) = bc.scope_drop_locals.last_mut() {
                if !drops.contains(&g_ml) {
                    drops.push(g_ml);
                }
            }
        }
        if g_needs_drop {
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.push(g_ml);
            }
        }
        let opt_eid = self.ensure_option_enum(elem_ty.clone());
        let opt_ty = Type::Enum(opt_eid);
        let head_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let step_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.jumps(head_bb);
        bc.cur_block = head_bb;
        bc.terminated = false;
        let g_ref_ml = bc.new_temp(
            Type::Ref { mutable: true, inner: Box::new(Type::Struct(gen_struct)) },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(g_ref_ml),
            rvalue: Rvalue::Borrow { mutable: true, place: Place::local(g_ml) },
            span,
        });
        let opt_op = self.emit_direct_call(bc, next_fid, vec![Operand::Move(Place::local(g_ref_ml))], span);
        let opt_ml = bc.value_local(opt_op, opt_ty, span);
        let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(opt_ml)), span);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
            discr: tag,
            targets: vec![(1u64, body_bb)],
            otherwise: exit_bb,
            span,
        });
        bc.cur_block = body_bb;
        bc.terminated = false;
        let saved_locals = bc.locals.clone();
        let payload_place = Place::local(opt_ml).downcast(1).field(0);
        if binders.len() == 1 {
            self.bind_pattern_mir(bc, payload_place, &elem_ty, &binders[0].1, span);
        } else if let Type::Tuple(ts) = &elem_ty {
            let row = bc.value_local(self.read_place_op(&bc.func, payload_place), elem_ty.clone(), span);
            for (fi, ((_, pat), fty)) in binders.iter().zip(ts.iter()).enumerate() {
                self.bind_pattern_mir(bc, Place::local(row).field(fi as u32), fty, pat, span);
            }
        }
        bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, None));
        let _ = self.lower_block(bc, body);
        bc.loop_stack.pop();
        if !bc.terminated {
            bc.jumps(step_bb);
        }
        bc.locals = saved_locals;
        bc.cur_block = step_bb;
        bc.terminated = false;
        bc.jumps(head_bb);
        bc.cur_block = exit_bb;
        bc.terminated = false;
        if let Some(drop_fid) = gen_drop_fid {
            let g_drop_ref = bc.new_temp(
                Type::Ref { mutable: true, inner: Box::new(Type::Struct(gen_struct)) },
                span,
            );
            bc.emit(Statement::Assign {
                place: Place::local(g_drop_ref),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(g_ml) },
                span,
            });
            let _ = self.emit_direct_call(bc, drop_fid, vec![Operand::Move(Place::local(g_drop_ref))], span);
        }
        if g_needs_drop {
            bc.emit(Statement::Drop { place: Place::local(g_ml), span });
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.retain(|&l| l != g_ml);
            }
        }
        if gen_has_secrets {
            bc.emit(Statement::StorageDead { local: g_ml, span });
        }
        true
    }
}
