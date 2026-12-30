use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_method_call(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        if method == "clone" && args.is_empty() {
            if let Some(value) = self.lower_derived_clone(bc, base, span) {
                return value;
            }
        }
        if let Some(value) = self.lower_secret_method(bc, base, method, args) {
            return value;
        }
        if let Some(value) = self.lower_t12_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.lower_t10_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Iter(_))) {
            if let Some(value) = self.lower_iter_terminal(bc, base, method, args, call_hir_id, span) {
                return value;
            }
        }
        if let Some(value) = self.comptime_variant_method(bc, base, method, args, span) {
            return value;
        }
        if let Some(value) = self.comptime_field_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.comptime_has_attr(base, method, args) {
            return value;
        }
        if let Some(value) = self.owned_or_span_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        // Embedded `std/` inherent and static methods attached to built-in types (lazily lowered on demand).
        if let Some(recv_chk) = self.check.expr_types.get(&base.id) {
            let concrete = slime_check::ty::subst_ty(recv_chk, &self.type_args);
            let (is_static, owner) = match &concrete {
                Ty::TypeRef(inner) => (true, slime_check::ty::builtin_method_owner(inner)),
                other => (false, slime_check::ty::builtin_method_owner(other)),
            };
            if let Some((sym, recv_args)) = owner {
                if let Some(&mid) = self
                    .hir
                    .builtin_inherent_methods
                    .get(&(sym, method.to_owned()))
                {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        let static_ok = !hfn.params.first().is_some_and(|p| p.name == "self");
                        if hfn.body.is_some() && (!is_static || static_ok) {
                            if is_static {
                                return self.lower_known_call_with_recv(
                                    bc,
                                    &hfn,
                                    args,
                                    call_hir_id,
                                    Some(&recv_args),
                                    span,
                                );
                            }
                            let mut actual = Vec::with_capacity(args.len() + 1);
                            actual.push(HirCallArg {
                                label: None,
                                mode: ArgMode::Normal,
                                value: base.clone(),
                                span: base.span,
                            });
                            actual.extend_from_slice(args);
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                &actual,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }
        if let Some(value) = self.text_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if let Some(value) = self.collection_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Range(_))) && matches!(method, "rev" | "step_by") {
            return self.adapt_range(bc, base, args.first().map(|a| &a.value), span);
        }
        if let Some(value) = self.lower_numeric_static(bc, base, method, args, call_hir_id, span) {
            return value;
        }
        if method == "from_bits"
            && args.len() == 1
            && matches!(self.check.expr_types.get(&base.id), Some(Ty::TypeRef(_)))
        {
            match self.check.expr_types.get(&call_hir_id) {
                Some(Ty::Float(FloatTy::F16 | FloatTy::Bf16)) => {
                    let val = self.lower_expr(bc, &args[0].value);
                    return bc.value(
                        Type::U32,
                        Rvalue::BinaryOp {
                            op: BinOp::BitAnd,
                            lhs: val,
                            rhs: Operand::Const(ConstValue::U32(0xffff)),
                        },
                        span,
                    );
                }
                Some(Ty::Float(FloatTy::F32)) => {
                    let val = self.lower_expr(bc, &args[0].value);
                    return emit_cast(bc, CastKind::BitsToF32, val, Type::F32, span);
                }
                Some(Ty::Float(FloatTy::F64)) => {
                    let val = self.lower_expr(bc, &args[0].value);
                    return emit_cast(bc, CastKind::BitsToF64, val, Type::F64, span);
                }
                _ => {}
            }
        }
        // Target-typed `table.new()` / `table.with_capacity(n)` / `columns.with_capacity(n)`.
        if matches!(method, "new" | "with_capacity") {
            if let HirExprKind::Path {
                res: Resolution::Builtin(sym @ (BuiltinSym::Table | BuiltinSym::Columns)),
                ..
            } = &base.kind
            {
                let call_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                if let Some(Ty::Table(elem_chk)) = call_ty.as_ref().filter(|_| *sym == BuiltinSym::Table) {
                    let elem = self.lower_checked_ty(elem_chk);
                    let (etid, tid) = self.ensure_table_type(elem);
                    let raw_cap = args
                        .first()
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(8)));
                    let cap = self.coerce_u32_index(bc, raw_cap, span);
                    let tmp = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::TableNew { table_id: tid, capacity: cap },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                if let Some(Ty::Columns(elem_chk)) = call_ty.as_ref().filter(|_| *sym == BuiltinSym::Columns) {
                    let elem = self.lower_checked_ty(elem_chk);
                    let (etid, _) = self.ensure_table_type(elem);
                    let raw_cap = args
                        .first()
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(0)));
                    let cap = self.coerce_u32_index(bc, raw_cap, span);
                    let tmp = bc.new_temp(Type::Columns(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: cap },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
            }
        }
        // Static `table.<T>.new()` / `table.<T>.with_capacity(n)`.
        if let HirExprKind::TypeApply { expr, type_args } = &base.kind {
            if matches!(&expr.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Table), .. }) {
                let elem = type_args
                    .first()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Type::Unit);
                let (etid, tid) = self.ensure_table_type(elem);
                let raw_cap = args
                    .first()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .unwrap_or(Operand::Const(ConstValue::U32(8)));
                let cap = match self.operand_ty(&bc.func, &raw_cap) {
                    Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, raw_cap, Type::U32, span),
                    Type::U64 => emit_cast(bc, CastKind::U64ToU32Checked, raw_cap, Type::U32, span),
                    _ => raw_cap,
                };
                let tmp = bc.new_temp(Type::Table(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::TableNew {
                        table_id: tid,
                        capacity: cap,
                    },
                    span,
                });
                return Operand::Move(Place::local(tmp));
            }
            if matches!(&expr.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Columns), .. }) {
                let elem = type_args
                    .first()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Type::Unit);
                let (etid, _) = self.ensure_table_type(elem);
                let raw_cap = args
                    .first()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .unwrap_or(Operand::Const(ConstValue::U32(0)));
                let cap = self.coerce_u32_index(bc, raw_cap, span);
                let tmp = bc.new_temp(Type::Columns(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::ColumnsNew {
                        elem_type: etid,
                        capacity: cap,
                    },
                    span,
                });
                return Operand::Move(Place::local(tmp));
            }
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &expr.kind {
                if let Some(&mid) = self.resolve_method_def_id(*did, method, call_hir_id) {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        if self.lookup_func(&mid).is_some()
                            || (callbacks::is_template(&hfn) && hfn.body.is_some())
                        {
                            let recv_args: Vec<Ty> = type_args
                                .iter()
                                .map(|t| {
                                    slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(self.hir, t),
                                        &self.type_args,
                                    )
                                })
                                .collect();
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                args,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Builtin(sym @ (BuiltinSym::Mat2 | BuiltinSym::Mat3)), ..
        } = &base.kind {
            let n = if *sym == BuiltinSym::Mat2 { 2 } else { 3 };
            return self.small_matrix(bc, n, method, args, span);
        }
        // Static `mat4.identity()` / `mat4.from_cols(...)`.
        if let HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Mat4),
            ..
        } = &base.kind
        {
            if method == "identity" {
                return Operand::Const(ConstValue::Mat4([
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0,
                ]));
            }
            if method == "from_cols" && args.len() == 4 {
                let mut flat = Vec::with_capacity(16);
                for a in args {
                    let op = self.lower_expr(bc, &a.value);
                    let t = bc.new_temp(Type::Vec4, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(t),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    for i in 0..4u32 {
                        flat.push(Operand::Copy(Place::local(t).field(i)));
                    }
                }
                let out = bc.new_temp(Type::Mat4, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Mat4,
                        operands: flat,
                    },
                    span,
                });
                return Operand::Copy(Place::local(out));
            }
        }

        // Static `Tape.generate(len, |tick| ...)` -> `Replay.tape_generate`.
        if matches!(
            &base.kind,
            HirExprKind::Path {
                res: Resolution::Builtin(BuiltinSym::Tape),
                ..
            }
        ) && method == "generate"
        {
            let raw_len = args
                .first()
                .map(|a| self.lower_expr(bc, &a.value))
                .unwrap_or(Operand::Const(ConstValue::U32(0)));
            let len_op = if self.operand_ty(&bc.func, &raw_len) == Type::I32 {
                emit_cast(bc, CastKind::I32ToU32Wrap, raw_len, Type::U32, span)
            } else {
                raw_len
            };
            let mut cargs = vec![len_op];
            if let Some(HirExprKind::Closure { params, body, .. }) =
                args.get(1).map(|a| &a.value.kind)
            {
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&body.id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let (cb_id, extra_args) = self.synthesize_value_callback(
                    bc,
                    "tape_gen_cb",
                    vec![Type::U32],
                    params,
                    ret_ty,
                    body,
                    span,
                );
                cargs.push(Operand::FuncRef(cb_id));
                cargs.extend(extra_args);
            }
            let out = bc.new_temp(Type::U64, span);
            bc.emit(Statement::CapabilityCall {
                cap: "Replay".to_owned(),
                method: "tape_generate".to_owned(),
                args: cargs,
                dst: Some(Place::local(out)),
                span,
            });
            return Operand::Copy(Place::local(out));
        }

        if let Some(value) = self.lower_replay_method(bc, base, method, args, call_hir_id, span) {
            return value;
        }


        // User-declared capability call (`Kv.get(key)`) bound via `with { Kv: provider } { ... }`:
        // compiles to a direct static call (zero vtable, zero alloc) in Direct mode, records
        // automatically in Record mode, and replays offline via CapabilityCall in Replay mode.
        if let HirExprKind::Path { segments, .. } = &base.kind {
            if let [cap] = segments.as_slice() {
                if self.hir.capabilities.contains_key(cap) {
                    let ret_ty = self
                        .check
                        .expr_types
                        .get(&call_hir_id)
                        .map(|t| self.lower_checked_ty(t))
                        .unwrap_or(Type::Unit);
                    let mode = crate::current_user_cap_io_mode();
                    if mode == crate::UserCapIoMode::Replay {
                        let cargs: Vec<Operand> =
                            args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                        bc.func.needs.insert(cap);
                        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
                        bc.emit(Statement::CapabilityCall {
                            cap: cap.clone(),
                            method: method.to_owned(),
                            args: cargs,
                            dst: dst.map(Place::local),
                            span,
                        });
                        return dst
                            .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                            .unwrap_or(Operand::Const(ConstValue::Unit));
                    }
                    if let Some((prov_local, prov_def)) =
                        fixed_clock::lookup_user_cap(bc.func.id, cap)
                    {
                        let impl_id = self
                            .hir
                            .inherent_methods
                            .get(&(prov_def, method.to_owned()))
                            .copied()
                            .or_else(|| {
                                self.hir
                                    .trait_impl_methods
                                    .get(&(prov_def, method.to_owned()))
                                    .map(|&(_, mid)| mid)
                            })
                            .or_else(|| {
                                self.hir
                                    .all_trait_impl_methods
                                    .get(&(prov_def, method.to_owned()))
                                    .and_then(|cands| cands.first().map(|c| c.fn_id))
                            });
                        if let (Some(impl_id), Some(impl_fn)) =
                            (impl_id, impl_id.and_then(|id| self.hir.fns.get(&id)))
                        {
                            if let Some(&target_fid) = self.func_map.get(&impl_id) {
                                let mut cargs = Vec::new();
                                if impl_fn.params.first().is_some_and(|p| p.is_self) {
                                    let self_param_ty = self.module.functions[target_fid.index()]
                                        .locals
                                        .first()
                                        .map(|l| l.ty.clone());
                                    let self_op = match self_param_ty {
                                        Some(Type::Ref { mutable, .. }) => {
                                            let rty = self.module.functions[target_fid.index()]
                                                .locals[0]
                                                .ty
                                                .clone();
                                            let ref_tmp = bc.new_temp(rty, span);
                                            bc.emit(Statement::Assign {
                                                place: Place::local(ref_tmp),
                                                rvalue: Rvalue::Borrow {
                                                    mutable,
                                                    place: Place::local(prov_local),
                                                },
                                                span,
                                            });
                                            if mutable {
                                                Operand::Move(Place::local(ref_tmp))
                                            } else {
                                                Operand::Copy(Place::local(ref_tmp))
                                            }
                                        }
                                        _ => Operand::copy_local(prov_local),
                                    };
                                    cargs.push(self_op);
                                }
                                for a in args {
                                    cargs.push(self.lower_expr(bc, &a.value));
                                }
                                let dst = (ret_ty != Type::Unit)
                                    .then(|| bc.new_temp(ret_ty.clone(), span));
                                let next = bc.func.add_block();
                                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                                    callee: Operand::FuncRef(target_fid),
                                    args: cargs,
                                    dst: dst.map(Place::local),
                                    next,
                                    span,
                                });
                                bc.cur_block = next;
                                bc.terminated = false;
                                if mode == crate::UserCapIoMode::Record {
                                    let rec_arg = match dst {
                                        None => Operand::Const(ConstValue::Unit),
                                        Some(l) if self.module.is_type_copy(&ret_ty) => {
                                            Operand::Copy(Place::local(l))
                                        }
                                        Some(l) if matches!(ret_ty, Type::Table(_)) => {
                                            let view =
                                                self.buffer_view(bc, Place::local(l), false, span);
                                            Operand::Copy(Place::local(view))
                                        }
                                        Some(l) => {
                                            let rty = Type::Ref {
                                                mutable: false,
                                                inner: Box::new(ret_ty.clone()),
                                            };
                                            let ref_tmp = bc.new_temp(rty, span);
                                            bc.emit(Statement::Assign {
                                                place: Place::local(ref_tmp),
                                                rvalue: Rvalue::Borrow {
                                                    mutable: false,
                                                    place: Place::local(l),
                                                },
                                                span,
                                            });
                                            Operand::Copy(Place::local(ref_tmp))
                                        }
                                    };
                                    bc.func.needs.insert("RecordCap");
                                    bc.emit(Statement::CapabilityCall {
                                        cap: "RecordCap".to_owned(),
                                        method: format!("{cap}.{method}"),
                                        args: vec![rec_arg],
                                        dst: None,
                                        span,
                                    });
                                }
                                let result_op = dst
                                    .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                                    .unwrap_or(Operand::Const(ConstValue::Unit));
                                return result_op;
                            }
                        }
                    }
                    let cargs: Vec<Operand> =
                        args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
                    bc.emit(Statement::CapabilityCall {
                        cap: cap.clone(),
                        method: method.to_owned(),
                        args: cargs,
                        dst: dst.map(Place::local),
                        span,
                    });
                    return dst
                        .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                        .unwrap_or(Operand::Const(ConstValue::Unit));
                }
            }
        }

        // Static capability call (`Clock.delta_secs()`, `Gpu.draw_instanced(...)`).
        if let HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } = &base.kind
        {
            if let Some(cap) = b.capability_name() {
                if let ("Clock", Some(delta)) = (cap, bc.fixed_clock) {
                    return match method {
                        "delta_secs" => Operand::copy_local(delta),
                        _ => self.unsupported_value(span, &format!("Clock.Fixed does not support Clock.{method}")),
                    };
                }
                let mut cargs = Vec::new();
                for (index, a) in args.iter().enumerate() {
                    // Shader entry points belong to the GPU module. Keep
                    // their host ABI slots without constructing CPU FuncRefs.
                    if cap == "Gpu"
                        && matches!((method, index), ("dispatch", 0) | ("draw_instanced", 0 | 1))
                        && matches!(&a.value.kind, HirExprKind::Path { res: Resolution::Def(id), .. }
                            if self.hir.fns.get(id).is_some_and(|f| f.attrs.gpu_stage.is_some()))
                    {
                        cargs.push(Operand::Const(ConstValue::Unit));
                        continue;
                    }
                    if let Some(place) = self.lower_place(bc, &a.value) {
                        let pty = self.place_ty(&bc.func, &place);
                        if !self.module.is_type_copy(&pty) {
                            let ref_tmp = bc.new_temp(
                                Type::Ref {
                                    mutable: false,
                                    inner: Box::new(pty),
                                },
                                span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_tmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place,
                                },
                                span,
                            });
                            cargs.push(Operand::Copy(Place::local(ref_tmp)));
                            continue;
                        }
                    }
                    cargs.push(self.lower_expr(bc, &a.value));
                }
                if cap == "Net" && method == "wait" && args.len() == 4 {
                    return self.lower_net_wait(bc, args, span);
                }
                if cap == "Clock" && matches!(method, "deadline_after_ns" | "is_expired") {
                    let arg = self.lower_expr(bc, &args[0].value);
                    let arg_u64 = self.coerce_u64(bc, arg, span);
                    let now = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Clock".to_owned(),
                        method: "now_ns".to_owned(),
                        args: Vec::new(),
                        dst: Some(Place::local(now)),
                        span,
                    });
                    return if method == "deadline_after_ns" {
                        bc.value(
                            Type::U64,
                            Rvalue::BinaryOp { op: BinOp::SatAdd, lhs: Operand::Copy(Place::local(now)), rhs: arg_u64 },
                            span,
                        )
                    } else {
                        let not_max = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Ne,
                                lhs: arg_u64.clone(),
                                rhs: Operand::Const(ConstValue::U64(u64::MAX)),
                            },
                            span,
                        );
                        let reached = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::Copy(Place::local(now)), rhs: arg_u64 },
                            span,
                        );
                        bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::And, lhs: not_max, rhs: reached },
                            span,
                        )
                    };
                }
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let dst = if ret_ty != Type::Unit {
                    Some(bc.new_temp(ret_ty, span))
                } else {
                    None
                };
                bc.emit(Statement::CapabilityCall {
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                    args: cargs,
                    dst: dst.map(Place::local),
                    span,
                });
                return dst
                    .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                    .unwrap_or(Operand::Const(ConstValue::Unit));
            }
        }

        // SockAddr / FsMeta value helpers (`SockAddr.loopback(port)`, `SockAddr.new(ip, port)`, `.ip()`, `.port()`, `.size()`, ...).
        if let Some(base_ty) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            match (&base_ty, method) {
                (Ty::TypeRef(inner), "loopback") if matches!(inner.as_ref(), Ty::SockAddr) && args.len() == 1 => {
                    let port = self.lower_expr(bc, &args[0].value);
                    let tmp = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Tuple,
                            operands: vec![Operand::Const(ConstValue::U32(0x7f00_0001)), port],
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::SockAddr) && args.len() == 2 => {
                    let ip = self.lower_expr(bc, &args[0].value);
                    let port = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Tuple,
                            operands: vec![ip, port],
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                (Ty::SockAddr, "ip" | "port") if args.is_empty() => {
                    let idx = if method == "ip" { 0 } else { 1 };
                    let place = self.lower_place(bc, base).unwrap_or_else(|| {
                        let v = self.lower_expr(bc, base);
                        let t = bc.new_temp(Type::Tuple(vec![Type::U32, Type::U32]), span);
                        bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(v), span });
                        Place::local(t)
                    });
                    return Operand::Copy(place.field(idx));
                }
                (Ty::FsMeta, "path_hash" | "dev_inode" | "size" | "mtime_ns") if args.is_empty() => {
                    let idx = match method { "path_hash" => 0, "dev_inode" => 1, "size" => 2, _ => 3 };
                    let place = self.lower_place(bc, base).unwrap_or_else(|| {
                        let v = self.lower_expr(bc, base);
                        let t = bc.new_temp(Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]), span);
                        bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(v), span });
                        Place::local(t)
                    });
                    return Operand::Copy(place.field(idx));
                }
                _ => {}
            }
        }

        // Owned linear effect handle calls (`File.read`, `TcpStream.write`, `DbTx.commit`, `DbRows.get_i64`, ...).
        if let Some(Ty::BuiltinHandle(hk)) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            let h = self.lower_expr(bc, base);
            if hk.is_consuming_method(method) {
                t10::mark_moved_expr(bc, base);
            }
            let mut cargs = Vec::with_capacity(args.len() + 1);
            cargs.push(h);
            let consumes_arg0 = matches!(
                (hk.name(), method),
                ("TlsServerCtx", "accept") | ("TlsClientCtx", "connect")
            );
            for (index, a) in args.iter().enumerate() {
                if consumes_arg0 && index == 0 {
                    t10::mark_moved_expr(bc, &a.value);
                }
                if !consumes_arg0 || index != 0 {
                    if let Some(place) = self.lower_place(bc, &a.value) {
                        let pty = self.place_ty(&bc.func, &place);
                        if !self.module.is_type_copy(&pty) {
                            let ref_tmp = bc.new_temp(
                                Type::Ref {
                                    mutable: false,
                                    inner: Box::new(pty),
                                },
                                span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_tmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place,
                                },
                                span,
                            });
                            cargs.push(Operand::Copy(Place::local(ref_tmp)));
                            continue;
                        }
                    }
                }
                cargs.push(self.lower_expr(bc, &a.value));
            }
            let ret_ty = self
                .check
                .expr_types
                .get(&call_hir_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit);
            let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
            bc.emit(Statement::CapabilityCall {
                cap: hk.cap().to_owned(),
                method: format!("{}_{}", hk.name().to_lowercase(), method),
                args: cargs,
                dst: dst.map(Place::local),
                span,
            });
            return dst
                .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                .unwrap_or(Operand::Const(ConstValue::Unit));
        }

        // Static enum tuple variant constructor `Shape.Circle(r)` OR static user associated fn (`Arena.new(...)`, `SynthState.new(...)`).
        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &base.kind
        {
            if let Some(vidx) = self.hir.enums.get(did)
                .and_then(|decl| decl.variants.iter().position(|v| v.name == method))
            {
                if let Some(eid) = self.enum_for_expr(call_hir_id) {
                    let ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: vidx as u32,
                            },
                            operands: ops,
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            if let Some(&mid) = self.resolve_method_def_id(*did, method, call_hir_id) {
                if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                    if self.lookup_func(&mid).is_some()
                        || (callbacks::is_template(&hfn) && hfn.body.is_some())
                    {
                        return self.lower_known_call(bc, &hfn, args, call_hir_id, span);
                    }
                }
            }
        }

        // Static trait-bounded associated calls (`T.default()` inside generic functions).
        if let HirExprKind::Path {
            res: Resolution::TypeParam(idx, _),
            ..
        } = &base.kind
        {
            if let Some(Ty::Named(did, recv_args)) = self
                .type_args
                .get(*idx as usize)
                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            {
                if let Some(&mid) = self.resolve_method_def_id(did, method, call_hir_id) {
                    if let Some(hfn) = self.hir.fns.get(&mid).cloned() {
                        if self.lookup_func(&mid).is_some()
                            || (callbacks::is_template(&hfn) && hfn.body.is_some())
                        {
                            return self.lower_known_call_with_recv(
                                bc,
                                &hfn,
                                args,
                                call_hir_id,
                                Some(&recv_args),
                                span,
                            );
                        }
                    }
                }
            }
        }

        // User-defined inherent or trait impl methods (including generic trait bounds `T: Trait`
        // and default trait method bodies lowered with `Self = concrete_ty`).
        if let Some(Ty::Named(mut did, mut recv_args)) = self
            .check
            .expr_types
            .get(&base.id)
            .map(|ty| {
                let mut concrete = slime_check::ty::subst_ty(ty, &self.type_args);
                while let Ty::View(inner) | Ty::MutView(inner) = concrete {
                    concrete = *inner;
                }
                concrete
            })
        {
            if let Some((ovr_tid, ref ovr_ty)) = self.t10.trait_self_override {
                if did == ovr_tid {
                    if let Ty::Named(conc_did, conc_args) = ovr_ty {
                        did = *conc_did;
                        recv_args = conc_args.clone();
                    }
                }
            }
            if let Some(op) = self.lower_named_method_call(
                bc,
                call_hir_id,
                did,
                &recv_args,
                base,
                method,
                args,
                span,
            ) {
                return op;
            }
        }

        // SoA `table<T>` and array/slice instance methods on places.
        let receiver = match self.check.expr_types.get(&base.id) {
            Some(Ty::Array(..) | Ty::Slice(_) | Ty::Str) => Some(self.slice_source(bc, base, span)),
            _ => self.lower_place(bc, base),
        };
        if let Some(place) = receiver {
            let bty = self.place_ty(&bc.func, &place);
            if let Type::Array(elem, _) | Type::Slice { elem, .. } = &bty {
                if matches!(method, "as_slice" | "as_mut_slice") {
                    return self.full_slice(bc, place, &bty, method == "as_mut_slice", span);
                }
                if matches!(method, "swap" | "fill" | "copy_from") {
                    self.lower_slice_write(bc, place, *elem.clone(), method, args, span);
                    return Operand::Const(ConstValue::Unit);
                }
                if matches!(method, "split_at" | "split_at_mut" | "get") {
                    return self.lower_checked_slice_access(bc, place, *elem.clone(), method, &args[0].value, span);
                }
                if method == "sort_by" {
                    self.lower_slice_sort_by(bc, place, *elem.clone(), args, span);
                    return Operand::Const(ConstValue::Unit);
                }
            }
            if method == "as_bytes" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Str)) {
                return Operand::Copy(place);
            }
            if matches!(method, "len" | "is_empty") && matches!(bty, Type::Array(_, _) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }) {
                let len = match bty {
                    Type::Table(_) => Rvalue::TableLen { table: place },
                    Type::Columns(_) => Rvalue::ColumnsLen { columns: place },
                    Type::ColumnsView { .. } => Rvalue::ColumnsViewLen { view: place },
                    _ => Rvalue::Len(place),
                };
                let value = bc.value(Type::U32, len, span);
                if method == "is_empty" {
                    return bc.value(Type::Bool, Rvalue::BinaryOp {
                        op: BinOp::Eq, lhs: value, rhs: Operand::Const(ConstValue::U32(0)),
                    }, span);
                }
                return match self.check.pointer_width {
                    PointerWidth::W32 => value,
                    PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, value, Type::U64, span),
                };
            }
            if let Type::Table(etid) = bty {
                match method {
                    "insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let tmp = bc.new_temp(Type::Handle(tid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableInsert {
                                table: place,
                                value: val,
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    "try_insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Handle(tid), Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::TableTryInsert {
                                table: place,
                                value: val,
                                result_enum: eid,
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "get" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(val_tmp),
                            rvalue: Rvalue::TableGet {
                                table: place,
                                handle: h,
                            },
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "remove" | "swap_remove" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::TableTake {
                            table: place,
                            handle: h,
                            swap: method == "swap_remove",
                            dst: Place::local(val_tmp),
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "set" if args.len() == 2 => {
                        let h = self.lower_expr(bc, &args[0].value);
                        let val = self.lower_expr(bc, &args[1].value);
                        let has = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        );
                        let set_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: has.clone(),
                            then_block: set_bb,
                            else_block: join_bb,
                            span,
                        });
                        bc.cur_block = set_bb;
                        bc.emit(Statement::TableSet {
                            table: place,
                            handle: h,
                            value: val,
                            span,
                        });
                        bc.func.block_mut(set_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return has;
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "retain_cb",
                                    vec![Type::Ref {
                                        mutable: true,
                                        inner: Box::new(elem),
                                    }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableRetainMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "for_each_pair_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                let r = Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                };
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "pair_cb",
                                    vec![r.clone(), r],
                                    params,
                                    Type::Unit,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableForEachPairMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "pair_mut" if args.len() == 3 => {
                        let ha = self.lower_expr(bc, &args[0].value);
                        let hb = self.lower_expr(bc, &args[1].value);
                        let resolved = match &args[2].value.kind {
                            HirExprKind::Closure { params, body, .. } => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                let r = Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                };
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "pair_mut_cb",
                                    vec![r.clone(), r],
                                    params,
                                    Type::Unit,
                                    body,
                                    span,
                                ))
                            }
                            HirExprKind::Path { res: Resolution::Local(id), .. } => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        let eid = self.ensure_option_enum(Type::Unit);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has_a = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: ha.clone(),
                            },
                            span,
                        );
                        let has_b = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: hb.clone(),
                            },
                            span,
                        );
                        let both = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::And,
                                lhs: has_a,
                                rhs: has_b,
                            },
                            span,
                        );
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: both,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TablePairMut {
                                table: place,
                                handle_a: ha,
                                handle_b: hb,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![Operand::Const(ConstValue::Unit)],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "into_columns" => {
                        let tmp = bc.new_temp(Type::Columns(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableIntoColumns { table: place },
                            span,
                        });
                        return Operand::Move(Place::local(tmp));
                    }
                    _ => {}
                }
            }
            if let Type::Columns(etid) = bty {
                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                match method {
                    "capacity" => {
                        let cap = bc.value(Type::U32, Rvalue::ColumnsCap { columns: place }, span);
                        return match self.check.pointer_width {
                            PointerWidth::W32 => cap,
                            PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, cap, Type::U64, span),
                        };
                    }
                    "reserve" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let additional = self.coerce_u32_index(bc, raw, span);
                        bc.emit(Statement::ColumnsReserve { columns: place, additional, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "clear" => {
                        bc.emit(Statement::ColumnsClear { columns: place, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::ColumnsPush { columns: place, value, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "try_push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::ColumnsTryPush { columns: place, value, result_enum: eid },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "get" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_op = bc.value(elem, Rvalue::ColumnsGetAt { columns: place, index: idx }, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "set" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let value = self.lower_expr(bc, &args[1].value);
                        bc.emit(Statement::ColumnsSetAt { columns: place, index: idx, value, span });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "pop" => {
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Gt, lhs: len, rhs: Operand::Const(ConstValue::U32(0)) },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::ColumnsPop { columns: place, dst: Some(Place::local(val_tmp)), span });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "remove" | "swap_remove" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        let stmt = if method == "remove" {
                            Statement::ColumnsRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        } else {
                            Statement::ColumnsSwapRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        };
                        bc.emit(stmt);
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "col_retain_cb",
                                    vec![Type::Ref { mutable: true, inner: Box::new(elem) }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::ColumnsRetainMut {
                                columns: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "project" => {
                        return self.lower_columns_project(bc, base, args, false, span);
                    }
                    "into_table" => {
                        let (_, tid) = self.ensure_table_type(elem);
                        let tmp = bc.new_temp(Type::Table(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsIntoTable { columns: place, table_id: tid },
                            span,
                        });
                        return Operand::Move(Place::local(tmp));
                    }
                    _ => {}
                }
            }
        }

        // Vector, wrapping, saturating, checked, math, and Option/Result instance methods.
        // Share comparison semantics and left-to-right evaluation with the
        // free functions, including when a later argument mutates the receiver.
        if let Some(value) = self.lower_numeric_instance(bc, base, method, args, span) {
            return value;
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Int(_) | Ty::Float(_))) {
            if let Some(sym @ (BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp
                | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnAtan
                | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot | BuiltinSym::FnFract)) = BuiltinSym::from_name(method)
            {
                return self.lower_math(bc, sym, base, args, span);
            }
        }
        let recv = self.lower_expr(bc, base);
        let rty = self.operand_ty(&bc.func, &recv);
        if rty.is_float() && args.is_empty() {
            if let Some(op) = BuiltinSym::from_name(method).and_then(unary_float_op) {
                return bc.value(rty, Rvalue::UnaryOp { op, operand: recv }, span);
            }
        }
        if rty.is_int() && args.is_empty() {
            if let Some((dst, mode)) = IntTy::conversion(method) {
                if matches!(dst, IntTy::I128 | IntTy::U128) {
                    return self.w128_from_scalar(bc, recv, rty, dst == IntTy::I128, mode, span);
                }
                let target = self.lower_checked_ty(&Ty::Int(dst));
                return numeric::integer_cast(bc, recv, rty, target, dst, mode, span);
            }
        }
        if let Some(value) = self.lower_int_method(bc, method, base, recv.clone(), args, span) {
            return value;
        }
        match (method, &rty) {
            ("to_u32", Type::F32) => return emit_cast(bc, CastKind::F32ToU32Checked, recv, Type::U32, span),
            ("to_u32", Type::F64) => return emit_cast(bc, CastKind::F64ToU32Checked, recv, Type::U32, span),
            ("to_u32", Type::Bool) => return emit_cast(bc, CastKind::BoolToU32, recv, Type::U32, span),
            ("to_u32", Type::Enum(_)) => {
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(recv), span });
                return bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
            }
            ("to_bits", Type::F32) => return emit_cast(bc, CastKind::F32ToBits, recv, Type::U32, span),
            ("to_bits", Type::F64) => return emit_cast(bc, CastKind::F64ToBits, recv, Type::U64, span),
            ("wrap_u8" | "clamp_u8", t) if t.is_int() || t.is_float() => {
                return numeric::byte(bc, rty, recv, method == "clamp_u8", span);
            }
            ("count_ones" | "leading_zeros" | "trailing_zeros" | "rotate_left" | "rotate_right", t) if t.is_int() => {
                let x = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let k = args.first().map(|a| self.lower_expr(bc, &a.value));
                return numeric::bits(bc, method, self.check.expr_types.get(&base.id), rty, x, k, span);
            }
            ("pow", t) if t.is_int() && args.len() == 1 => {
                let source = self.check.expr_types.get(&base.id);
                let exp = self.lower_expr(bc, &args[0].value);
                let one = match rty {
                    Type::I64 => ConstValue::I64(1),
                    Type::U64 => ConstValue::U64(1),
                    Type::U32 => ConstValue::U32(1),
                    _ => ConstValue::I32(1),
                };
                let b_ml = bc.value_local(recv, rty.clone(), span);
                let e_ml = bc.value_local(exp, Type::U32, span);
                let acc_ml = bc.value_local(Operand::Const(one), rty.clone(), span);
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let odd = bc.func.add_block();
                let shift = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let nz = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                bc.fork(nz, body, done, span);
                bc.cur_block = body;
                let bit = bc.value(Type::U32, Rvalue::BinaryOp {
                    op: BinOp::BitAnd, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(1)),
                }, span);
                let is_odd = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: bit, rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                bc.fork(is_odd, odd, shift, span);
                bc.cur_block = odd;
                let next_acc = emit_source_binary(
                    bc, rty.clone(), source, BinOp::CheckedMul,
                    Operand::copy_local(acc_ml), Operand::copy_local(b_ml), span,
                );
                bc.emit(Statement::Assign { place: Place::local(acc_ml), rvalue: Rvalue::Use(next_acc), span });
                bc.jumps(shift);
                bc.cur_block = shift;
                let next_e = bc.value(Type::U32, Rvalue::BinaryOp {
                    op: BinOp::Shr, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(1)),
                }, span);
                bc.emit(Statement::Assign { place: Place::local(e_ml), rvalue: Rvalue::Use(next_e), span });
                let more = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Ne, lhs: Operand::copy_local(e_ml), rhs: Operand::Const(ConstValue::U32(0)),
                }, span);
                let sq_bb = bc.func.add_block();
                bc.fork(more, sq_bb, done, span);
                bc.cur_block = sq_bb;
                let next_b = emit_source_binary(
                    bc, rty, source, BinOp::CheckedMul,
                    Operand::copy_local(b_ml), Operand::copy_local(b_ml), span,
                );
                bc.emit(Statement::Assign { place: Place::local(b_ml), rvalue: Rvalue::Use(next_b), span });
                bc.jumps(head);
                bc.cur_block = done;
                return Operand::copy_local(acc_ml);
            }
            ("pow", Type::F32 | Type::F64) if args.len() == 1 => {
                let recv = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::FPow, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("dot", t) if t.is_vec() && args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len_sq", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::VecDot,
                        lhs: recv.clone(),
                        rhs: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len" | "length", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecLen,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("distance", t) if t.is_vec() && args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let diff = bc.value(rty, Rvalue::BinaryOp { op: BinOp::VecSub, lhs: rhs, rhs: recv }, span);
                return bc.value(Type::F32, Rvalue::UnaryOp { op: UnOp::VecLen, operand: diff }, span);
            }
            ("normalize", t) if t.is_vec() => {
                let tmp = bc.new_temp(rty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecNormalize,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("abs", ty) if ty.is_int() => return emit_int_abs(bc, rty, self.check.expr_types.get(&base.id), recv, span),
            ("to_char", Type::U32) => return recv,
            ("to_string", ty) if matches!(ty, Type::F32 | Type::F64 | Type::Bool) || ty.is_int() => {
                if let Some(src_ty) = self.effective_expr_ty(base) {
                    let inner = match src_ty {
                        Ty::View(t) | Ty::MutView(t) => *t,
                        t => t,
                    };
                    return self.lower_display_value(bc, recv, rty, &inner, span);
                }
            }
            ("to_f16" | "to_bf16", t) if (t.is_float() || t.is_int()) && args.is_empty() => {
                return self.lower_to_half(bc, method == "to_bf16", recv, rty, span);
            }
            ("to_f32", Type::F32) | ("to_f64", Type::F64) => return recv,
            ("to_f64", Type::I32) => return emit_cast(bc, CastKind::I32ToF64, recv, Type::F64, span),
            ("to_f32", Type::I64) => return emit_cast(bc, CastKind::I64ToF32, recv, Type::F32, span),
            ("to_f32", Type::U64) => return emit_cast(bc, CastKind::U64ToF32, recv, Type::F32, span),
            ("to_f64", Type::U64) => return emit_cast(bc, CastKind::U64ToF64, recv, Type::F64, span),
            ("to_f64", Type::I64) => return emit_cast(bc, CastKind::I64ToF64, recv, Type::F64, span),
            ("to_f64", Type::U32) => return emit_cast(bc, CastKind::U32ToF64, recv, Type::F64, span),
            ("to_i64" | "trunc_i64", Type::F64) => return emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span),
            ("trunc_i64" | "to_i64", Type::F32) => {
                let wide = emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span);
                return emit_cast(bc, CastKind::F64ToI64Checked, wide, Type::I64, span);
            }
            ("trunc_i32" | "round_i32" | "ceil_i32" | "floor_i32", Type::F64) => {
                let recv = match method {
                    "round_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FRound, operand: recv }, span),
                    "ceil_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FCeil, operand: recv }, span),
                    "floor_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FFloor, operand: recv }, span),
                    _ => recv,
                };
                let wide = emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span);
                return emit_cast(bc, CastKind::I64ToI32Checked, wide, Type::I32, span);
            }
            ("to_f32", Type::I32) => return emit_cast(bc, CastKind::I32ToF32, recv, Type::F32, span),
            ("to_f32", Type::U32) => return emit_cast(bc, CastKind::U32ToF32, recv, Type::F32, span),
            ("to_f64", Type::F32) => return emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span),
            ("to_f32", Type::F64) => return emit_cast(bc, CastKind::F64ToF32, recv, Type::F32, span),
            ("trunc_i32" | "round_i32" | "ceil_i32" | "floor_i32", Type::F32) => {
                let recv = match method {
                    "round_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FRound, operand: recv }, span),
                    "ceil_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FCeil, operand: recv }, span),
                    "floor_i32" => bc.value(rty, Rvalue::UnaryOp { op: UnOp::FFloor, operand: recv }, span),
                    _ => recv,
                };
                return emit_cast(bc, CastKind::F32ToI32Checked, recv, Type::I32, span);
            }
            ("is_some" | "is_none" | "is_ok" | "is_err", Type::Enum(_)) if args.is_empty() => {
                let tag = u32::from(matches!(method, "is_some" | "is_err"));
                return enum_tag_is(bc, recv, tag, span);
            }
            ("unwrap_or", Type::Enum(eid)) if args.len() == 1 => {
                let success = u32::from(matches!(self.check.expr_types.get(&base.id), Some(Ty::Option(_))));
                let elem = self.module.enums[eid.index()].variants[success as usize].payload[0].clone();
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(recv), span });
                let default = self.lower_expr(bc, &args[0].value);
                let fallback = bc.new_temp(elem.clone(), span);
                bc.emit(Statement::Assign { place: Place::local(fallback), rvalue: Rvalue::Use(default), span });
                let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
                let cond = bc.value(Type::Bool, Rvalue::BinaryOp {
                    lhs: tag, op: BinOp::Eq, rhs: Operand::Const(ConstValue::U32(success)),
                }, span);
                return bc.select_operand(elem, cond, span,
                    |bc| self.read_place_op(&bc.func, Place::local(tmp).downcast(success).field(0)),
                    |bc| self.read_place_op(&bc.func, Place::local(fallback)));
            }
            ("expect" | "unwrap", Type::Enum(eid)) => {
                let eid = *eid;
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(recv),
                    span,
                });
                let is_res = self.module.enums[eid.index()]
                    .variants
                    .first()
                    .is_some_and(|v| v.name == "Ok");
                let ok_tag = if is_res { 0u32 } else { 1u32 };
                let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(Type::Unit);
                let tag = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tag),
                    rvalue: Rvalue::EnumTag(Place::local(tmp)),
                    span,
                });
                let ok_bb = bc.func.add_block();
                let trap_bb = bc.func.add_block();
                let out = bc.new_temp(ok_ty, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag)),
                    targets: vec![(ok_tag as u64, ok_bb)],
                    otherwise: trap_bb,
                    span,
                });
                bc.cur_block = trap_bb;
                self.panic_with_cleanup(bc, span);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, Place::local(tmp).downcast(ok_tag).field(0))),
                    span,
                });
                return self.read_place_op(&bc.func, Place::local(out));
            }
            _ => {}
        }

        self.unsupported_value(span, &format!("unsupported method `{method}`"))
    }
}
