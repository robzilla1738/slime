use super::*;

impl<'a> MirLowerCtx<'a> {

    /// Lowers static constructors & instance methods on `AtomicU64`, `AtomicBool`, `Chan<T>`, and `Lock<T>`.
    pub(crate) fn lower_net_wait(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let listener = self.lower_expr(bc, &args[0].value);
        let conns_chk = self
            .check
            .expr_types
            .get(&args[1].value.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            .unwrap_or_else(|| {
                Ty::VecList(Box::new(Ty::BuiltinHandle(
                    slime_check::ty::HandleKind::TcpStream,
                )))
            });
        let conns_ty = self.lower_checked_ty(&conns_chk);
        let conns_place = self.lower_place(bc, &args[1].value).unwrap_or_else(|| {
            let v = self.lower_expr(bc, &args[1].value);
            let t = bc.new_temp(conns_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(t),
                rvalue: Rvalue::Use(v),
                span,
            });
            Place::local(t)
        });
        let conns_ref_ty = Type::Ref {
            mutable: false,
            inner: Box::new(conns_ty),
        };
        let conns_rp = bc.new_temp(conns_ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(conns_rp),
            rvalue: Rvalue::Borrow {
                mutable: false,
                place: conns_place,
            },
            span,
        });
        let chan_h = self.lower_expr(bc, &args[2].value);
        let elem_chk = match self
            .check
            .expr_types
            .get(&args[2].value.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
        {
            Some(Ty::Chan(inner)) => *inner,
            _ => Ty::Unit,
        };
        let elem_ty = self.lower_checked_ty(&elem_chk);
        let raw_dl = self.lower_expr(bc, &args[3].value);
        let dl = self.coerce_u64(bc, raw_dl, span);

        let stream_slot = bc.new_temp(Type::U64, span);
        bc.emit(Statement::Assign {
            place: Place::local(stream_slot),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span,
        });
        let stream_ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(Type::U64),
        };
        let stream_rp = bc.new_temp(stream_ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(stream_rp),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(stream_slot),
            },
            span,
        });

        let usize_ty = self.lower_checked_ty(&Ty::Int(slime_check::ty::IntTy::Usize));
        let (ready_etid, ready_tbl_id) = self.buffer_for_elem(usize_ty);
        let ready_ty = Type::Table(ready_etid);
        let ready_slot = bc.new_temp(ready_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(ready_slot),
            rvalue: Rvalue::TableNew {
                table_id: ready_tbl_id,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
            span,
        });
        let ready_ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(ready_ty),
        };
        let ready_rp = bc.new_temp(ready_ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(ready_rp),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(ready_slot),
            },
            span,
        });

        let msg_slot = self.alloc_chan_slot(bc, &elem_chk, &elem_ty, span);
        let msg_ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(elem_ty.clone()),
        };
        let msg_rp = bc.new_temp(msg_ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(msg_rp),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(msg_slot),
            },
            span,
        });

        let key = format!("__conc_net_wait_{}", Self::chan_stub_suffix(&elem_ty));
        let fid = self.get_or_add_conc_stub(
            key,
            vec![
                ("l", Type::U64, false),
                ("cs", conns_ref_ty, false),
                ("ch", Type::U64, false),
                ("dl", Type::U64, false),
                ("os", stream_ref_ty, true),
                ("or", ready_ref_ty, true),
                ("om", msg_ref_ty, true),
            ],
            Type::U32,
            MirIntrinsic::NetWait { elem_ty: elem_ty.clone() },
            span,
        );
        let code = self.call_stub(
            bc,
            fid,
            vec![
                listener,
                Operand::Move(Place::local(conns_rp)),
                chan_h,
                dl,
                Operand::Move(Place::local(stream_rp)),
                Operand::Move(Place::local(ready_rp)),
                Operand::Move(Place::local(msg_rp)),
            ],
            Type::U32,
            span,
        );
        let eid = self.ensure_chan_enum(4, elem_ty);
        let out = bc.new_temp(Type::Enum(eid), span);
        let is_vis = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: code.clone(),
                rhs: Operand::Const(ConstValue::U32(0)),
            },
            span,
        );
        let is_rdy = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: code.clone(),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        );
        let is_msg = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: code,
                rhs: Operand::Const(ConstValue::U32(2)),
            },
            span,
        );
        let vis_bb = bc.func.add_block();
        let chk_rdy_bb = bc.func.add_block();
        let rdy_bb = bc.func.add_block();
        let chk_msg_bb = bc.func.add_block();
        let msg_bb = bc.func.add_block();
        let tu_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();

        bc.fork(is_vis, vis_bb, chk_rdy_bb, span);
        bc.cur_block = vis_bb;
        bc.emit(Statement::Drop { place: Place::local(ready_slot), span });
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                operands: vec![Operand::Move(Place::local(stream_slot))],
            },
            span,
        });
        bc.jumps(join_bb);

        bc.cur_block = chk_rdy_bb;
        bc.fork(is_rdy, rdy_bb, chk_msg_bb, span);
        bc.cur_block = rdy_bb;
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                operands: vec![Operand::Move(Place::local(ready_slot))],
            },
            span,
        });
        bc.jumps(join_bb);

        bc.cur_block = chk_msg_bb;
        bc.fork(is_msg, msg_bb, tu_bb, span);
        bc.cur_block = msg_bb;
        bc.emit(Statement::Drop { place: Place::local(ready_slot), span });
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: eid, variant: 2 },
                operands: vec![Operand::Move(Place::local(msg_slot))],
            },
            span,
        });
        bc.jumps(join_bb);

        bc.cur_block = tu_bb;
        bc.emit(Statement::Drop { place: Place::local(ready_slot), span });
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: eid, variant: 3 },
                operands: Vec::new(),
            },
            span,
        });
        bc.jumps(join_bb);

        bc.cur_block = join_bb;
        self.read_place_op(&bc.func, Place::local(out))
    }

    pub(crate) fn lower_t12_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        if matches!(
            base.kind,
            HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::TaskScope), .. }
        ) {
            return self.lower_task_scope_method(bc, method, args, span);
        }
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        let base_chk = match base_chk {
            Ty::View(inner) | Ty::MutView(inner)
                if matches!(inner.as_ref(), Ty::Lock(_)) =>
            {
                *inner
            }
            other => other,
        };
        match (&base_chk, method) {
            (Ty::TypeRef(inner), "publish" | "lease" | "restore" | "retire")
                if matches!(inner.as_ref(), Ty::BoxDyn(_)) =>
            {
                let op = match method {
                    "publish" => slime_mir::HandleOp::Publish,
                    "lease" => slime_mir::HandleOp::Lease,
                    "restore" => slime_mir::HandleOp::Restore,
                    _ => slime_mir::HandleOp::Retire,
                };
                let key = if op == slime_mir::HandleOp::Publish {
                    Operand::Const(ConstValue::U64(0))
                } else {
                    let key = self.lower_expr(bc, &args[0].value);
                    bc.value(Type::U64, Rvalue::Use(key), span)
                };
                let expr = &args.last()?.value;
                let ty = slime_check::ty::subst_ty(self.check.expr_types.get(&expr.id)?, &self.type_args);
                let next = self.t12.handle_tags.len() as u32 + 1;
                let tag = *self.t12.handle_tags.entry(ty.clone()).or_insert(next);
                let mut slot = self.materialize_place(bc, expr, true, span);
                if matches!(self.place_ty(&bc.func, &slot), Type::Ref { .. }) {
                    slot = slot.deref();
                }
                let ty = Type::Ref { mutable: true, inner: Box::new(self.place_ty(&bc.func, &slot)) };
                let addr = bc.new_temp(ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(addr),
                    rvalue: Rvalue::Borrow { mutable: true, place: slot },
                    span,
                });
                let fid = self.get_or_add_conc_stub(
                    format!("__handle_{method}_{tag}"),
                    vec![("key", Type::U64, false), ("slot", ty, true)],
                    Type::U64,
                    MirIntrinsic::HandleSlot { op, tag },
                    span,
                );
                let result = self.call_stub(bc, fid, vec![key, Operand::Move(Place::local(addr))], Type::U64, span);
                Some(if op == slime_mir::HandleOp::Publish {
                    result
                } else {
                    bc.value(Type::Bool, Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: result,
                        rhs: Operand::Const(ConstValue::U64(0)),
                    }, span)
                })
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::AtomicU64) && args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_au64_new".into(), vec![("i", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New, span);
                Some(self.call_stub(bc, fid, vec![v], Type::U64, span))
            }
            (Ty::AtomicU64, "load") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub("__conc_au64_load".into(), vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load, span);
                Some(self.call_stub(bc, fid, vec![h], Type::U64, span))
            }
            (Ty::AtomicU64, "store") if args.len() == 1 => {
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_au64_store".into(), vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store, span);
                Some(self.call_stub(bc, fid, vec![h, v], Type::Unit, span))
            }
            (Ty::AtomicU64, "fetch_add") if args.len() == 1 => {
                let h = self.lower_expr(bc, base);
                let d = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_au64_add".into(), vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd, span);
                Some(self.call_stub(bc, fid, vec![h, d], Type::U64, span))
            }
            (Ty::AtomicU64, "compare_exchange") if args.len() == 2 => {
                let h = self.lower_expr(bc, base);
                let e = self.lower_expr(bc, &args[0].value);
                let n = self.lower_expr(bc, &args[1].value);
                let fid = self.get_or_add_conc_stub("__conc_au64_cas".into(), vec![("h", Type::U64, false), ("e", Type::U64, false), ("n", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64CompareExchange, span);
                Some(self.call_stub(bc, fid, vec![h, e, n], Type::U64, span))
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::AtomicBool) && args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_abool_new".into(), vec![("i", Type::Bool, false)], Type::U64, MirIntrinsic::AtomicBoolNew, span);
                Some(self.call_stub(bc, fid, vec![v], Type::U64, span))
            }
            (Ty::AtomicBool, "load") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub("__conc_abool_load".into(), vec![("h", Type::U64, false)], Type::Bool, MirIntrinsic::AtomicBoolLoad, span);
                Some(self.call_stub(bc, fid, vec![h], Type::Bool, span))
            }
            (Ty::AtomicBool, "store") if args.len() == 1 => {
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_abool_store".into(), vec![("h", Type::U64, false), ("v", Type::Bool, false)], Type::Unit, MirIntrinsic::AtomicBoolStore, span);
                Some(self.call_stub(bc, fid, vec![h, v], Type::Unit, span))
            }
            (Ty::AtomicBool, "swap") if args.len() == 1 => {
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                let fid = self.get_or_add_conc_stub("__conc_abool_swap".into(), vec![("h", Type::U64, false), ("v", Type::Bool, false)], Type::Bool, MirIntrinsic::AtomicBoolSwap, span);
                Some(self.call_stub(bc, fid, vec![h, v], Type::Bool, span))
            }
            (Ty::TypeRef(inner), "bounded") if matches!(inner.as_ref(), Ty::Chan(_)) && args.len() == 1 => {
                let elem_chk = match self.check.expr_types.get(&call_hir_id) {
                    Some(Ty::Chan(e)) => slime_check::ty::subst_ty(e, &self.type_args),
                    _ => Ty::Int(slime_check::IntTy::U64),
                };
                let elem_ty = self.lower_checked_ty(&elem_chk);
                let raw_cap = self.lower_expr(bc, &args[0].value);
                let cap = self.coerce_u64(bc, raw_cap, span);
                let key = format!("__conc_chan_new_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![cap], Type::U64, span))
            }
            (Ty::TypeRef(inner), "rendezvous") if matches!(inner.as_ref(), Ty::Chan(_)) && args.is_empty() => {
                let elem_chk = match self.check.expr_types.get(&call_hir_id) {
                    Some(Ty::Chan(e)) => slime_check::ty::subst_ty(e, &self.type_args),
                    _ => Ty::Int(slime_check::IntTy::U64),
                };
                let elem_ty = self.lower_checked_ty(&elem_chk);
                let key = format!("__conc_chan_rdv_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, Vec::new(), Type::U64, MirIntrinsic::ChanNewRendezvous { elem_ty }, span);
                Some(self.call_stub(bc, fid, Vec::new(), Type::U64, span))
            }
            (Ty::Chan(elem_chk), "send") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                crate::mir_lower::t10::mark_moved_expr(bc, &args[0].value);
                let key = format!("__conc_chan_send_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("v", elem_ty.clone(), false)], Type::Bool, MirIntrinsic::ChanSend { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![h, v], Type::Bool, span))
            }
            (Ty::Chan(elem_chk), "recv") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let slot = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_recv_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("o", ref_ty, true)], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: elem_ty.clone() }, span);
                let ok = self.call_stub(bc, fid, vec![h, Operand::Move(Place::local(rp))], Type::Bool, span);
                let opt_eid = self.ensure_option_enum(elem_ty);
                let out = bc.new_temp(Type::Enum(opt_eid), span);
                let some_bb = bc.func.add_block();
                let none_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(ok, some_bb, none_bb, span);
                bc.cur_block = some_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: slime_mir::AggregateKind::Enum { enum_id: opt_eid, variant: 1 },
                        operands: vec![Operand::Move(Place::local(slot))],
                    },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = none_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: slime_mir::AggregateKind::Enum { enum_id: opt_eid, variant: 0 },
                        operands: Vec::new(),
                    },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                Some(self.read_place_op(&bc.func, Place::local(out)))
            }
            (Ty::Chan(elem_chk), "try_recv") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let slot = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_try_recv_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("o", ref_ty, true)], Type::I32, MirIntrinsic::ChanTryRecv { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![h, Operand::Move(Place::local(rp))], Type::I32, span))
            }
            (Ty::Chan(elem_chk), "recv_state") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let slot = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_recv_state_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("o", ref_ty, true)], Type::I32, MirIntrinsic::ChanRecvState { elem_ty: elem_ty.clone() }, span);
                let code = self.call_stub(bc, fid, vec![h, Operand::Move(Place::local(rp))], Type::I32, span);
                let eid = self.ensure_chan_enum(0, elem_ty);
                let out = bc.new_temp(Type::Enum(eid), span);
                let is_item = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(1)) }, span);
                let is_empty = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code, rhs: Operand::Const(ConstValue::I32(0)) }, span);
                let item_bb = bc.func.add_block();
                let check_empty_bb = bc.func.add_block();
                let empty_bb = bc.func.add_block();
                let closed_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(is_item, item_bb, check_empty_bb, span);
                bc.cur_block = item_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![Operand::Move(Place::local(slot))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = check_empty_bb;
                bc.fork(is_empty, empty_bb, closed_bb, span);
                bc.cur_block = empty_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = closed_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 2 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                Some(self.read_place_op(&bc.func, Place::local(out)))
            }
            (Ty::Chan(elem_chk), "try_send_owned") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                crate::mir_lower::t10::mark_moved_expr(bc, &args[0].value);
                let slot = bc.value_local(v, elem_ty.clone(), span);
                let rej = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) },
                    span,
                });
                let key = format!("__conc_chan_try_send_owned_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("v", elem_ty.clone(), false), ("rej", ref_ty, true)],
                    Type::I32,
                    MirIntrinsic::ChanTrySendOwned { elem_ty: elem_ty.clone() },
                    span,
                );
                let code = self.call_stub(
                    bc,
                    fid,
                    vec![h, Operand::Move(Place::local(slot)), Operand::Move(Place::local(rp))],
                    Type::I32,
                    span,
                );
                let eid = self.ensure_chan_enum(1, elem_ty);
                let out = bc.new_temp(Type::Enum(eid), span);
                let is_ok = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(1)) }, span);
                let is_full = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code, rhs: Operand::Const(ConstValue::I32(0)) }, span);
                let ok_bb = bc.func.add_block();
                let check_full_bb = bc.func.add_block();
                let full_bb = bc.func.add_block();
                let closed_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(is_ok, ok_bb, check_full_bb, span);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = check_full_bb;
                bc.fork(is_full, full_bb, closed_bb, span);
                bc.cur_block = full_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![Operand::Move(Place::local(rej))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = closed_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 2 }, operands: vec![Operand::Move(Place::local(rej))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                Some(self.read_place_op(&bc.func, Place::local(out)))
            }
            (Ty::Chan(elem_chk), "recv_wait") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let raw_dl = self.lower_expr(bc, &args[0].value);
                let dl = self.coerce_u64(bc, raw_dl, span);
                let slot = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_recv_wait_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("dl", Type::U64, false), ("o", ref_ty, true)],
                    Type::I32,
                    MirIntrinsic::ChanRecvWait { elem_ty: elem_ty.clone() },
                    span,
                );
                let code = self.call_stub(bc, fid, vec![h, dl, Operand::Move(Place::local(rp))], Type::I32, span);
                let eid = self.ensure_chan_enum(2, elem_ty);
                let out = bc.new_temp(Type::Enum(eid), span);
                let is_item = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(1)) }, span);
                let is_cl = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(-1)) }, span);
                let is_to = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code, rhs: Operand::Const(ConstValue::I32(-2)) }, span);
                let item_bb = bc.func.add_block();
                let chk_cl_bb = bc.func.add_block();
                let cl_bb = bc.func.add_block();
                let chk_to_bb = bc.func.add_block();
                let to_bb = bc.func.add_block();
                let can_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(is_item, item_bb, chk_cl_bb, span);
                bc.cur_block = item_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![Operand::Move(Place::local(slot))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = chk_cl_bb;
                bc.fork(is_cl, cl_bb, chk_to_bb, span);
                bc.cur_block = cl_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = chk_to_bb;
                bc.fork(is_to, to_bb, can_bb, span);
                bc.cur_block = to_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 2 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = can_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 3 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                Some(self.read_place_op(&bc.func, Place::local(out)))
            }
            (Ty::Chan(elem_chk), "send_wait") if args.len() == 2 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                crate::mir_lower::t10::mark_moved_expr(bc, &args[0].value);
                let slot = bc.value_local(v, elem_ty.clone(), span);
                let rej = self.alloc_chan_slot(bc, elem_chk, &elem_ty, span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) },
                    span,
                });
                let raw_dl = self.lower_expr(bc, &args[1].value);
                let dl = self.coerce_u64(bc, raw_dl, span);
                let key = format!("__conc_chan_send_wait_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("v", elem_ty.clone(), false), ("dl", Type::U64, false), ("rej", ref_ty, true)],
                    Type::I32,
                    MirIntrinsic::ChanSendWait { elem_ty: elem_ty.clone() },
                    span,
                );
                let code = self.call_stub(
                    bc,
                    fid,
                    vec![h, Operand::Move(Place::local(slot)), dl, Operand::Move(Place::local(rp))],
                    Type::I32,
                    span,
                );
                let eid = self.ensure_chan_enum(3, elem_ty);
                let out = bc.new_temp(Type::Enum(eid), span);
                let is_ok = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(1)) }, span);
                let is_cl = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code.clone(), rhs: Operand::Const(ConstValue::I32(-1)) }, span);
                let is_to = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: code, rhs: Operand::Const(ConstValue::I32(-2)) }, span);
                let ok_bb = bc.func.add_block();
                let chk_cl_bb = bc.func.add_block();
                let cl_bb = bc.func.add_block();
                let chk_to_bb = bc.func.add_block();
                let to_bb = bc.func.add_block();
                let can_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(is_ok, ok_bb, chk_cl_bb, span);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = chk_cl_bb;
                bc.fork(is_cl, cl_bb, chk_to_bb, span);
                bc.cur_block = cl_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![Operand::Move(Place::local(rej))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = chk_to_bb;
                bc.fork(is_to, to_bb, can_bb, span);
                bc.cur_block = to_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 2 }, operands: vec![Operand::Move(Place::local(rej))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = can_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 3 }, operands: vec![Operand::Move(Place::local(rej))] },
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                Some(self.read_place_op(&bc.func, Place::local(out)))
            }
            (Ty::Chan(_), "close") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub("__conc_chan_close".into(), vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::ChanClose, span);
                Some(self.call_stub(bc, fid, vec![h], Type::Unit, span))
            }
            (Ty::Chan(_), m @ ("len" | "cap" | "is_closed" | "send_waiters" | "recv_waiters")) if args.is_empty() => {
                let field = match m {
                    "len" => 0u64,
                    "cap" => 1u64,
                    "is_closed" => 2u64,
                    "send_waiters" => 3u64,
                    _ => 4u64,
                };
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub(
                    "__conc_chan_stat".into(),
                    vec![("h", Type::U64, false), ("field", Type::U64, false)],
                    Type::U64,
                    MirIntrinsic::ChanStat,
                    span,
                );
                let raw = self.call_stub(bc, fid, vec![h, Operand::Const(ConstValue::U64(field))], Type::U64, span);
                if m == "is_closed" {
                    Some(bc.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Ne,
                            lhs: raw,
                            rhs: Operand::Const(ConstValue::U64(0)),
                        },
                        span,
                    ))
                } else if self.lower_checked_ty(&Ty::Int(slime_check::ty::IntTy::Usize)) == Type::U32 {
                    Some(crate::mir_lower::emit_cast(
                        bc,
                        slime_mir::CastKind::U64ToU32Checked,
                        raw,
                        Type::U32,
                        span,
                    ))
                } else {
                    Some(raw)
                }
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Lock(_)) && args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let elem_ty = self.operand_ty(&bc.func, &v);
                let key = format!("__conc_lock_new_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("i", elem_ty.clone(), false)], Type::U64, MirIntrinsic::LockNew { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![v], Type::U64, span))
            }
            (Ty::Lock(elem_chk), "with") if args.len() == 1 => {
                let HirExprKind::Closure { params, body, .. } = &args[0].value.kind else {
                    return Some(Operand::Const(ConstValue::Unit));
                };
                let elem_ty = self.lower_checked_ty(elem_chk);
                let ret_chk = self.check.expr_types.get(&call_hir_id).cloned().unwrap_or(Ty::Unit);
                let ret_ty = self.lower_checked_ty(&ret_chk);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let mut bound = Vec::new();
                if let Some((_, pat, _)) = params.first() {
                    if let HirPatternKind::Binding { local, .. } = &pat.kind {
                        bound.push(*local);
                    }
                }
                let mut free = Vec::new();
                collect_free_locals_expr(body, &bound, &mut free);
                let cap_hls = dedup_outer_locals(bc, free);
                let (env, extra_op) = if cap_hls.is_empty() {
                    (None, Operand::Const(ConstValue::U64(0)))
                } else {
                    let Some(env) = self.pack_locals_env(bc, &cap_hls, Vec::new(), false, span) else {
                        return Some(Operand::Const(ConstValue::Unit));
                    };
                    let op = env.ctx_u64.clone();
                    (Some(env), op)
                };
                let cb_name = format!("__lock_cb_{}", self.synth_counter);
                self.synth_counter += 1;
                let mut cb = Function::new(cb_name, ret_ty.clone(), span);
                cb.needs = bc.func.needs.clone();
                let p_ml = cb.add_param("val", ref_ty, true, span);
                let extra_ml = cb.add_param("extra", Type::U64, false, span);
                let entry = cb.add_block();
                cb.entry_block = entry;
                let mut cbc = BodyCtx::empty(cb, entry);
                cbc.is_ref_param.insert(p_ml, true);
                if let Some(ref e) = env {
                    let _ = self.unpack_env(&mut cbc, e, extra_ml, span);
                }
                if let Some((_, pat, _)) = params.first() {
                    if let HirPatternKind::Binding { local, .. } = &pat.kind {
                        cbc.locals.insert(*local, p_ml);
                    }
                }
                let ret_v = if ret_ty == Type::Unit {
                    let _ = self.lower_expr(&mut cbc, body);
                    Operand::Const(ConstValue::Unit)
                } else {
                    self.lower_expr_coerced(&mut cbc, body, &ret_ty, span)
                };
                if !cbc.terminated {
                    cbc.func.block_mut(cbc.cur_block).set_term(Terminator::Return { value: ret_v, span });
                }
                cbc.func.needs = self.helper_needs(&cbc.func);
                let cb_needs = cbc.func.needs.clone();
                let cb_fid = self.module.add_function(cbc.func);
                let h = self.lower_expr(bc, base);
                let key = format!("__conc_lock_with_{}", cb_fid.0);
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("extra", Type::U64, false)],
                    ret_ty.clone(),
                    MirIntrinsic::LockWith { elem_ty, callback: cb_fid },
                    span,
                );
                self.module.functions[fid.index()].needs = cb_needs;
                let out = self.call_stub(bc, fid, vec![h, extra_op], ret_ty, span);
                if let Some(e) = env {
                    self.drop_env(bc, &e, span);
                }
                Some(out)
            }
            (Ty::Lock(_), "clone") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub(
                    "__conc_lock_clone".to_owned(),
                    vec![("h", Type::U64, false)],
                    Type::U64,
                    MirIntrinsic::LockClone,
                    span,
                );
                Some(self.call_stub(bc, fid, vec![h], Type::U64, span))
            }
            (Ty::Lock(_), "ref_count") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub(
                    "__conc_lock_rc".to_owned(),
                    vec![("h", Type::U64, false)],
                    Type::U64,
                    MirIntrinsic::LockRefCount,
                    span,
                );
                Some(self.call_stub(bc, fid, vec![h], Type::U64, span))
            }
            (Ty::Lock(elem_chk), "get") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let cb_name = format!("__lock_get_cb_{}", self.synth_counter);
                self.synth_counter += 1;
                let mut cb = Function::new(cb_name, elem_ty.clone(), span);
                let p_ml = cb.add_param("val", ref_ty, true, span);
                let _ = cb.add_param("extra", Type::U64, false, span);
                let entry = cb.add_block();
                cb.entry_block = entry;
                let mut cbc = BodyCtx::empty(cb, entry);
                cbc.func.block_mut(entry).set_term(Terminator::Return {
                    value: Operand::Copy(Place::local(p_ml).deref()),
                    span,
                });
                let cb_fid = self.module.add_function(cbc.func);
                let h = self.lower_expr(bc, base);
                let key = format!("__conc_lock_get_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("extra", Type::U64, false)],
                    elem_ty.clone(),
                    MirIntrinsic::LockWith { elem_ty: elem_ty.clone(), callback: cb_fid },
                    span,
                );
                Some(self.call_stub(bc, fid, vec![h, Operand::Const(ConstValue::U64(0))], elem_ty, span))
            }
            (Ty::Lock(elem_chk), "set") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr_coerced(bc, &args[0].value, &elem_ty, span);
                crate::mir_lower::t10::mark_moved_expr(bc, &args[0].value);
                let drop_fn = self.ensure_value_drop_fn(&elem_ty);
                let key = format!("__conc_lock_set_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("v", elem_ty.clone(), false)],
                    Type::Unit,
                    MirIntrinsic::LockSet { elem_ty, drop_fn },
                    span,
                );
                Some(self.call_stub(bc, fid, vec![h, v], Type::Unit, span))
            }
            _ => None,
        }
    }

    pub(crate) fn coerce_u64(&self, bc: &mut BodyCtx, op: Operand, span: MirSpan) -> Operand {
        match self.operand_ty(&bc.func, &op) {
            Type::U64 => op,
            Type::I32 => {
                let i64_op = crate::mir_lower::emit_cast(bc, slime_mir::CastKind::I32ToI64, op, Type::I64, span);
                crate::mir_lower::emit_cast(bc, slime_mir::CastKind::I64ToU64Wrap, i64_op, Type::U64, span)
            }
            Type::U32 => crate::mir_lower::emit_cast(bc, slime_mir::CastKind::U32ToU64, op, Type::U64, span),
            Type::I64 => crate::mir_lower::emit_cast(bc, slime_mir::CastKind::I64ToU64Wrap, op, Type::U64, span),
            _ => op,
        }
    }
}
