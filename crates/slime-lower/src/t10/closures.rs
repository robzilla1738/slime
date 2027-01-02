use super::*;

/// Borrowed closure signature bundle shared across value lowering and fat-pointer call emission.
#[derive(Clone, Copy)]
pub(in crate::mir_lower) struct ClosureSig<'a> {
    pub kind: ClosureKind,
    pub params: &'a [(ParamMode, Ty)],
    pub ret: &'a Ty,
}

impl<'a> MirLowerCtx<'a> {
    /// Emits a `FatPtrCall` for a stored closure using either a materialized place or a consumed operand.
    pub(in crate::mir_lower) fn emit_closure_call(
        &mut self,
        bc: &mut BodyCtx,
        sig: ClosureSig<'_>,
        recv_src: Result<Place, Operand>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let slot_params: Vec<Type> = sig
            .params
            .iter()
            .map(|(m, t)| {
                let inner = self.lower_checked_ty(t);
                abi_param_ty(&self.module, *m, inner)
            })
            .collect();
        let slot_ret = self.lower_checked_ty(sig.ret);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );
        let consumes = sig.kind == ClosureKind::FnOnce;
        let stub = self.ensure_fat_call_stub(fat_sid, slot, &slot_params, &slot_ret, consumes);
        let recv = match recv_src {
            Ok(place) => self.copy_carrier(bc, &place, fat_sid, span),
            Err(op) => op,
        };
        let mut call_args = Vec::with_capacity(1 + args.len());
        call_args.push(recv);
        call_args.extend(self.lower_function_arguments(bc, &slot_params, args, span));
        self.emit_direct_call(bc, stub, call_args, span)
    }

    /// Lowers `Shared.new(val)`, `Box.new(val)`, `s.clone()`, `s.get()`, `s.ref_count()`,
    /// `dyn Trait` / `Box<dyn Trait>` method dispatch, and callable struct fields (`btn.on_click(x)`).
    pub(in crate::mir_lower) fn lower_t10_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        if let Ty::Named(did, ref sargs) = base_chk {
            let has_method = self.resolve_method_def_id(did, method, call_hir_id).is_some();
            if !has_method {
                let found_field = self.hir.structs.get(&did).and_then(|s| {
                    s.fields.iter().enumerate().find(|(_, f)| f.name == method).and_then(|(i, f)| {
                        let fty = slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, &f.ty), sargs);
                        match fty {
                            Ty::Closure { kind, params, ret, .. } => Some((i as u32, false, kind, params, ret)),
                            Ty::Box(inner) => match *inner {
                                Ty::Closure { kind, params, ret, .. } => Some((i as u32, true, kind, params, ret)),
                                _ => None,
                            },
                            _ => None,
                        }
                    })
                });
                if let Some((fi, is_boxed, kind, params, ret)) = found_field {
                    let consumes = kind == ClosureKind::FnOnce;
                    let mutable = kind == ClosureKind::FnMut || (is_boxed && consumes);
                    let base_place = self.materialize_place(bc, base, mutable, span);
                    let field_place = base_place.field(fi);
                    let recv_src = if is_boxed {
                        if consumes {
                            let box_ty = self.place_ty(&bc.func, &field_place);
                            let Type::Table(etid) = box_ty else {
                                return Some(self.unsupported_value(span, "expected boxed FnOnce storage"));
                            };
                            let inner_ty = self.module.table_types[etid.index()].elem_ty.clone();
                            let (_, tid) = self.buffer_for_elem(inner_ty.clone());
                            let handle = bc.value(
                                Type::Handle(tid),
                                Rvalue::TableHandleAt {
                                    table: field_place.clone(),
                                    dense_index: Operand::Const(ConstValue::U32(0)),
                                },
                                span,
                            );
                            let out = bc.new_temp(inner_ty, span);
                            bc.emit(Statement::TableTake {
                                table: field_place,
                                handle,
                                swap: true,
                                dst: Place::local(out),
                                span,
                            });
                            Err(Operand::Move(Place::local(out)))
                        } else {
                            let view = self.buffer_view(bc, field_place, mutable, span);
                            let idx0 = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                            Ok(Place::local(view).index(idx0))
                        }
                    } else {
                        Ok(field_place)
                    };
                    return Some(self.emit_closure_call(
                        bc,
                        ClosureSig { kind, params: &params, ret: &ret },
                        recv_src,
                        args,
                        span,
                    ));
                }
            }
        }
        let base_chk = match base_chk {
            Ty::View(inner) | Ty::MutView(inner)
                if matches!(inner.as_ref(), Ty::Box(_) | Ty::Shared(_) | Ty::Weak(_) | Ty::OnceLock(_)) =>
            {
                *inner
            }
            other => other,
        };
        if let Some(op) = self.lower_once_lock_method(bc, base, &base_chk, method, args, call_hir_id, span) {
            return Some(op);
        }
        if let (Ty::Closure { kind: ClosureKind::Fn | ClosureKind::FnMut, params: p_chk, ret: r_chk, .. }, "clone") = (&base_chk, method) {
            if args.is_empty() {
                let slot_params: Vec<Type> = p_chk
                    .iter()
                    .map(|(m, t)| {
                        let inner = self.lower_checked_ty(t);
                        abi_param_ty(&self.module, *m, inner)
                    })
                    .collect();
                let slot_ret = self.lower_checked_ty(r_chk);
                let fat_sid = self.ensure_closure_struct(slot_params, slot_ret);
                let stub = self.ensure_fat_clone_stub(fat_sid);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, fat_sid, span);
                return Some(self.emit_direct_call(bc, stub, vec![recv], span));
            }
        }
        match (&base_chk, method) {
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Shared(_)) && args.len() == 1 => {
                let val_op = self.lower_expr(bc, &args[0].value);
                mark_moved_expr(bc, &args[0].value);
                let inner_ty = self.operand_ty(&bc.func, &val_op);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let stub = self.ensure_shared_stub(&inner_ty, SharedOp::New);
                let dst = bc.new_temp(Type::Struct(sid), span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![val_op],
                    dst: Some(Place::local(dst)),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(self.read_place_op(&bc.func, Place::local(dst)))
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::BoxDyn(_)) && args.len() == 1 => {
                let call_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                if let Some(Ty::Box(elem_chk)) = call_ty {
                    let elem = self.lower_checked_ty(&elem_chk);
                    let (etid, tid) = self.buffer_for_elem(elem.clone());
                    let tmp = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::TableNew {
                            table_id: tid,
                            capacity: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    let val = self.lower_expr_coerced(bc, &args[0].value, &elem, span);
                    mark_moved_expr(bc, &args[0].value);
                    let _ = bc.value(
                        Type::Handle(tid),
                        Rvalue::TableInsert {
                            table: Place::local(tmp),
                            value: val,
                        },
                        span,
                    );
                    return Some(Operand::Move(Place::local(tmp)));
                }
                let Some(Ty::BoxDyn(trait_id)) = call_ty else {
                    return Some(Operand::Const(ConstValue::Unit));
                };
                Some(self.lower_dyn_coerce(bc, &args[0].value, trait_id, true, span))
            }
            (Ty::Box(inner_chk), "get" | "get_mut") if args.is_empty() => {
                let mutable = method == "get_mut";
                let box_place = self.materialize_place(bc, base, mutable, span);
                let view = self.buffer_view(bc, box_place, mutable, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let inner_ty = self.lower_checked_ty(inner_chk);
                if !mutable && self.module.is_type_copy(&inner_ty) {
                    Some(self.read_place_op(&bc.func, elem_place))
                } else {
                    let ref_ty = Type::Ref {
                        mutable,
                        inner: Box::new(inner_ty),
                    };
                    let rtmp = bc.new_temp(ref_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(rtmp),
                        rvalue: Rvalue::Borrow { mutable, place: elem_place },
                        span,
                    });
                    Some(Operand::Move(Place::local(rtmp)))
                }
            }
            (Ty::Box(inner_chk), "replace" | "set") if args.len() == 1 => {
                let box_place = self.materialize_place(bc, base, true, span);
                let view = self.buffer_view(bc, box_place, true, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let inner_ty = self.lower_checked_ty(inner_chk);
                let val = self.lower_expr(bc, &args[0].value);
                mark_moved_expr(bc, &args[0].value);
                let swap_tmp = bc.new_temp(inner_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(swap_tmp),
                    rvalue: Rvalue::Use(val),
                    span,
                });
                bc.emit(Statement::Swap {
                    a: elem_place,
                    b: Place::local(swap_tmp),
                    span,
                });
                if method == "replace" {
                    Some(Operand::Move(Place::local(swap_tmp)))
                } else {
                    bc.emit(Statement::Drop {
                        place: Place::local(swap_tmp),
                        span,
                    });
                    Some(Operand::Const(ConstValue::Unit))
                }
            }
            (Ty::Box(inner_chk), "into_inner") if args.is_empty() => {
                let raw_place = self.materialize_place(bc, base, true, span);
                let box_ty = self.place_ty(&bc.func, &raw_place);
                let owned_tmp = bc.new_temp(box_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(owned_tmp),
                    rvalue: Rvalue::Use(Operand::Move(raw_place)),
                    span,
                });
                let box_place = Place::local(owned_tmp);
                mark_moved_expr(bc, base);
                let inner_ty = self.lower_checked_ty(inner_chk);
                let (_, tid) = self.buffer_for_elem(inner_ty.clone());
                let idx0 = Operand::Const(ConstValue::U32(0));
                let handle = bc.value(
                    Type::Handle(tid),
                    Rvalue::TableHandleAt {
                        table: box_place.clone(),
                        dense_index: idx0,
                    },
                    span,
                );
                let out = bc.new_temp(inner_ty, span);
                bc.emit(Statement::TableTake {
                    table: box_place,
                    handle,
                    swap: true,
                    dst: Place::local(out),
                    span,
                });
                Some(Operand::Move(Place::local(out)))
            }
            (Ty::Shared(inner_chk), "clone" | "get" | "ref_count" | "downgrade") if args.is_empty() => {
                let inner_ty = self.lower_checked_ty(inner_chk);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let (op, ret_ty) = match method {
                    "clone" => (SharedOp::Clone, Type::Struct(sid)),
                    "get" => {
                        let rty = if self.module.is_type_copy(&inner_ty) {
                            inner_ty.clone()
                        } else {
                            Type::Ref {
                                mutable: false,
                                inner: Box::new(inner_ty.clone()),
                            }
                        };
                        (SharedOp::Get, rty)
                    }
                    "downgrade" => {
                        let wid = self.ensure_weak_struct(inner_ty.clone());
                        (SharedOp::WeakDowngrade, Type::Struct(wid))
                    }
                    _ => (SharedOp::RefCount, Type::U64),
                };
                let stub = self.ensure_shared_stub(&inner_ty, op);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, sid, span);
                let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![recv],
                    dst: dst.map(Place::local),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(
                    dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
                        .unwrap_or(Operand::Const(ConstValue::Unit)),
                )
            }
            (Ty::Weak(inner_chk), "clone" | "strong_count" | "weak_count" | "upgrade") if args.is_empty() => {
                let inner_ty = self.lower_checked_ty(inner_chk);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let wid = self.ensure_weak_struct(inner_ty.clone());
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, wid, span);
                if method == "upgrade" {
                    let stub = self.ensure_shared_stub(&inner_ty, SharedOp::WeakUpgrade);
                    let handle_tmp = bc.new_temp(Type::U64, span);
                    let call_next = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(stub),
                        args: vec![recv],
                        dst: Some(Place::local(handle_tmp)),
                        next: call_next,
                        span,
                    });
                    bc.cur_block = call_next;
                    let eid = self.ensure_option_enum(Type::Struct(sid));
                    let out = bc.new_temp(Type::Enum(eid), span);
                    let alive = bc.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Ne,
                            lhs: Operand::copy_local(handle_tmp),
                            rhs: Operand::Const(ConstValue::U64(0)),
                        },
                        span,
                    );
                    let some_bb = bc.func.add_block();
                    let none_bb = bc.func.add_block();
                    let join_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                        cond: alive,
                        then_block: some_bb,
                        else_block: none_bb,
                        span,
                    });
                    bc.cur_block = some_bb;
                    let sh_tmp = bc.new_temp(Type::Struct(sid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(sh_tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Struct(sid),
                            operands: vec![Operand::copy_local(handle_tmp)],
                        },
                        span,
                    });
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                            operands: vec![Operand::Move(Place::local(sh_tmp))],
                        },
                        span,
                    });
                    bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = none_bb;
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = join_bb;
                    return Some(Operand::Move(Place::local(out)));
                }
                let (op, ret_ty) = match method {
                    "clone" => (SharedOp::WeakClone, Type::Struct(wid)),
                    "strong_count" => (SharedOp::WeakStrongCount, Type::U64),
                    _ => (SharedOp::WeakWeakCount, Type::U64),
                };
                let stub = self.ensure_shared_stub(&inner_ty, op);
                let dst = bc.new_temp(ret_ty, span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![recv],
                    dst: Some(Place::local(dst)),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(self.read_place_op(&bc.func, Place::local(dst)))
            }
            (Ty::DynTrait(tid) | Ty::BoxDyn(tid), _) => {
                let owned = matches!(base_chk, Ty::BoxDyn(_));
                let tr = self.hir.traits.get(tid)?.clone();
                let mi = tr.methods.iter().position(|mid| self.hir.fns[mid].name == method)?;
                let (slot_params, slot_ret) = self.trait_method_sig(*tid, mi);
                let slot = self.alloc_slot(
                    SlotKey::TraitMethod { trait_id: *tid, method_idx: mi },
                    slot_params.clone(),
                    slot_ret.clone(),
                );
                let fat_sid = self.ensure_fat_struct(*tid, owned);
                let stub = self.ensure_fat_call_stub(fat_sid, slot, &slot_params, &slot_ret, false);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, fat_sid, span);
                let mut call_args = Vec::with_capacity(1 + args.len());
                call_args.push(recv);
                call_args.extend(self.lower_function_arguments(bc, &slot_params, args, span));
                Some(self.emit_direct_call(bc, stub, call_args, span))
            }
            _ => None,
        }
    }

    /// Lowers a stored/returned closure literal into a heap fat pointer (`Fn`/`FnMut`/`FnOnce`).
    pub(in crate::mir_lower) fn lower_closure_value(
        &mut self,
        bc: &mut BodyCtx,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        body: &HirExpr,
        sig: ClosureSig<'_>,
        span: MirSpan,
    ) -> Operand {
        self.lower_closure_value_inner(bc, params, body, sig, false, span)
    }

    /// Lowers a closure literal into a heap fat pointer, optionally borrowing
    /// captures in place when the closure only lives for a synchronous call.
    pub(in crate::mir_lower) fn lower_closure_value_inner(
        &mut self,
        bc: &mut BodyCtx,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        body: &HirExpr,
        sig: ClosureSig<'_>,
        borrow_caps: bool,
        span: MirSpan,
    ) -> Operand {
        let kind = sig.kind;
        let param_chk = sig.params;
        let ret_chk = sig.ret;
        let slot_params: Vec<Type> = param_chk
            .iter()
            .map(|(m, t)| {
                let inner = self.lower_checked_ty(t);
                abi_param_ty(&self.module, *m, inner)
            })
            .collect();
        let slot_ret = self.lower_checked_ty(ret_chk);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );

        let mut bound: Vec<HirLocal> = Vec::new();
        for (_, pat, _) in params {
            collect_pattern_locals(pat, &mut bound);
        }
        let mut free_hls: Vec<HirLocal> = Vec::new();
        collect_free_locals_expr(body, &bound, &mut free_hls);
        let mut_free_hls = self.check.mutable_captures(self.hir, body, &bound);

        // Pack captured outer locals into a dedicated env struct. Escaping closures
        // snapshot Copy values and move owned values; synchronous borrowed closures
        // borrow mutable and non-Copy captures so caller state stays intact.
        let mut env_fields: Vec<FieldDef> = Vec::new();
        let mut env_ops: Vec<Operand> = Vec::new();
        let mut cap_entries: Vec<(HirLocal, Type, bool, bool)> = Vec::new();
        for hl in &free_hls {
            let Some(&outer_ml) = bc.locals.get(hl) else { continue };
            let mut outer_place = Place::local(outer_ml);
            if bc.is_ref_param.get(&outer_ml).copied().unwrap_or(false) {
                outer_place = outer_place.deref();
            }
            let cty = self.place_ty(&bc.func, &outer_place);
            let is_mut_cap = mut_free_hls.contains(hl);
            let is_copy = self.module.is_type_copy(&cty);
            if borrow_caps && (is_mut_cap || !is_copy) {
                let ref_ty = Type::Ref { mutable: is_mut_cap, inner: Box::new(cty.clone()) };
                let rtmp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rtmp),
                    rvalue: Rvalue::Borrow { mutable: is_mut_cap, place: outer_place },
                    span,
                });
                let op = if is_mut_cap {
                    Operand::Move(Place::local(rtmp))
                } else {
                    Operand::Copy(Place::local(rtmp))
                };
                env_fields.push(FieldDef {
                    name: format!("c{}", env_ops.len()),
                    ty: ref_ty,
                    span,
                    default_value: None,
                });
                env_ops.push(op);
                cap_entries.push((*hl, cty, true, is_mut_cap));
                continue;
            }
            let op = if is_copy {
                Operand::Copy(outer_place)
            } else {
                let v = self.read_place_op(&bc.func, outer_place);
                bc.moved_owned.insert(outer_ml);
                v
            };
            let frozen_ml = bc.value_local(op, cty.clone(), span);
            let frozen = if is_copy {
                Operand::Copy(Place::local(frozen_ml))
            } else {
                Operand::Move(Place::local(frozen_ml))
            };
            env_fields.push(FieldDef {
                name: format!("c{}", env_ops.len()),
                ty: cty.clone(),
                span,
                default_value: None,
            });
            env_ops.push(frozen);
            cap_entries.push((*hl, cty, false, is_mut_cap));
        }

        let env_is_empty = env_ops.is_empty();
        let env_has_ref = env_fields.iter().any(|f| matches!(f.ty, Type::Ref { .. }));
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Env_{}", self.synth_counter),
            fields: env_fields,
            is_copy: env_is_empty,
            is_world: false,
            span,
        });
        if env_has_ref {
            self.module.view_structs.insert(env_sid);
        }
        let env_ty = Type::Struct(env_sid);
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(env_sid),
                operands: env_ops,
            },
            span,
        });

        let env_is_mut = kind == ClosureKind::FnMut || !mut_free_hls.is_empty();
        let consume_env_by_val = kind == ClosureKind::FnOnce && !borrow_caps && !env_is_empty && !env_has_ref;
        let wrap_name = format!("__closure_call_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut wfn = Function::new(wrap_name, slot_ret.clone(), span);
        let env_param = wfn.add_param(
            "env",
            if consume_env_by_val {
                env_ty.clone()
            } else {
                Type::Ref { mutable: env_is_mut, inner: Box::new(env_ty.clone()) }
            },
            !consume_env_by_val,
            span,
        );
        let entry = wfn.add_block();
        wfn.entry_block = entry;
        let mut wbc = BodyCtx::empty(wfn, entry);
        if !consume_env_by_val {
            wbc.is_ref_param.insert(env_param, true);
        }
        wbc.owned_scopes.push(Vec::new());
        for (i, pty) in slot_params.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            let pname = params
                .get(i)
                .and_then(|(_, p, _)| match &p.kind {
                    slime_hir::HirPatternKind::Binding { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("_p{i}"));
            let ml = wbc.func.add_param(pname, pty.clone(), is_ref, span);
            if is_ref {
                wbc.is_ref_param.insert(ml, true);
            }
            if let Some((_, pat, _)) = params.get(i) {
                if let slime_hir::HirPatternKind::Binding { local, .. } = &pat.kind {
                    wbc.locals.insert(*local, ml);
                }
            }
        }
        // Alias captured HIR locals to fields of `*env` (or unpack owned locals when `FnOnce` consumes env by value).
        for (fi, (hl, cty, is_borrowed_ref, is_mut_cap)) in cap_entries.iter().enumerate() {
            if consume_env_by_val {
                let fp = Place::local(env_param).field(fi as u32);
                let val_op = self.read_place_op(&wbc.func, fp);
                let cml = wbc.func.add_local(format!("_cap_{fi}"), cty.clone(), *is_mut_cap, span);
                wbc.emit(Statement::Assign {
                    place: Place::local(cml),
                    rvalue: Rvalue::Use(val_op),
                    span,
                });
                track_owned_local(&self.module, &mut wbc, cml);
                wbc.locals.insert(*hl, cml);
                continue;
            }
            let mut_cap = env_is_mut && *is_mut_cap;
            let field_place = Place::local(env_param).deref().field(fi as u32);
            let ref_ty = Type::Ref { mutable: mut_cap, inner: Box::new(cty.clone()) };
            let rml = wbc.new_temp(ref_ty, span);
            let borrow_target = if *is_borrowed_ref { field_place.deref() } else { field_place };
            wbc.emit(Statement::Assign {
                place: Place::local(rml),
                rvalue: Rvalue::Borrow { mutable: mut_cap, place: borrow_target },
                span,
            });
            wbc.is_ref_param.insert(rml, true);
            wbc.locals.insert(*hl, rml);
        }
        let body_val = self.lower_expr_coerced(
            &mut wbc,
            body,
            &slot_ret,
            span,
        );
        if !wbc.terminated {
            mark_moved_expr(&mut wbc, body);
            self.emit_pop_owned_scope(&mut wbc, span);
            wbc.func.block_mut(wbc.cur_block).set_term(Terminator::Return {
                value: if slot_ret == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    body_val
                },
                span,
            });
        }
        wbc.func.needs = self.helper_needs(&wbc.func);
        let wrap_fid = self.module.add_function(wbc.func);

        let mut methods: Vec<FuncId> = Vec::with_capacity(slot as usize + 1);
        for s in 0..slot {
            methods.push(self.ensure_slot_trap_fn(s));
        }
        methods.push(wrap_fid);
        let drop_fn = if env_is_empty {
            None
        } else if t10_owned_contains(&self.module, &env_ty) || self.module.type_needs_drop(&env_ty) {
            let env_fields: Vec<(u32, Type)> = self.module.structs[env_sid.index()]
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| (i as u32, f.ty.clone()))
                .collect();
            let idx = self.synth_counter;
            self.synth_counter += 1;
            let mut f = Function::new(format!("__t10_env_drop_{idx}"), Type::Unit, span);
            let p_ml = f.add_param(
                "p",
                Type::Ref { mutable: true, inner: Box::new(env_ty.clone()) },
                true,
                span,
            );
            let bb = f.add_block();
            f.entry_block = bb;
            let mut dbc = BodyCtx::empty(f, bb);
            dbc.is_ref_param.insert(p_ml, true);
            for (fi, fty) in env_fields {
                let fp = Place::local(p_ml).deref().field(fi);
                if t10_owned_contains(&self.module, &fty) {
                    self.emit_t10_drop_place(&mut dbc, fp.clone(), &fty, span);
                }
                if self.module.type_needs_drop(&fty) {
                    dbc.emit(Statement::Drop { place: fp, span });
                }
            }
            if !dbc.terminated {
                dbc.func.block_mut(dbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
            }
            Some(self.module.add_function(dbc.func))
        } else {
            None
        };
        let vt_id = self.module.add_vtable(VtableDef {
            id: VtableId(0),
            concrete_ty: env_ty.clone(),
            drop_fn,
            methods,
        });
        if !env_has_ref && self.is_copy_env_type(&env_ty) {
            self.module.copy_env_vtables.insert(vt_id);
        }
        let dst = bc.new_temp(Type::Struct(fat_sid), span);
        // Always route through FatPtrMake so shake keeps/remaps `vt_id`;
        // backends emit data word `0` with zero allocation for empty no-drop envs.
        let make_fid = self.ensure_fat_make_stub(fat_sid, vt_id, &env_ty, true);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(make_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }

    /// Packages a pre-bound callback `(cb_fid, extra_args)` into a `Fn`/`FnMut`/`FnOnce` fat pointer.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::mir_lower) fn wrap_callback_as_closure(
        &mut self,
        bc: &mut BodyCtx,
        cb_fid: FuncId,
        extra_args: Vec<Operand>,
        slot_params: Vec<Type>,
        slot_ret: Type,
        allow_mut_cap: bool,
        allow_refs: bool,
        span: MirSpan,
    ) -> Operand {
        let cap_tys: Vec<Type> = extra_args.iter().map(|op| self.operand_ty(&bc.func, op)).collect();
        let has_mut_ref = cap_tys.iter().any(|t| matches!(t, Type::Ref { mutable: true, .. }));
        let has_any_ref = cap_tys.iter().any(|t| matches!(t, Type::Ref { .. }));
        if has_mut_ref && !allow_mut_cap {
            self.diagnostics.push(
                slime_diagnostics::Diagnostic::error("`Fn` closure cannot mutably capture a local")
                    .with_code("E0405")
                    .with_primary(
                        slime_diagnostics::Span::new(
                            slime_diagnostics::FileId(span.file),
                            span.start,
                            span.end,
                        ),
                        "use `FnMut(...)` for mutable captures",
                    ),
            );
            return Operand::Const(ConstValue::Unit);
        }
        if has_any_ref && !allow_refs {
            return self.unsupported_value(
                span,
                "a closure borrowing a local cannot escape as a stored closure; annotate it with `Fn`/`FnMut`/`FnOnce` or pass it inline",
            );
        }
        let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );
        let env_is_empty = extra_args.is_empty();
        let env_fields: Vec<FieldDef> = cap_tys
            .iter()
            .enumerate()
            .map(|(i, ty)| FieldDef {
                name: format!("c{i}"),
                ty: ty.clone(),
                span,
                default_value: None,
            })
            .collect();
        let env_ops: Vec<Operand> = extra_args
            .into_iter()
            .zip(&cap_tys)
            .map(|(op, ty)| {
                let frozen_ml = bc.value_local(op, ty.clone(), span);
                if matches!(ty, Type::Ref { mutable: true, .. }) || !self.module.is_type_copy(ty) {
                    Operand::Move(Place::local(frozen_ml))
                } else {
                    Operand::Copy(Place::local(frozen_ml))
                }
            })
            .collect();
        let env_has_ref = env_fields.iter().any(|f| matches!(f.ty, Type::Ref { .. }));
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Env_{}", self.synth_counter),
            fields: env_fields,
            is_copy: env_is_empty,
            is_world: false,
            span,
        });
        if env_has_ref {
            self.module.view_structs.insert(env_sid);
        }
        let env_ty = Type::Struct(env_sid);
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(env_sid), operands: env_ops },
            span,
        });
        let wrap_name = format!("__closure_call_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut wfn = Function::new(wrap_name, slot_ret.clone(), span);
        let env_param = wfn.add_param(
            "env",
            Type::Ref { mutable: has_mut_ref, inner: Box::new(env_ty.clone()) },
            true,
            span,
        );
        let entry = wfn.add_block();
        wfn.entry_block = entry;
        let mut wbc = BodyCtx::empty(wfn, entry);
        wbc.is_ref_param.insert(env_param, true);
        let mut call_args = Vec::with_capacity(slot_params.len() + cap_tys.len());
        for (i, pty) in slot_params.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            let ml = wbc.func.add_param(format!("_p{i}"), pty.clone(), is_ref, span);
            if is_ref {
                wbc.is_ref_param.insert(ml, true);
            }
            call_args.push(self.read_place_op(&wbc.func, Place::local(ml)));
        }
        for (fi, cty) in cap_tys.iter().enumerate() {
            let fp = Place::local(env_param).deref().field(fi as u32);
            if matches!(cty, Type::Ref { mutable: true, .. }) {
                let re = wbc.new_temp(cty.clone(), span);
                wbc.emit(Statement::Assign {
                    place: Place::local(re),
                    rvalue: Rvalue::Borrow { mutable: true, place: fp.deref() },
                    span,
                });
                call_args.push(Operand::Move(Place::local(re)));
            } else {
                call_args.push(self.read_place_op(&wbc.func, fp));
            }
        }
        let body_val = self.emit_direct_call(&mut wbc, cb_fid, call_args, span);
        if !wbc.terminated {
            wbc.func.block_mut(wbc.cur_block).set_term(Terminator::Return {
                value: if slot_ret == Type::Unit { Operand::Const(ConstValue::Unit) } else { body_val },
                span,
            });
        }
        wbc.func.needs = self.helper_needs(&wbc.func);
        let wrap_fid = self.module.add_function(wbc.func);
        let mut methods: Vec<FuncId> = Vec::with_capacity(slot as usize + 1);
        for s in 0..slot {
            methods.push(self.ensure_slot_trap_fn(s));
        }
        methods.push(wrap_fid);
        let vt_id = self.module.add_vtable(VtableDef {
            id: VtableId(0),
            concrete_ty: env_ty.clone(),
            drop_fn: None,
            methods,
        });
        if !env_has_ref && self.is_copy_env_type(&env_ty) {
            self.module.copy_env_vtables.insert(vt_id);
        }
        let dst = bc.new_temp(Type::Struct(fat_sid), span);
        let make_fid = self.ensure_fat_make_stub(fat_sid, vt_id, &env_ty, true);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(make_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }

    /// Packages a first-class function pointer (`Type::Func`) into a `Fn`/`FnMut`/`FnOnce` fat pointer.
    pub(in crate::mir_lower) fn wrap_func_value_as_closure(
        &mut self,
        bc: &mut BodyCtx,
        fn_op: Operand,
        slot_params: Vec<Type>,
        slot_ret: Type,
        span: MirSpan,
    ) -> Operand {
        let fn_ty = self.operand_ty(&bc.func, &fn_op);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Env_{}", self.synth_counter),
            fields: vec![FieldDef { name: "fp".into(), ty: fn_ty.clone(), span, default_value: None }],
            is_copy: true,
            is_world: false,
            span,
        });
        let env_ty = Type::Struct(env_sid);
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(env_sid), operands: vec![fn_op] },
            span,
        });
        let wrap_name = format!("__closure_call_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut wfn = Function::new(wrap_name, slot_ret.clone(), span);
        let env_param = wfn.add_param(
            "env",
            Type::Ref { mutable: false, inner: Box::new(env_ty.clone()) },
            true,
            span,
        );
        let entry = wfn.add_block();
        wfn.entry_block = entry;
        let mut wbc = BodyCtx::empty(wfn, entry);
        wbc.is_ref_param.insert(env_param, true);
        let mut call_args = Vec::with_capacity(slot_params.len());
        for (i, pty) in slot_params.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            let ml = wbc.func.add_param(format!("_p{i}"), pty.clone(), is_ref, span);
            if is_ref {
                wbc.is_ref_param.insert(ml, true);
            }
            call_args.push(self.read_place_op(&wbc.func, Place::local(ml)));
        }
        let target = self.read_place_op(&wbc.func, Place::local(env_param).deref().field(0));
        let dst = (slot_ret != Type::Unit).then(|| wbc.new_temp(slot_ret.clone(), span));
        let next_bb = wbc.func.add_block();
        wbc.func.block_mut(wbc.cur_block).set_term(Terminator::Call {
            callee: target,
            args: call_args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        wbc.cur_block = next_bb;
        let body_val = dst
            .map(|l| self.read_place_op(&wbc.func, Place::local(l)))
            .unwrap_or(Operand::Const(ConstValue::Unit));
        wbc.func.block_mut(wbc.cur_block).set_term(Terminator::Return { value: body_val, span });
        let wrap_fid = self.module.add_function(wbc.func);
        let mut methods: Vec<FuncId> = Vec::with_capacity(slot as usize + 1);
        for s in 0..slot {
            methods.push(self.ensure_slot_trap_fn(s));
        }
        methods.push(wrap_fid);
        let vt_id = self.module.add_vtable(VtableDef {
            id: VtableId(0),
            concrete_ty: env_ty.clone(),
            drop_fn: None,
            methods,
        });
        self.module.copy_env_vtables.insert(vt_id);
        let dst_fat = bc.new_temp(Type::Struct(fat_sid), span);
        let make_fid = self.ensure_fat_make_stub(fat_sid, vt_id, &env_ty, true);
        let next_fat = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(make_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(dst_fat)),
            next: next_fat,
            span,
        });
        bc.cur_block = next_fat;
        self.read_place_op(&bc.func, Place::local(dst_fat))
    }

    /// Lowers calling a stored `Fn` / `FnMut` / `FnOnce` value via `FatPtrCall`.
    pub(in crate::mir_lower) fn lower_closure_call(
        &mut self,
        bc: &mut BodyCtx,
        callee: &HirExpr,
        sig: ClosureSig<'_>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let recv_src = if sig.kind == ClosureKind::FnOnce {
            let v = self.lower_expr(bc, callee);
            mark_moved_expr(bc, callee);
            Err(v)
        } else {
            Ok(self.materialize_place(bc, callee, sig.kind == ClosureKind::FnMut, span))
        };
        self.emit_closure_call(bc, sig, recv_src, args, span)
    }

    /// Lowers a direct operator-trait call (`Add`, `Sub`, `Mul`, `Div`, `Neg`, `Index`).
    pub(in crate::mir_lower) fn lower_op_trait_call(
        &mut self,
        bc: &mut BodyCtx,
        call_hir_id: HirId,
        recv_expr: &HirExpr,
        extra_args: &[&HirExpr],
        method: &str,
        span: MirSpan,
    ) -> Option<Operand> {
        let &trait_id = self.check.call_trait_ids.get(&call_hir_id)?;
        let recv_chk = self
            .check
            .expr_types
            .get(&recv_expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        let Ty::Named(did, _) = recv_chk else { return None };
        let fn_id = self
            .hir
            .all_trait_impl_methods
            .get(&(did, method.to_owned()))?
            .iter()
            .find(|c| c.trait_id == trait_id)
            .map(|c| c.fn_id)?;
        let fid = self.lookup_func(&fn_id)?;
        let sig_params: Vec<Type> = self.module.functions[fid.index()]
            .locals[..self.module.functions[fid.index()].param_count]
            .iter()
            .map(|l| l.ty.clone())
            .collect();
        let mut call_args = Vec::with_capacity(1 + extra_args.len());
        let mut wv = HashMap::new();
        let (_, r_op, _) = self.lower_call_operand(
            bc,
            recv_expr,
            ParamMode::Read,
            sig_params.first(),
            None,
            &mut wv,
            None,
            None,
            span,
        );
        call_args.push(r_op);
        for (i, arg) in extra_args.iter().enumerate() {
            let expected = sig_params.get(i + 1);
            let (_, a_op, _) = self.lower_call_operand(
                bc,
                arg,
                ParamMode::Read,
                expected,
                None,
                &mut wv,
                None,
                None,
                span,
            );
            call_args.push(a_op);
        }
        Some(self.emit_direct_call(bc, fid, call_args, span))
    }
}
