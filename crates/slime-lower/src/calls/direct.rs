use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_call(
        &mut self,
        bc: &mut BodyCtx,
        callee: &HirExpr,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        if let HirExprKind::Call {
            callee: inner_callee,
            args: grad_args,
            ..
        } = &callee.kind
        {
            if matches!(
                &inner_callee.kind,
                HirExprKind::Path {
                    res: Resolution::Builtin(BuiltinSym::FnGrad),
                    ..
                }
            ) {
                return self.lower_grad_call(bc, grad_args, args, call_hir_id, span);
            }
        }
        if let Some(callee_ty) = self.check.expr_types.get(&callee.id).cloned() {
            let callee_ty = slime_check::ty::subst_ty(&callee_ty, &self.type_args);
            let (is_view, inner_ty) = match callee_ty {
                Ty::View(inner) | Ty::MutView(inner) => (true, *inner),
                other => (false, other),
            };
            match inner_ty {
                Ty::Closure { kind, params: p_chk, ret: r_chk, .. } if !is_view => {
                    return self.lower_closure_call(
                        bc,
                        callee,
                        t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                        args,
                        span,
                    );
                }
                Ty::Closure { kind, params: p_chk, ret: r_chk, .. } => {
                    let mut place = self.materialize_place(
                        bc,
                        callee,
                        kind == slime_check::ClosureKind::FnMut,
                        span,
                    );
                    if matches!(self.place_ty(&bc.func, &place), Type::Ref { .. }) {
                        place = place.deref();
                    }
                    return self.emit_closure_call(
                        bc,
                        t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                        Ok(place),
                        args,
                        span,
                    );
                }
                Ty::Box(boxed) => {
                    if let Ty::Closure { kind, params: p_chk, ret: r_chk, .. } = *boxed {
                        let consumes = kind == slime_check::ClosureKind::FnOnce;
                        let mutable = kind == slime_check::ClosureKind::FnMut || consumes;
                        let mut box_place = self.materialize_place(bc, callee, mutable, span);
                        if matches!(self.place_ty(&bc.func, &box_place), Type::Ref { .. }) {
                            box_place = box_place.deref();
                        }
                        if consumes {
                            // Move the Box into a mutable temp and pop the FnOnce fat pointer
                            // out before calling so FatPtrCall drops its env once and we free
                            // only the empty buffer shell (matching `Box.into_inner`, with
                            // `owned_tmp` freed immediately so nothing leaks).
                            let box_ty = self.place_ty(&bc.func, &box_place);
                            let Type::Table(etid) = box_ty else {
                                return self.unsupported_value(span, "expected boxed FnOnce storage");
                            };
                            let owned_tmp = bc.new_temp(box_ty.clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(owned_tmp),
                                rvalue: Rvalue::Use(Operand::Move(box_place)),
                                span,
                            });
                            t10::mark_moved_expr(bc, callee);
                            let owned_box = Place::local(owned_tmp);
                            let inner_ty = self.module.table_types[etid.index()].elem_ty.clone();
                            let (_, tid) = self.buffer_for_elem(inner_ty.clone());
                            let handle = bc.value(
                                Type::Handle(tid),
                                Rvalue::TableHandleAt {
                                    table: owned_box.clone(),
                                    dense_index: Operand::Const(ConstValue::U32(0)),
                                },
                                span,
                            );
                            let out = bc.new_temp(inner_ty, span);
                            bc.emit(Statement::TableTake {
                                table: owned_box.clone(),
                                handle,
                                swap: true,
                                dst: Place::local(out),
                                span,
                            });
                            let res = self.emit_closure_call(
                                bc,
                                t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                                Err(Operand::Move(Place::local(out))),
                                args,
                                span,
                            );
                            self.emit_t10_drop_place(bc, owned_box, &box_ty, span);
                            return res;
                        }
                        let view = self.buffer_view(bc, box_place, mutable, span);
                        let idx0 = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                        return self.emit_closure_call(
                            bc,
                            t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                            Ok(Place::local(view).index(idx0)),
                            args,
                            span,
                        );
                    }
                }
                _ => {}
            }
        }
        if let HirExprKind::Path { res: Resolution::Local(id), .. } = &callee.kind {
            if let Some(alias) = bc.template_aliases.get(id).copied() {
                let function = &self.hir.fns[&alias.definition];
                let type_args = self.specialization_args(function, alias.reference, None);
                return self.lower_known_call_instance(bc, function, args, call_hir_id, type_args, span);
            }
            if let Some((fid, captures)) = bc.callbacks.get(id).cloned() {
                return self.lower_callback_call(bc, fid, captures, args, span);
            }
        }
        if !matches!(callee.kind, HirExprKind::Path { res: Resolution::Def(_) | Resolution::Builtin(_), .. }) {
            if let Some(Ty::Fn { needs, .. }) = self.check.expr_types.get(&callee.id) {
                let clock = bc.fixed_clock.filter(|_| needs.iter().any(|cap| cap == "Clock"));
                let target = self.lower_expr(bc, callee);
                return self.lower_indirect_call(bc, target, clock, args, span);
            }
        }
        if let HirExprKind::Path {
            res: Resolution::Builtin(sym),
            ..
        } = &callee.kind
        {
            if matches!(sym, BuiltinSym::FnSwap | BuiltinSym::FnReplace) {
                let [first, second] = args else {
                    return self.unsupported_value(span, "expected two arguments");
                };
                let Some(left) = self.place_for_access(bc, &first.value, true) else {
                    return self.unsupported_value(span, "expected mutable storage");
                };
                if *sym == BuiltinSym::FnReplace {
                    // Evaluate the new owner before touching the destination.
                    // A trapping RHS leaves the old value initialized.
                    let value = self.lower_expr(bc, &second.value);
                    let tmp = bc.new_temp(self.place_ty(&bc.func, &left), span);
                    let slot = Place::local(tmp);
                    bc.emit(Statement::Assign {
                        place: slot.clone(), rvalue: Rvalue::Use(value), span,
                    });
                    bc.emit(Statement::Swap { a: left, b: slot.clone(), span });
                    return self.read_place_op(&bc.func, slot);
                }
                let Some(right) = self.place_for_access(bc, &second.value, true) else {
                    return self.unsupported_value(span, "expected mutable storage");
                };
                bc.emit(Statement::Swap { a: left, b: right, span });
                return Operand::Const(ConstValue::Unit);
            }
            if matches!(sym,
                BuiltinSym::FnEmbed | BuiltinSym::FnSqlCheck | BuiltinSym::FnTasks | BuiltinSym::FnRace | BuiltinSym::FnSelect | BuiltinSym::FnParFor | BuiltinSym::FnSpawn
            ) {
                return match sym {
                    BuiltinSym::FnEmbed => self.lower_embed_call(bc, args, span),
                    BuiltinSym::FnSqlCheck => self.lower_sql_check_call(bc, args, span),
                    BuiltinSym::FnTasks => {
                        if let Some(a0) = args.first() {
                            if let HirExprKind::Block(b) = &a0.value.kind {
                                return self.lower_tasks_scope(bc, b, &args[1..], span);
                            }
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    BuiltinSym::FnRace => {
                        if let Some(a0) = args.first() {
                            if let HirExprKind::Block(b) = &a0.value.kind {
                                return self.lower_race_expr(bc, b, &args[1..], call_hir_id, span);
                            }
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    BuiltinSym::FnSelect => {
                        return self.lower_select_expr(bc, args, call_hir_id, span);
                    }
                    BuiltinSym::FnSpawn => {
                        if let (Some(scope_ml), Some(a0)) = (bc.active_task_scope, args.first()) {
                            let body = match &a0.value.kind {
                                HirExprKind::Closure { body, .. } => body.as_ref(),
                                _ => &a0.value,
                            };
                            self.lower_dynamic_spawn(bc, scope_ml, body, span);
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    BuiltinSym::FnParFor => {
                        if let Some(a0) = args.first() {
                            return self.lower_par_for(bc, &a0.value, call_hir_id, span);
                        }
                        Operand::Const(ConstValue::Unit)
                    }
                    _ => Operand::Const(ConstValue::Unit),
                };
            }
            if unary_float_op(*sym).is_some() || matches!(sym,
                BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp | BuiltinSym::FnLerp
                | BuiltinSym::FnFract | BuiltinSym::FnDivRn | BuiltinSym::FnPow | BuiltinSym::FnExp2
                | BuiltinSym::FnAtan | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot
                | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnSign
                | BuiltinSym::FnSmoothstep | BuiltinSym::FnStep)
            {
                let Some((first, rest)) = args.split_first() else {
                    return self.unsupported_value(span, "expected math operand");
                };
                return self.lower_math(bc, *sym, &first.value, rest, span);
            }
            match sym {
                BuiltinSym::FnRefract => {
                    let [a0, a1, a2] = args else {
                        return self.unsupported_value(span, "refract expects 3 arguments");
                    };
                    let incident = self.lower_expr(bc, &a0.value);
                    let normal = self.lower_expr(bc, &a1.value);
                    let eta = self.lower_expr(bc, &a2.value);
                    let ty = self.operand_ty(&bc.func, &incident);
                    let dot = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::VecDot, lhs: normal.clone(), rhs: incident.clone(),
                    }, span);
                    let dot_sq = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: dot.clone(), rhs: dot.clone() }, span);
                    let one_minus = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: dot_sq }, span);
                    let eta_sq = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta.clone(), rhs: eta.clone() }, span);
                    let eta_term = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta_sq, rhs: one_minus }, span);
                    let k = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::FSub,
                        lhs: Operand::Const(ConstValue::F32(1.0)),
                        rhs: eta_term,
                    }, span);
                    let tir = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: k.clone(), rhs: Operand::Const(ConstValue::F32(0.0)) }, span);
                    return bc.select_operand(
                        ty.clone(),
                        tir,
                        span,
                        |bc| vectors::splat(bc, Operand::Const(ConstValue::F32(0.0)), &ty, span),
                        |bc| {
                            let sqrt_k = bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: k.clone() }, span);
                            let eta_dot = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FMul, lhs: eta.clone(), rhs: dot.clone() }, span);
                            let scale = bc.value(Type::F32, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: eta_dot, rhs: sqrt_k }, span);
                            let term1 = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecScale, lhs: incident.clone(), rhs: eta.clone() }, span);
                            let term2 = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecScale, lhs: normal.clone(), rhs: scale }, span);
                            bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::VecSub, lhs: term1, rhs: term2 }, span)
                        },
                    );
                }
                BuiltinSym::FnReflect => {
                    let [a0, a1] = args else {
                        return self.unsupported_value(span, "reflect expects 2 arguments");
                    };
                    let incident = self.lower_expr(bc, &a0.value);
                    let normal = self.lower_expr(bc, &a1.value);
                    let ty = self.operand_ty(&bc.func, &incident);
                    let dot = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::VecDot, lhs: normal.clone(), rhs: incident.clone(),
                    }, span);
                    let scale = bc.value(Type::F32, Rvalue::BinaryOp {
                        op: BinOp::FAdd, lhs: dot.clone(), rhs: dot,
                    }, span);
                    let offset = bc.value(ty.clone(), Rvalue::BinaryOp {
                        op: BinOp::VecScale, lhs: normal, rhs: scale,
                    }, span);
                    return bc.value(ty, Rvalue::BinaryOp {
                        op: BinOp::VecSub, lhs: incident, rhs: offset,
                    }, span);
                }
                BuiltinSym::FnNormalize => {
                    let [a0] = args else {
                        return self.unsupported_value(span, "normalize expects 1 argument");
                    };
                    let operand = self.lower_expr(bc, &a0.value);
                    let ty = self.operand_ty(&bc.func, &operand);
                    return bc.value(ty, Rvalue::UnaryOp { op: UnOp::VecNormalize, operand }, span);
                }
                BuiltinSym::FnLength => {
                    let [a0] = args else {
                        return self.unsupported_value(span, "length expects 1 argument");
                    };
                    let operand = self.lower_expr(bc, &a0.value);
                    return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand }, span);
                }
                BuiltinSym::FnDistance => {
                    let [a0, a1] = args else {
                        return self.unsupported_value(span, "distance expects 2 arguments");
                    };
                    let a = self.lower_expr(bc, &a0.value);
                    let b = self.lower_expr(bc, &a1.value);
                    let ty = self.operand_ty(&bc.func, &a);
                    let diff = bc.value(ty, Rvalue::BinaryOp { op: BinOp::VecSub, lhs: b, rhs: a }, span);
                    return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand: diff }, span);
                }
                BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u
                | BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u
                | BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => {
                    let ty = self.lower_checked_ty(&Ty::from_builtin(*sym, vec![]).expect("vector type"));
                    return self.construct_vector(bc, ty, args, span);
                }
                BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err => {
                    let (eid, variant) = match self.check.expr_types.get(&call_hir_id).cloned() {
                        Some(Ty::Option(inner)) if *sym == BuiltinSym::Some => {
                            let ty = self.lower_checked_ty(&inner);
                            (self.ensure_option_enum(ty), 1)
                        }
                        Some(Ty::Result(ok, err)) if *sym != BuiltinSym::Some => {
                            let ok = self.lower_checked_ty(&ok);
                            let err = self.lower_checked_ty(&err);
                            (self.ensure_result_enum(ok, err), u32::from(*sym == BuiltinSym::Err))
                        }
                        _ => return self.unsupported_value(span, "missing option or result type"),
                    };
                    return self.lower_enum_payload(bc, eid, variant, args, span);
                }
                BuiltinSym::FnDot => {
                    let [a0, a1] = args else {
                        return self.unsupported_value(span, "dot expects 2 arguments");
                    };
                    let a = self.lower_expr(bc, &a0.value);
                    let b = self.lower_expr(bc, &a1.value);
                    let tmp = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnCross => {
                    let [a0, a1] = args else {
                        return self.unsupported_value(span, "cross expects 2 arguments");
                    };
                    let a = self.lower_expr(bc, &a0.value);
                    let b = self.lower_expr(bc, &a1.value);
                    let tmp = bc.new_temp(Type::Vec3, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecCross, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnBufferCopies => {
                    let fid = self.get_or_add_conc_stub(
                        "__buffer_copies".into(), Vec::new(), Type::U64,
                        slime_mir::MirIntrinsic::BufferCopies, span,
                    );
                    return self.emit_direct_call(bc, fid, Vec::new(), span);
                }
                BuiltinSym::FnVmSteps => {
                    let fid = self.get_or_add_conc_stub(
                        "__vm_steps".into(), Vec::new(), Type::U64,
                        slime_mir::MirIntrinsic::VmSteps, span,
                    );
                    return self.emit_direct_call(bc, fid, Vec::new(), span);
                }
                BuiltinSym::FnHeapBytes => {
                    let fid = self.get_or_add_conc_stub(
                        "__heap_bytes".into(), Vec::new(), Type::U64,
                        slime_mir::MirIntrinsic::HeapBytes, span,
                    );
                    return self.emit_direct_call(bc, fid, Vec::new(), span);
                }
                BuiltinSym::FnHeapAllocs => {
                    let fid = self.get_or_add_conc_stub(
                        "__heap_allocs".into(), Vec::new(), Type::U64,
                        slime_mir::MirIntrinsic::HeapAllocs, span,
                    );
                    return self.emit_direct_call(bc, fid, Vec::new(), span);
                }
                BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                    let newline = *sym == BuiltinSym::FnPrintln;
                    return self.lower_print_or_println(bc, args, newline, span);
                }
                BuiltinSym::FnForks => {
                    return self.lower_forks_call(bc, call_hir_id, args, span);
                }
                BuiltinSym::FnDbg => {
                    return self.lower_dbg(bc, args, span);
                }
                BuiltinSym::FnFmtInto => {
                    return self.lower_fmt_into(bc, args, span);
                }
                BuiltinSym::FnSimulate => {
                    let (Some(init_arg), Some(tape_arg)) = (args.first(), args.get(1)) else {
                        return self.unsupported_value(span, "simulate expects at least 2 arguments");
                    };
                    let init_op = self.lower_expr(bc, &init_arg.value);
                    let tape_op = self.lower_expr(bc, &tape_arg.value);
                    let ticks_raw = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("ticks"))
                        .or_else(|| args.get(2))
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(0)));
                    let ticks_op = if self.operand_ty(&bc.func, &ticks_raw) == Type::I32 {
                        emit_cast(bc, CastKind::I32ToU32Wrap, ticks_raw, Type::U32, span)
                    } else {
                        ticks_raw
                    };
                    let mut cargs = vec![init_op, tape_op, ticks_op];
                    if let Some(params_arg) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("params"))
                        .or_else(|| args.get(3))
                    {
                        cargs.push(self.lower_expr(bc, &params_arg.value));
                    }
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "simulate".to_owned(),
                        args: cargs,
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                _ => {}
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &callee.kind
        {
            let active_did = self.resolve_active_def(*did);
            if let Some(hfn) = self.hir.fns.get(&active_did) {
                if self.hir.def(active_did).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                    if let Some(val) = self.lower_extern_call(bc, active_did, hfn, args, call_hir_id, span) {
                        return val;
                    }
                }
                if self.lookup_func(&active_did).is_some() || (callbacks::is_template(hfn) && hfn.body.is_some()) {
                    return self.lower_known_call(bc, hfn, args, call_hir_id, span);
                }
            }
        }
        self.unsupported_value(span, "unsupported function call")
    }

    pub(crate) fn lower_indirect_call(
        &mut self,
        bc: &mut BodyCtx,
        target: Operand,
        clock: Option<LocalId>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let ty = self.operand_ty(&bc.func, &target);
        let Type::Func(sig_id) = ty else {
            return self.unsupported_value(span, "expected a function pointer");
        };
        // Select the callee before an argument can reassign it.
        let callee = if clock.is_some() {
            self.dynamic_clock = true;
            Operand::copy_local(fixed_clock::call_target(bc, target, ty, span))
        } else if matches!(&target, Operand::Copy(p) if p.is_plain_local() && !bc.func.locals[p.local.index()].mutable) {
            target
        } else {
            self.freeze_call_operand(bc, target, span)
        };
        let sig = self.module.func_sigs[sig_id.index()].clone();
        let mut values = self.lower_function_arguments(bc, &sig.params, args, span);
        let secret_temps = self.collect_secret_arg_temps(bc, &values, args);
        values.extend(clock.map(Operand::copy_local));
        let dst = (sig.ret != Type::Unit).then(|| bc.new_temp(sig.ret, span));
        self.record_call_cleanup(bc, span);
        let next = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee,
            args: values,
            dst: dst.map(Place::local),
            next,
            span,
        });
        bc.cur_block = next;
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        dst.map(|id| self.read_place_op(&bc.func, Place::local(id)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(crate) fn lower_function_arguments(
        &mut self,
        bc: &mut BodyCtx,
        params: &[Type],
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Vec<Operand> {
        let mut window_views = HashMap::new();
        self.collect_window_mutability(
            bc,
            args,
            |i, a| callbacks::argument_mode(a.mode, params.get(i)) == ParamMode::Mut,
            &mut window_views,
        );
        let mut values = Vec::with_capacity(args.len());
        let mut pending_borrows = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let expected = params.get(i);
            let mode = callbacks::argument_mode(a.mode, expected);
            if !self.is_pure_deferred_call_arg(a, mode) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
            }
            let (_, op, _) = self.lower_call_operand(
                bc,
                &a.value,
                mode,
                expected,
                None,
                &mut window_views,
                Some(&mut pending_borrows),
                None,
                span,
            );
            values.push(op);
        }
        for stmt in pending_borrows {
            bc.emit(stmt);
        }
        values
    }

    pub(crate) fn lower_callback_call(
        &mut self,
        bc: &mut BodyCtx,
        mut fid: FuncId,
        mut captures: Vec<Operand>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        if let Some(clock) = bc.fixed_clock {
            let callback = &self.module.functions[fid.index()];
            if fixed_clock::has_clock_param(callback) {
                let Some(delta) = captures.last_mut() else {
                    return self.unsupported_value(span, "missing fixed Clock argument on callback");
                };
                *delta = Operand::copy_local(clock);
            } else if callback.needs.contains("Clock") {
                let Some(specialized) = self.rebind_clock_callback(fid) else {
                    return self.unsupported_value(span, "Clock.Fixed requires a statically known Clock callback");
                };
                fid = specialized;
                captures.push(Operand::copy_local(clock));
            }
        }
        let params: Vec<_> = self.module.functions[fid.index()].param_locals()
            .iter().take(args.len()).map(|p| p.ty.clone()).collect();
        let mut values = self.lower_function_arguments(bc, &params, args, span);
        let secret_temps = self.collect_secret_arg_temps(bc, &values, args);
        // Keep callback capture slots distinct from explicit argument slots.
        values.extend(self.reborrow_callback_extras(bc, captures, span));
        let out = self.emit_direct_call(bc, fid, values, span);
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        out
    }

    pub(crate) fn is_pure_place_read(expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::Path { .. } => true,
            HirExprKind::Field { base, .. } => Self::is_pure_place_read(base),
            HirExprKind::Index { base, index } => {
                Self::is_pure_place_read(base)
                    && (matches!(index.kind, HirExprKind::Literal(_))
                        || Self::is_pure_place_read(index))
            }
            _ => false,
        }
    }

    // Compute value arguments before activating pending exclusive loans.
    // A user call, including an overloaded operator, can have effects and
    // must remain a boundary even when its result is scalar.
    fn pure_call_value(&self, expr: &HirExpr) -> bool {
        if self.check.call_trait_ids.contains_key(&expr.id)
            || !matches!(self.effective_expr_ty(expr),
                Some(Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Mat(_)))
        {
            return false;
        }
        match &expr.kind {
            HirExprKind::Literal(_) => true,
            HirExprKind::Unary { expr, .. } => self.pure_call_value(expr),
            HirExprKind::Binary { lhs, rhs, .. } => self.pure_call_value(lhs) && self.pure_call_value(rhs),
            HirExprKind::MethodCall { base, method, args, .. } => {
                args.is_empty()
                    && matches!(method.as_str(),
                        "to_u8" | "to_u16" | "to_u32" | "to_u64" | "to_usize"
                        | "to_i8" | "to_i16" | "to_i32" | "to_i64" | "to_isize"
                        | "to_f32" | "to_f64")
                    && matches!(self.effective_expr_ty(base), Some(Ty::Int(_) | Ty::Float(_) | Ty::Bool))
                    && self.pure_call_value(base)
            }
            _ => Self::is_pure_place_read(expr),
        }
    }

    pub(crate) fn is_pure_deferred_call_arg(&self, arg: &HirCallArg, mode: ParamMode) -> bool {
        if mode == ParamMode::Mut {
            Self::is_pure_place_read(&arg.value)
        } else {
            self.pure_call_value(&arg.value)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lower_call_operand(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        param_mode: ParamMode,
        expected_pty: Option<&Type>,
        hir_ty: Option<&HirType>,
        window_views: &mut HashMap<Place, (bool, Option<LocalId>)>,
        pending_borrows: Option<&mut Vec<Statement>>,
        temp_closure_drops: Option<&mut Vec<(LocalId, StructId)>>,
        span: MirSpan,
    ) -> (Type, Operand, bool) {
        if let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind {
            if method == "project" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_) | Ty::ColumnsView { .. })) {
                let mutable = param_mode == ParamMode::Mut;
                let op = self.lower_columns_project(bc, base, args, mutable, span);
                let ty = self.operand_ty(&bc.func, &op);
                return (ty, op, false);
            }
        }
        if let Some(Type::Ref { mutable, inner }) = expected_pty {
            if let Type::Struct(sid) = inner.as_ref() {
                if let Some((slot_params, slot_ret)) = self.closure_sig_for_struct(*sid) {
                    let expr_chk = self
                        .check
                        .expr_types
                        .get(&expr.id)
                        .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                    let is_stored_closure = !matches!(expr.kind, HirExprKind::Closure { .. })
                        && matches!(expr_chk, Some(Ty::Closure { .. } | Ty::View(_) | Ty::MutView(_)));
                    if !is_stored_closure {
                        let fat_opt = match &expr.kind {
                            HirExprKind::Closure { params, body, .. } => {
                                let (kind, p_chk, r_chk) = match expr_chk {
                                    Some(Ty::Closure { kind, params, ret, .. }) => (kind, params, *ret),
                                    Some(Ty::Fn { params, ret, .. }) => {
                                        let kind = if *mutable {
                                            slime_check::ClosureKind::FnMut
                                        } else {
                                            slime_check::ClosureKind::Fn
                                        };
                                        (kind, params, *ret)
                                    }
                                    _ => return (
                                        Type::Ref { mutable: *mutable, inner: Box::new(Type::Struct(*sid)) },
                                        self.unsupported_value(span, "expected a closure expression"),
                                        false,
                                    ),
                                };
                                Some(self.lower_closure_value_inner(
                                    bc,
                                    params,
                                    body,
                                    t10::ClosureSig { kind, params: &p_chk, ret: &r_chk },
                                    true,
                                    span,
                                ))
                            }
                            HirExprKind::Path { res: Resolution::Local(hl), .. } => {
                                if let Some((cb_fid, extra_args)) = bc.callbacks.get(hl).cloned() {
                                    Some(self.wrap_callback_as_closure(
                                        bc,
                                        cb_fid,
                                        extra_args,
                                        slot_params,
                                        slot_ret,
                                        *mutable,
                                        true,
                                        span,
                                    ))
                                } else if let Some(&ml) = bc.locals.get(hl) {
                                    if matches!(self.place_ty(&bc.func, &Place::local(ml)), Type::Func(_)) {
                                        let fn_op = self.read_place_op(&bc.func, Place::local(ml));
                                        Some(self.wrap_func_value_as_closure(
                                            bc, fn_op, slot_params, slot_ret, span,
                                        ))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                            HirExprKind::Path { res: Resolution::Def(did), .. }
                                if matches!(expr_chk, Some(Ty::Fn { .. })) =>
                            {
                                self.named_function_value(expr, *did).map(|cb_fid| {
                                    self.wrap_callback_as_closure(
                                        bc, cb_fid, Vec::new(), slot_params, slot_ret, false, true, span,
                                    )
                                })
                            }
                            _ => None,
                        };
                        if let Some(fat_op) = fat_opt {
                            let tmp = bc.new_temp(Type::Struct(*sid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(fat_op),
                                span,
                            });
                            if let Some(drops) = temp_closure_drops {
                                drops.push((tmp, *sid));
                            } else {
                                t10::track_owned_local(&self.module, bc, tmp);
                            }
                            let ref_ty = Type::Ref {
                                mutable: *mutable,
                                inner: Box::new(Type::Struct(*sid)),
                            };
                            let ref_op = bc.new_temp(ref_ty.clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_op),
                                rvalue: Rvalue::Borrow {
                                    mutable: *mutable,
                                    place: Place::local(tmp),
                                },
                                span,
                            });
                            let op = if *mutable {
                                Operand::Move(Place::local(ref_op))
                            } else {
                                Operand::Copy(Place::local(ref_op))
                            };
                            return (ref_ty, op, false);
                        }
                    }
                }
                if let Some(def) = self.module.fat_ptr_structs.get(sid).cloned() {
                    let expr_mir_ty = self
                        .check
                        .expr_types
                        .get(&expr.id)
                        .map(|t| self.lower_checked_ty(&slime_check::ty::subst_ty(t, &self.type_args)));
                    if expr_mir_ty.as_ref() != Some(inner.as_ref()) {
                        let tid_opt = match self.check.expr_types.get(&expr.id) {
                            Some(Ty::DynTrait(tid) | Ty::BoxDyn(tid)) => Some(*tid),
                            _ => self
                                .t10
                                .fat_structs
                                .iter()
                                .find(|((_, owned), s)| **s == *sid && *owned == def.owned)
                                .map(|((tid, _), _)| *tid),
                        };
                        if let Some(tid) = tid_opt {
                            let fat_op = self.lower_dyn_coerce(bc, expr, tid, def.owned, span);
                            let tmp = bc.new_temp(Type::Struct(*sid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(fat_op),
                                span,
                            });
                            let ref_ty = Type::Ref {
                                mutable: *mutable,
                                inner: Box::new(Type::Struct(*sid)),
                            };
                            let ref_op = bc.new_temp(ref_ty.clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_op),
                                rvalue: Rvalue::Borrow {
                                    mutable: *mutable,
                                    place: Place::local(tmp),
                                },
                                span,
                            });
                            let op = if *mutable {
                                Operand::Move(Place::local(ref_op))
                            } else {
                                Operand::Copy(Place::local(ref_op))
                            };
                            return (ref_ty, op, false);
                        }
                    }
                }
            }
        }
        if let Some(Ty::Box(inner_chk)) = self
            .check
            .expr_types
            .get(&expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            let inner_ty = self.lower_checked_ty(&inner_chk);
            let hir_is_box = matches!(
                hir_ty.map(|t| &t.kind),
                Some(HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::Box), .. })
            );
            let expected_is_inner = !hir_is_box
                && expected_pty.is_some_and(|t| match t {
                    Type::Ref { inner, .. } => inner.as_ref() == &inner_ty,
                    other => other == &inner_ty,
                });
            let expected_is_box = hir_is_box
                || (!expected_is_inner
                    && expected_pty.is_some_and(|t| match t {
                        Type::Table(_) => true,
                        Type::Ref { inner, .. } => matches!(inner.as_ref(), Type::Table(_)),
                        _ => false,
                    }));
            if expected_is_inner || (!expected_is_box && param_mode != ParamMode::Take) {
                let mutable = param_mode == ParamMode::Mut;
                let box_place = self.materialize_place(bc, expr, mutable, span);
                let view = self.buffer_view(bc, box_place, mutable, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let want_ref = matches!(expected_pty, Some(Type::Ref { .. }))
                    || !self.module.is_type_copy(&inner_ty);
                if want_ref {
                    let ref_ty = Type::Ref { mutable, inner: Box::new(inner_ty) };
                    let rtmp = bc.new_temp(ref_ty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(rtmp),
                        rvalue: Rvalue::Borrow { mutable, place: elem_place },
                        span,
                    });
                    return (ref_ty, Operand::Move(Place::local(rtmp)), false);
                }
                let op = self.read_place_op(&bc.func, elem_place);
                return (inner_ty, op, false);
            }
        }
        let slice_param = match expected_pty {
            Some(Type::Ref { inner, .. }) => inner.is_slice(),
            Some(ty) => ty.is_slice(),
            None => matches!(hir_ty.map(|t| &t.kind), Some(HirTypeKind::Slice(_))),
        };
        if slice_param
            && matches!(
                self.check.expr_types.get(&expr.id),
                Some(Ty::VecList(_) | Ty::String)
            )
        {
            let mutable = param_mode == ParamMode::Mut;
            let place = self.as_view(bc, expr, mutable, span);
            let ty = self.place_ty(&bc.func, &place);
            if mutable && matches!(expected_pty, None | Some(Type::Ref { .. })) {
                let ref_ty = Type::Ref {
                    mutable,
                    inner: Box::new(ty),
                };
                let tmp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Borrow { mutable, place },
                    span,
                });
                return (ref_ty, Operand::move_local(tmp), false);
            }
            let value = if mutable {
                Operand::Move(place)
            } else {
                bc.value(ty.clone(), Rvalue::Use(Operand::Copy(place)), span)
            };
            return (ty, value, false);
        }
        let borrow = match expected_pty {
            Some(Type::Ref { mutable, .. }) => Some(*mutable),
            None if param_mode == ParamMode::Mut => Some(true),
            // A specialization has no registered signature yet. Preserve
            // ordinary read-mode ownership for collections and records,
            // and reborrow slice parameters backed by arrays.
            None if param_mode == ParamMode::Read
                && (slice_param
                    || self.effective_expr_ty(expr).is_some_and(|ty| {
                        ty.read_by_reference(self.hir)
                            || (matches!(ty, Ty::Named(..) | Ty::Option(_) | Ty::Array(..)) && !ty.is_copy(self.hir))
                    })) =>
            {
                Some(false)
            }
            _ => None,
        };
        let window = self.range_argument(bc, expr, param_mode == ParamMode::Mut, window_views);
        if matches!(expected_pty, Some(Type::Slice { mutable: true, .. }))
            && param_mode == ParamMode::Mut
        {
            let place = window.clone().unwrap_or_else(|| self.materialize_place(bc, expr, true, span));
            let (base, source) = self.storage_place(&bc.func, place);
            if matches!(source, Type::Array(..) | Type::Slice { mutable: true, .. }) {
                let op = self.full_slice(bc, base, &source, true, span);
                let ty = self.operand_ty(&bc.func, &op);
                return (ty, op, false);
            }
        }
        if let Some(mutable) = borrow {
            if let Some(Type::Ref { inner: exp_inner, .. }) = expected_pty {
                if matches!(self.effective_expr_ty(expr), Some(Ty::View(_) | Ty::MutView(_))) {
                    let op = self.lower_expr(bc, expr);
                    if let Type::Ref { mutable: src_mut, inner: src_inner } =
                        self.operand_ty(&bc.func, &op)
                    {
                        if src_inner == *exp_inner {
                            if mutable == src_mut {
                                return (Type::Ref { mutable, inner: src_inner }, op, false);
                            }
                            if src_mut && !mutable {
                                let tmp = bc.new_temp(
                                    Type::Ref { mutable: true, inner: src_inner.clone() },
                                    span,
                                );
                                bc.emit(Statement::Assign {
                                    place: Place::local(tmp),
                                    rvalue: Rvalue::Use(op),
                                    span,
                                });
                                let ref_ty = Type::Ref { mutable: false, inner: src_inner };
                                let out = bc.value(
                                    ref_ty.clone(),
                                    Rvalue::Borrow {
                                        mutable: false,
                                        place: Place::local(tmp).deref(),
                                    },
                                    span,
                                );
                                return (ref_ty, out, false);
                            }
                        }
                    }
                }
            }
            let is_window = window.is_some();
            let place = window.unwrap_or_else(|| self.materialize_place(bc, expr, mutable, span));
            let inner = self.place_ty(&bc.func, &place);
            // Defer non-window mutable loans across pure scalar projections
            // (put(mut data, data[1])). A slice and its header borrow must
            // become active together, after those projections are evaluated.
            let mut pending = pending_borrows.filter(|_| mutable && !is_window);
            let mut activate = |bc: &mut BodyCtx, stmt| match &mut pending {
                Some(stmts) => stmts.push(stmt),
                None => bc.emit(stmt),
            };
            let mut needs_slice_spec = false;
            let (place, inner) = match (&inner, expected_pty) {
                (Type::Array(_, n), Some(Type::Ref { inner: slice, .. })) if slice.is_slice() => {
                    // A callback has a fixed signature. Only named functions
                    // can specialize on the original array length.
                    if hir_ty.is_some() {
                        needs_slice_spec = true;
                        (place, inner)
                    } else {
                        let view = bc.new_temp((**slice).clone(), span);
                        if let Some(bits) = bc.func.place_narrow_shape(&self.module, &place).and_then(|s| s.as_bits()) {
                            bc.func.narrow_views.insert(view, bits);
                        }
                        activate(bc, Statement::Assign {
                            place: Place::local(view),
                            rvalue: Rvalue::Subslice {
                                place,
                                start: Operand::Const(ConstValue::U64(0)),
                                end: Operand::Const(ConstValue::U64((*n).into())),
                                mutable,
                            },
                            span,
                        });
                        (Place::local(view), (**slice).clone())
                    }
                }
                _ => (place, inner),
            };
            let ref_ty = Type::Ref {
                mutable,
                inner: Box::new(inner),
            };
            let ref_tmp = bc.new_temp(ref_ty.clone(), span);
            activate(bc, Statement::Assign {
                place: Place::local(ref_tmp),
                rvalue: Rvalue::Borrow { mutable, place },
                span,
            });
            return (ref_ty, Operand::Move(Place::local(ref_tmp)), needs_slice_spec);
        }
        let is_window = window.is_some();
        let arg_op = match (window, expected_pty) {
            (Some(w), _) => Operand::Copy(w),
            (None, Some(exp)) => self.lower_expr_coerced(bc, expr, exp, span),
            (None, None) => self.lower_expr(bc, expr),
        };
        let arg_ty = self.operand_ty(&bc.func, &arg_op);
        if matches!(expected_pty, Some(Type::Slice { mutable: false, .. })) {
            if let (Type::Slice { mutable: true, .. }, Operand::Move(place)) = (&arg_ty, &arg_op) {
                // Only lend the header for this call. Moving a mutable
                // slice would invalidate subsequent uses by its owner.
                let ty = Type::Ref {
                    mutable: false,
                    inner: Box::new(arg_ty),
                };
                let shared = bc.value(
                    ty.clone(),
                    Rvalue::Borrow {
                        mutable: false,
                        place: place.clone(),
                    },
                    span,
                );
                return (ty, shared, true);
            }
            let needs_slice_spec = matches!(arg_ty, Type::Array(_, _));
            let arg_op = if is_window {
                arg_op
            } else {
                self.freeze_call_operand(bc, arg_op, span)
            };
            return (arg_ty, arg_op, needs_slice_spec);
        }
        // Capture every by-value place now, including plain locals.
        // A later argument may mutate its source before the call.
        let is_conc_arg = matches!(
            self.check.expr_types.get(&expr.id),
            Some(Ty::AtomicU64 | Ty::AtomicBool | Ty::Chan(_) | Ty::Lock(_))
        );
        if param_mode == ParamMode::Take && (t10::t10_owned_contains(&self.module, &arg_ty) || is_conc_arg) {
            t10::mark_moved_expr(bc, expr);
        }
        let arg_op = if is_window {
            arg_op
        } else {
            self.freeze_call_operand(bc, arg_op, span)
        };
        (arg_ty, arg_op, false)
    }

    pub(crate) fn lower_known_call(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        self.lower_known_call_with_recv(bc, hfn, args, call_hir_id, None, span)
    }

    pub(crate) fn lower_known_call_with_recv(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        recv_type_args: Option<&[Ty]>,
        span: MirSpan,
    ) -> Operand {
        let type_args = self.specialization_args(hfn, call_hir_id, recv_type_args);
        self.lower_known_call_instance(bc, hfn, args, call_hir_id, type_args, span)
    }

    pub(crate) fn lower_known_call_instance(
        &mut self,
        bc: &mut BodyCtx,
        hfn: &HirFn,
        args: &[HirCallArg],
        call_hir_id: HirId,
        mut callee_type_args: Vec<Ty>,
        span: MirSpan,
    ) -> Operand {
        let fid = self.lookup_func(&hfn.def_id);
        let mut call_args = Vec::new();
        let mut window_views = HashMap::new();
        let mut needs_slice_spec = false;
        let mut spec_param_tys = Vec::new();
        let mut callbacks = Vec::new();
        let mut slots = Vec::with_capacity(args.len());
        let mut next_positional = 0;
        for a in args {
            let i = if let Some(label) = &a.label {
                hfn.params.iter().position(|p| p.name == *label)
            } else {
                let i = next_positional;
                next_positional += 1;
                Some(i)
            };
            let Some(i) = i.filter(|&i| i < hfn.params.len()) else {
                return self.unsupported_value(Self::mir_span(a.span), "unmatched call argument");
            };
            slots.push(i);
        }
        let mut seen = vec![false; hfn.params.len()];
        for (a, &i) in args.iter().zip(&slots) {
            if seen[i] {
                return self.unsupported_value(Self::mir_span(a.span), "call argument supplied twice");
            }
            seen[i] = true;
        }
        self.collect_window_mutability(
            bc,
            args,
            |idx, _| hfn.params[slots[idx]].mode == ParamMode::Mut,
            &mut window_views,
        );
        let mut evaluated: Vec<Option<(Type, Vec<Operand>)>> = vec![None; hfn.params.len()];
        let mut pending_borrows = Vec::new();
        let mut temp_closure_drops = Vec::new();
        let mut secret_temps = Vec::new();
        // Evaluate explicit arguments in source order. Parameter order only
        // determines where the already evaluated values are passed.
        for (a, i) in args.iter().zip(slots) {
            let p = &hfn.params[i];
            // Reflection is expanded after type checking. Resolve a direct generic
            // parameter against this iteration's field before keying its callee.
            if let Some(declared) = &p.ty {
                let actual = match &a.value.kind {
                    HirExprKind::FieldProject { base, field_local, .. } => {
                        self.resolve_comptime_proj(base, *field_local).map(|(_, _, t)| t)
                    }
                    HirExprKind::MethodCall { base, method, args: margs, .. }
                        if method == "as_view" && margs.is_empty() =>
                    {
                        if let HirExprKind::FieldProject { base, field_local, .. } = &base.kind {
                            self.resolve_comptime_proj(base, *field_local).and_then(|(_, _, t)| {
                                match t {
                                    Ty::Option(inner) => Some(Ty::Option(Box::new(Ty::View(inner)))),
                                    _ => None,
                                }
                            })
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(actual) = actual {
                    let declared = slime_check::resolve_hir_type(self.hir, declared);
                    let (mut param, mut field) = (&declared, &actual);
                    loop {
                        match (param, field) {
                            (Ty::VecList(p), Ty::VecList(a))
                            | (Ty::Option(p), Ty::Option(a))
                            | (Ty::Slice(p), Ty::Array(a, _) | Ty::VecList(a) | Ty::Slice(a)) => {
                                (param, field) = (p.as_ref(), a.as_ref());
                            }
                            (Ty::View(p), a) | (Ty::MutView(p), a) => {
                                param = p.as_ref();
                                field = match a {
                                    Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                                    other => other,
                                };
                            }
                            (Ty::Map(pk, p), Ty::Map(ak, a)) if pk == ak => {
                                (param, field) = (p.as_ref(), a.as_ref());
                            }
                            _ => break,
                        }
                    }
                    if let Ty::TypeParam(index, _) = param {
                        let index = *index as usize;
                        if let Some(generic) = hfn.generics.get(index) {
                            if !self.reflected_bounds_ok(generic, field, a.value.span) {
                                return Operand::Const(ConstValue::Unit);
                            }
                        }
                        if let Some(slot) = callee_type_args.get_mut(index) {
                            if matches!(slot, Ty::Infer(_) | Ty::ComptimeProj | Ty::Error) {
                                *slot = field.clone();
                            } else if slot != field && *slot != Ty::Error {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "reflected field has type `{}`, expected `{}`",
                                        field.display(self.hir), slot.display(self.hir)
                                    ))
                                    .with_code("E0301")
                                    .with_primary(a.value.span, "conflicting type argument"),
                                );
                                return Operand::Const(ConstValue::Unit);
                            }
                        }
                    }
                }
            }
            let expected_pty = fid
                .and_then(|id| self.module.functions[id.index()].locals.get(i))
                .map(|l| l.ty.clone());
            if callbacks::is_callback_param(hfn, p) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
                if let Some((function, values)) = self.resolve_callback(bc, &a.value) {
                    // Forwarding a callback temporarily lends its mutable captures.
                    // The next invocation still needs the caller's original loans.
                    let values = self.reborrow_callback_extras(bc, values, span);
                    let captures = values.iter().map(|v| self.operand_ty(&bc.func, v)).collect();
                    callbacks.push(callbacks::Callback { index: i, function, captures });
                    let values = values.into_iter()
                        .map(|value| self.freeze_call_operand(bc, value, span))
                        .collect();
                    evaluated[i] = Some((Type::Unit, values));
                } else {
                    // A runtime selection has a concrete signature but no single target.
                    // Pass the function pointer as a normal parameter, snapshotting it
                    // before later arguments can change the selection.
                    let value = self.lower_expr(bc, &a.value);
                    let ty = self.operand_ty(&bc.func, &value);
                    if !matches!(ty, Type::Func(_)) {
                        return self.unsupported_value(Self::mir_span(a.span), "expected a non-escaping function argument");
                    }
                    evaluated[i] = Some((ty, vec![self.freeze_call_operand(bc, value, span)]));
                }
                continue;
            }
            if !self.is_pure_deferred_call_arg(a, p.mode) {
                for stmt in pending_borrows.drain(..) {
                    bc.emit(stmt);
                }
            }
            let (arg_ty, arg_op, slice_spec) = self.lower_call_operand(
                bc,
                &a.value,
                p.mode,
                expected_pty.as_ref(),
                p.ty.as_ref(),
                &mut window_views,
                Some(&mut pending_borrows),
                Some(&mut temp_closure_drops),
                span,
            );
            self.note_secret_arg_temp(bc, &arg_op, a.value.id, &mut secret_temps);
            needs_slice_spec |= slice_spec;
            evaluated[i] = Some((arg_ty, vec![arg_op]));
        }
        // Activate deferred exclusive loans before defaults or the call itself.
        for stmt in pending_borrows {
            bc.emit(stmt);
        }
        // Defaults run after explicit source arguments in declaration order, with
        // earlier evaluated parameters bound in a scoped environment.
        let mut saved_locals: Vec<(HirLocalId, Option<LocalId>)> = Vec::new();
        let mut saved_refs: Vec<(LocalId, Option<bool>)> = Vec::new();
        let mut saved_callbacks = Vec::new();
        for (i, p) in hfn.params.iter().enumerate() {
            let need_binding = hfn.params[i + 1..].iter().any(|later| later.default.is_some());
            let (slot_ty, slot_values) = if let Some((ty, values)) = evaluated[i].take() {
                (Some(ty), values)
            } else if let Some(ref def_expr) = p.default {
                let expected_pty = fid
                    .and_then(|id| self.module.functions[id.index()].locals.get(i))
                    .map(|l| l.ty.clone());
                let key = (hfn.def_id, i);
                if self.active_defaults.contains(&key) {
                    let src = SrcSpan::new(
                        slime_diagnostics::FileId(def_expr.span.file.0),
                        def_expr.span.start,
                        def_expr.span.end,
                    );
                    self.diagnostics.push(
                        Diagnostic::error("cyclic default argument expansion")
                            .with_code("E0301")
                            .with_primary(src, "default argument calls itself through an omitted parameter"),
                    );
                    return Operand::Const(ConstValue::Unit);
                }
                let outer_type_args = std::mem::replace(&mut self.type_args, callee_type_args.clone());
                let mut def_windows = HashMap::new();
                self.active_defaults.push(key);
                let (def_ty, def_op, slice_spec) = self.lower_call_operand(
                    bc,
                    def_expr,
                    p.mode,
                    expected_pty.as_ref(),
                    p.ty.as_ref(),
                    &mut def_windows,
                    None,
                    Some(&mut temp_closure_drops),
                    span,
                );
                self.active_defaults.pop();
                self.type_args = outer_type_args;
                self.note_secret_arg_temp(bc, &def_op, def_expr.id, &mut secret_temps);
                needs_slice_spec |= slice_spec;
                (Some(def_ty), vec![def_op])
            } else {
                let expected = fid
                    .and_then(|id| self.module.functions[id.index()].locals.get(i))
                    .map(|local| local.ty.clone());
                (expected, Vec::new())
            };
            if need_binding {
                if let Some(cb) = callbacks.iter().find(|c| c.index == i) {
                    let prev = bc.callbacks.insert(p.local, (cb.function, slot_values.clone()));
                    saved_callbacks.push((p.local, prev));
                } else if let Some(op) = slot_values.first() {
                    let is_ref = slot_ty.as_ref().is_some_and(|t| matches!(t, Type::Ref { .. }));
                    let ml = match op {
                        Operand::Copy(pl) | Operand::Move(pl) if pl.is_plain_local() => pl.local,
                        _ => {
                            let ty = self.operand_ty(&bc.func, op);
                            let tmp = bc.new_temp(ty, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(op.clone()),
                                span,
                            });
                            tmp
                        }
                    };
                    let prev = bc.locals.insert(p.local, ml);
                    saved_locals.push((p.local, prev));
                    if is_ref {
                        let prev_ref = bc.is_ref_param.insert(ml, true);
                        saved_refs.push((ml, prev_ref));
                    }
                }
            }
            if let Some(ty) = slot_ty {
                spec_param_tys.push(ty);
            }
            call_args.extend(slot_values);
        }
        for (ml, prev) in saved_refs.into_iter().rev() {
            match prev {
                Some(v) => { bc.is_ref_param.insert(ml, v); }
                None => { bc.is_ref_param.remove(&ml); }
            }
        }
        for (hl, prev) in saved_locals.into_iter().rev() {
            match prev {
                Some(v) => { bc.locals.insert(hl, v); }
                None => { bc.locals.remove(&hl); }
            }
        }
        for (hl, prev) in saved_callbacks.into_iter().rev() {
            match prev {
                Some(v) => { bc.callbacks.insert(hl, v); }
                None => { bc.callbacks.remove(&hl); }
            }
        }
        callbacks.sort_by_key(|cb| cb.index);
        let clock = self.clock_for(bc, hfn);
        if clock.is_some() && hfn.body.is_none() {
            return self.unsupported_value(span, "cannot provide Clock.Fixed to a foreign function");
        }
        call_args.extend(clock.map(Operand::copy_local));
        let target_fid = match fid {
            Some(id) if (clock.is_none() && !needs_slice_spec) || hfn.body.is_none() => id,
            Some(id) => {
                let ret_ty = if !hfn.generics.is_empty() {
                    self.check
                        .expr_types
                        .get(&call_hir_id)
                        .map(|ty| self.lower_checked_ty(&slime_check::ty::subst_ty(ty, &self.type_args)))
                        .unwrap_or_else(|| self.module.functions[id.index()].ret_ty.clone())
                } else {
                    self.module.functions[id.index()].ret_ty.clone()
                };
                self.monomorphize_fn(hfn, &spec_param_tys, ret_ty, &callbacks, callee_type_args, clock.is_some())
            }
            None => {
                let ret_ty = self.check.expr_types.get(&call_hir_id)
                    .map(|ty| self.lower_checked_ty(ty))
                    .unwrap_or(Type::Unit);
                self.monomorphize_fn(hfn, &spec_param_tys, ret_ty, &callbacks, callee_type_args, clock.is_some())
            }
        };
        // An in-place rebuild cannot change other callers of a cached specialization.
        if self.external_func_map.is_some() && fixed_clock::has_callback_params(&self.module.functions[target_fid.index()]) {
            self.dynamic_clock = true;
        }
        let out = self.emit_direct_call(bc, target_fid, call_args, span);
        for (tmp, sid) in temp_closure_drops.into_iter().rev() {
            self.emit_t10_drop_place(bc, Place::local(tmp), &Type::Struct(sid), span);
        }
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        out
    }

    pub(crate) fn freeze_call_operand(&self, bc: &mut BodyCtx, value: Operand, span: MirSpan) -> Operand {
        if matches!(value, Operand::Const(_) | Operand::FuncRef(_)) {
            return value;
        }
        let ty = self.operand_ty(&bc.func, &value);
        let temp = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(temp), rvalue: Rvalue::Use(value), span,
        });
        if self.module.is_type_copy(&ty) {
            Operand::Copy(Place::local(temp))
        } else {
            Operand::Move(Place::local(temp))
        }
    }

    fn lower_forks_call(
        &mut self,
        bc: &mut BodyCtx,
        call_hir_id: HirId,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let (Some(start_arg), Some(count_arg), Some(body_arg)) =
            (args.first(), args.get(1), args.get(2))
        else {
            return self.unsupported_value(span, "`forks` expects (start, count) |mut world, i| { ... }");
        };
        let HirExprKind::Closure { params, body, .. } = &body_arg.value.kind else {
            return self.unsupported_value(span, "`forks` expects step closure");
        };
        if params.len() != 2 {
            return self.unsupported_value(span, "`forks` expects two closure parameters");
        }
        let elem_chk = match self.check.expr_types.get(&call_hir_id).cloned() {
            Some(Ty::VecList(inner)) => slime_check::ty::subst_ty(&inner, &self.type_args),
            _ => return self.unsupported_value(span, "`forks` missing Vec return type"),
        };
        let start_op = self.lower_expr(bc, &start_arg.value);
        let world_ty = self.operand_ty(&bc.func, &start_op);
        let start_local = bc.new_temp(world_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(start_local),
            rvalue: Rvalue::Use(start_op),
            span,
        });

        let count_raw = self.lower_expr(bc, &count_arg.value);
        let count_ty = self.operand_ty(&bc.func, &count_raw);
        let count_u64 = match count_ty {
            Type::U64 => count_raw,
            Type::U32 => emit_cast(bc, CastKind::U32ToU64, count_raw, Type::U64, span),
            Type::I64 => emit_cast(bc, CastKind::I64ToU64Checked, count_raw, Type::U64, span),
            Type::I32 => {
                let wide = emit_cast(bc, CastKind::I32ToI64, count_raw, Type::I64, span);
                emit_cast(bc, CastKind::I64ToU64Checked, wide, Type::U64, span)
            }
            _ => return self.unsupported_value(span, "`forks` count must be an integer"),
        };
        let count_local = bc.new_temp(Type::U64, span);
        bc.emit(Statement::Assign {
            place: Place::local(count_local),
            rvalue: Rvalue::Use(count_u64),
            span,
        });
        let cap_u32 = emit_cast(
            bc,
            CastKind::U64ToU32Checked,
            Operand::Copy(Place::local(count_local)),
            Type::U32,
            span,
        );
        let (etid, tid) = self.buffer_type(&Ty::VecList(Box::new(elem_chk.clone())));
        let out_local = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign {
            place: Place::local(out_local),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: cap_u32,
            },
            span,
        });

        // Workers receive a frozen-length output slice. Owned or borrowed
        // results still require ordered insertion with full owner tracking.
        if let Some(map) = self.prepare_fork_map(bc, &body_arg.value, start_local, &elem_chk, span) {
            self.emit_fork_map(bc, map, out_local, count_local, tid, span);
            return Operand::Move(Place::local(out_local));
        }

        let idx_local = bc.func.add_local("__fork_idx", Type::U64, true, span);
        bc.emit(Statement::Assign {
            place: Place::local(idx_local),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span,
        });

        let hdr_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Goto(hdr_bb));

        bc.cur_block = hdr_bb;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::Copy(Place::local(idx_local)),
                rhs: Operand::Copy(Place::local(count_local)),
            },
            span,
        );
        bc.func.block_mut(hdr_bb).set_term(Terminator::Branch {
            cond,
            then_block: body_bb,
            else_block: done_bb,
            span,
        });

        bc.cur_block = body_bb;
        let world_local = bc.func.add_local("__fork_world", world_ty, true, span);
        bc.emit(Statement::Assign {
            place: Place::local(world_local),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(start_local))),
            span,
        });
        let iter_idx_local = bc.func.add_local("__fork_i", Type::U64, false, span);
        bc.emit(Statement::Assign {
            place: Place::local(iter_idx_local),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(idx_local))),
            span,
        });
        let saved_p0 = if let slime_hir::HirPatternKind::Binding { local, .. } = &params[0].1.kind {
            bc.locals.insert(*local, world_local)
        } else {
            None
        };
        let saved_p1 = if let slime_hir::HirPatternKind::Binding { local, .. } = &params[1].1.kind {
            bc.locals.insert(*local, iter_idx_local)
        } else {
            None
        };
        let body_res = self.lower_expr(bc, body);
        if let slime_hir::HirPatternKind::Binding { local, .. } = &params[0].1.kind {
            if let Some(prev) = saved_p0 {
                bc.locals.insert(*local, prev);
            } else {
                bc.locals.remove(local);
            }
        }
        if let slime_hir::HirPatternKind::Binding { local, .. } = &params[1].1.kind {
            if let Some(prev) = saved_p1 {
                bc.locals.insert(*local, prev);
            } else {
                bc.locals.remove(local);
            }
        }
        let body_is_unit = matches!(
            self.check.expr_types.get(&body.id),
            Some(Ty::Unit) | None
        );
        let elem_val = if body_is_unit {
            Operand::Copy(Place::local(world_local))
        } else {
            body_res
        };
        let _ = bc.value(
            Type::Handle(tid),
            Rvalue::TableInsert {
                table: Place::local(out_local),
                value: elem_val,
            },
            span,
        );
        let next_idx = bc.value(
            Type::U64,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(idx_local)),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(idx_local),
            rvalue: Rvalue::Use(next_idx),
            span,
        });
        if !bc.terminated {
            bc.func
                .block_mut(bc.cur_block)
                .set_term(Terminator::Goto(hdr_bb));
        }
        bc.terminated = false;
        bc.cur_block = done_bb;
        Operand::Move(Place::local(out_local))
    }
}
