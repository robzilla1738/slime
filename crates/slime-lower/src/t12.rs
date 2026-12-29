//! T12 MIR lowering: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`, structured
//! `tasks { spawn { ... }; ... }` scopes, and deterministic binary chunk-tree `par for` reductions.

use std::collections::HashMap;

use slime_check::Ty;
use slime_hir::{
    BuiltinSym, HirBlock, HirCallArg, HirExpr, HirExprKind, HirPatternKind, HirStmtKind,
    LocalId as HirLocal, Resolution,
};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, FuncId, Function, LocalId, MirIntrinsic, Operand,
    Place, Rvalue, Span as MirSpan, Statement, StructDef, StructId, Terminator, Type,
};

use super::{
    collect_free_locals_expr, BodyCtx, MirLowerCtx,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ConcKind {
    AtomicU64,
    AtomicBool,
    Chan,
    Lock,
}

#[derive(Default)]
pub(super) struct T12State {
    stubs: HashMap<String, FuncId>,
    /// Partial row carriers contain only the projected fields, in view order.
    pub(super) projected_rows: HashMap<StructId, Vec<u32>>,
}

impl<'a> MirLowerCtx<'a> {
    fn get_or_add_conc_stub(
        &mut self,
        key: String,
        params: Vec<(&str, Type, bool)>,
        ret: Type,
        intr: MirIntrinsic,
        span: MirSpan,
    ) -> FuncId {
        if let Some(&fid) = self.t12.stubs.get(&key) {
            return fid;
        }
        let mut f = Function::new(key.clone(), ret, span);
        for (pn, pt, is_ref) in params {
            f.add_param(pn, pt, is_ref, span);
        }
        f.intrinsic = Some(intr);
        let fid = self.module.add_function(f);
        self.t12.stubs.insert(key, fid);
        fid
    }

    fn call_stub(
        &mut self,
        bc: &mut BodyCtx,
        fid: FuncId,
        args: Vec<Operand>,
        ret_ty: Type,
        span: MirSpan,
    ) -> Operand {
        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(super) fn track_conc_local(&mut self, bc: &mut BodyCtx, hl_ty: Option<&Ty>, ml: LocalId) {
        let kind = match hl_ty {
            Some(Ty::AtomicU64) => ConcKind::AtomicU64,
            Some(Ty::AtomicBool) => ConcKind::AtomicBool,
            Some(Ty::Chan(_)) => ConcKind::Chan,
            Some(Ty::Lock(_)) => ConcKind::Lock,
            _ => return,
        };
        bc.conc_locals.insert(ml, kind);
        if let Some(frame) = bc.owned_scopes.last_mut() {
            frame.push(ml);
        }
    }

    pub(super) fn emit_conc_drop_local(&mut self, bc: &mut BodyCtx, ml: LocalId, span: MirSpan) -> bool {
        let Some(&kind) = bc.conc_locals.get(&ml) else {
            return false;
        };
        let fid = self.conc_drop_fn(kind, span);
        let _ = self.call_stub(bc, fid, vec![Operand::copy_local(ml)], Type::Unit, span);
        true
    }

    fn conc_drop_fn(&mut self, kind: ConcKind, span: MirSpan) -> FuncId {
        let (name, intr) = match kind {
            ConcKind::AtomicU64 => ("__conc_au64_drop", MirIntrinsic::AtomicU64Drop),
            ConcKind::AtomicBool => ("__conc_abool_drop", MirIntrinsic::AtomicBoolDrop),
            ConcKind::Chan => ("__conc_chan_drop", MirIntrinsic::ChanDrop),
            ConcKind::Lock => ("__conc_lock_drop", MirIntrinsic::LockDrop),
        };
        self.get_or_add_conc_stub(name.to_owned(), vec![("h", Type::U64, false)], Type::Unit, intr, span)
    }

    // Scope ownership is erased for handles in MIR. Retain the same order and
    // move exclusions as emit_all_owned_drops for a failure inside a callee.
    pub(super) fn record_call_cleanup(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        for &local in bc.owned_scopes.iter().flatten().rev() {
            if bc.moved_owned.contains(&local) {
                continue;
            }
            let drop_fn = if let Some(&kind) = bc.conc_locals.get(&local) {
                self.conc_drop_fn(kind, span)
            } else {
                let ty = &bc.func.locals[local.index()].ty;
                let Some(drop_fn) = self.ensure_t10_drop_fn(ty) else { continue };
                drop_fn
            };
            bc.func.call_cleanup.entry(bc.cur_block).or_default().push((local, drop_fn));
        }
    }

    fn chan_stub_suffix(ty: &Type) -> String {
        match ty {
            Type::Table(e) => format!("tbl_{}", e.0),
            Type::Struct(s) => format!("s_{}", s.0),
            Type::Enum(e) => format!("e_{}", e.0),
            Type::Array(inner, n) => format!("arr_{}_{n}", Self::chan_stub_suffix(inner)),
            Type::Tuple(ts) => {
                let parts: Vec<String> = ts.iter().map(Self::chan_stub_suffix).collect();
                format!("tup_{}", parts.join("_"))
            }
            _ => super::short_ty_name(ty),
        }
    }

    fn alloc_chan_slot(&mut self, bc: &mut BodyCtx, elem_chk: &Ty, elem_ty: &Type, span: MirSpan) -> LocalId {
        let mut seen = std::collections::HashSet::new();
        let init = self
            .build_default_operand(bc, elem_chk, span, &mut seen)
            .unwrap_or_else(|| super::default_const_for_type(elem_ty));
        bc.value_local(init, elem_ty.clone(), span)
    }

    /// Lowers static constructors & instance methods on `AtomicU64`, `AtomicBool`, `Chan<T>`, and `Lock<T>`.
    pub(super) fn lower_net_wait(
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

    pub(super) fn lower_t12_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        match (&base_chk, method) {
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
                super::t10::mark_moved_expr(bc, &args[0].value);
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
                super::t10::mark_moved_expr(bc, &args[0].value);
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
                super::t10::mark_moved_expr(bc, &args[0].value);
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
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Lock(_)) && args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let elem_ty = self.operand_ty(&bc.func, &v);
                let key = format!("__conc_lock_new_{}", Self::chan_stub_suffix(&elem_ty));
                let fid = self.get_or_add_conc_stub(key, vec![("i", elem_ty.clone(), false)], Type::U64, MirIntrinsic::LockNew { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![v], Type::U64, span))
            }
            (Ty::Lock(elem_chk), "with") if args.len() == 1 => {
                let HirExprKind::Closure { params, body, .. } = &args[0].value.kind else {
                    return Some(Operand::Const(ConstValue::I64(0)));
                };
                let elem_ty = self.lower_checked_ty(elem_chk);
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
                        return Some(Operand::Const(ConstValue::I64(0)));
                    };
                    let op = env.ctx_u64.clone();
                    (Some(env), op)
                };
                let cb_name = format!("__lock_cb_{}", self.synth_counter);
                self.synth_counter += 1;
                let mut cb = Function::new(cb_name, Type::I64, span);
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
                let ret_v = self.lower_expr_coerced(&mut cbc, body, &Type::I64, span);
                if !cbc.terminated {
                    cbc.func.block_mut(cbc.cur_block).set_term(Terminator::Return { value: ret_v, span });
                }
                let cb_fid = self.module.add_function(cbc.func);
                let h = self.lower_expr(bc, base);
                let key = format!("__conc_lock_with_{}", cb_fid.0);
                let fid = self.get_or_add_conc_stub(
                    key,
                    vec![("h", Type::U64, false), ("extra", Type::U64, false)],
                    Type::I64,
                    MirIntrinsic::LockWith { elem_ty, callback: cb_fid },
                    span,
                );
                let out = self.call_stub(bc, fid, vec![h, extra_op], Type::I64, span);
                if let Some(e) = env {
                    self.drop_env(bc, &e, span);
                }
                Some(out)
            }
            _ => None,
        }
    }

    pub(super) fn coerce_u64(&self, bc: &mut BodyCtx, op: Operand, span: MirSpan) -> Operand {
        match self.operand_ty(&bc.func, &op) {
            Type::U64 => op,
            Type::I32 => {
                let i64_op = super::emit_cast(bc, slime_mir::CastKind::I32ToI64, op, Type::I64, span);
                super::emit_cast(bc, slime_mir::CastKind::I64ToU64Wrap, i64_op, Type::U64, span)
            }
            Type::U32 => super::emit_cast(bc, slime_mir::CastKind::U32ToU64, op, Type::U64, span),
            Type::I64 => super::emit_cast(bc, slime_mir::CastKind::I64ToU64Wrap, op, Type::U64, span),
            _ => op,
        }
    }

    /// Lowers contextual `tasks { ... }` into `TaskScopeRun` and bounded
    /// `tasks(max: N) { ... }` (including `for` loops containing `spawn`) into
    /// `TaskScopeNew` + `TaskScopeSetLimit` + `TaskSpawn` + `TaskScopeJoin`.
    pub(super) fn lower_tasks_scope(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        limits: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        if !limits.is_empty() {
            // Check all arguments in source order before acquiring a scope.
            let mut bounds = Vec::with_capacity(limits.len());
            for arg in limits {
                // Validation precedes the join. Its failure must never read
                // an uninitialized child status at the outer scope span.
                let span = Self::mir_span(arg.span);
                let raw = self.lower_expr(bc, &arg.value);
                let zero = match self.operand_ty(&bc.func, &raw) {
                    Type::I64 => ConstValue::I64(0),
                    Type::I32 => ConstValue::I32(0),
                    Type::U32 => ConstValue::U32(0),
                    _ => ConstValue::U64(0),
                };
                let invalid = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Le,
                        lhs: raw.clone(),
                        rhs: Operand::Const(zero),
                    },
                    span,
                );
                let ok_bb = bc.func.add_block();
                let bad_bb = bc.func.add_block();
                bc.fork(invalid, bad_bb, ok_bb, span);
                bc.cur_block = bad_bb;
                self.emit_all_owned_drops(bc, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
                    code: slime_mir::TrapCode::Panic,
                    span,
                });
                bc.cur_block = ok_bb;
                let running = arg.label.as_deref() == Some("running");
                bounds.push((self.coerce_u64(bc, raw, span), running));
            }
            let new_fid = self.get_or_add_conc_stub(
                "__conc_tscope_new".into(),
                Vec::new(),
                Type::U64,
                MirIntrinsic::TaskScopeNew,
                span,
            );
            let set_fid = self.get_or_add_conc_stub(
                "__conc_tscope_limit".into(),
                vec![("scope", Type::U64, false), ("limit", Type::U64, false), ("running", Type::Bool, false)],
                Type::Unit,
                MirIntrinsic::TaskScopeSetLimit,
                span,
            );
            let join_fid = self.get_or_add_conc_stub(
                "__conc_tscope_join".into(),
                vec![("scope", Type::U64, false)],
                Type::I32,
                MirIntrinsic::TaskScopeJoin,
                span,
            );
            let scope_op = self.call_stub(bc, new_fid, Vec::new(), Type::U64, span);
            let scope_ml = bc.value_local(scope_op, Type::U64, span);
            for (limit, running) in bounds {
                let _ = self.call_stub(
                    bc,
                    set_fid,
                    vec![Operand::copy_local(scope_ml), limit, Operand::Const(ConstValue::Bool(running))],
                    Type::Unit,
                    span,
                );
            }
            let prev_scope = bc.active_task_scope;
            bc.active_task_scope = Some(scope_ml);
            let _ = self.lower_block(bc, block);
            bc.active_task_scope = prev_scope;
            let status = self.call_stub(
                bc,
                join_fid,
                vec![Operand::copy_local(scope_ml)],
                Type::I32,
                span,
            );
            let cond = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: status.clone(),
                    rhs: Operand::Const(ConstValue::I32(0)),
                },
                span,
            );
            let joined = bc.func.add_block();
            let failed = bc.func.add_block();
            bc.fork(cond, joined, failed, span);
            bc.cur_block = failed;
            self.emit_all_owned_drops(bc, span);
            let failure = if bc.task_worker {
                Terminator::Return { value: status, span }
            } else {
                Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
            };
            bc.func.block_mut(bc.cur_block).set_term(failure);
            bc.cur_block = joined;
            return Operand::Const(ConstValue::Unit);
        }

        let mut spawn_bodies: Vec<&HirExpr> = Vec::new();
        for stmt in &block.stmts {
            if let HirStmtKind::Expr { expr: e, .. } = &stmt.kind {
                if let Some(body) = unwrap_spawn_expr(e) {
                    spawn_bodies.push(body);
                    continue;
                }
                let _ = self.lower_expr(bc, e);
            } else {
                // A bound spawn still contributes a task. Lower the let as
                // usual so its unit result remains available to the parent.
                if let HirStmtKind::Let { init, .. } = &stmt.kind {
                    if let Some(body) = unwrap_spawn_expr(init) {
                        spawn_bodies.push(body);
                    }
                }
                self.lower_stmt(bc, stmt);
            }
        }
        if let Some(tail) = &block.tail {
            if let Some(body) = unwrap_spawn_expr(tail) {
                spawn_bodies.push(body);
            } else {
                let _ = self.lower_expr(bc, tail);
            }
        }
        if spawn_bodies.is_empty() {
            return Operand::Const(ConstValue::Unit);
        }

        // Collect all distinct outer locals captured across tasks. Keep the 0-alloc fast path for
        // 0 captures or 1 direct `u64` handle; pack arbitrary multi-local / borrowed-view captures
        // (`str`, `[T]`, `Shared<T>`, `Atomic*`, `Chan`, `Lock`, scalars, structs) into `Shared<Env>`.
        let mut free_all: Vec<HirLocal> = Vec::new();
        for b in &spawn_bodies {
            collect_free_locals_expr(b, &[], &mut free_all);
        }
        let captured = dedup_outer_locals(bc, free_all);
        let (single_u64, env, ctx_op) = match (captured.as_slice(), bc.fixed_clock.is_none()) {
            ([], true) => (None, None, Operand::Const(ConstValue::U64(0))),
            ([only], true) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]))
            }
            _ => {
                let extras = bc.fixed_clock.into_iter()
                    .map(|delta| EnvCap { hl: None, ty: Type::F32, op: Operand::copy_local(delta) })
                    .collect();
                let Some(mut env) = self.pack_locals_env(bc, &captured, extras, true, span) else {
                    return Operand::Const(ConstValue::Unit);
                };
                env.clock_field = bc.fixed_clock.map(|_| env.fields.len() - 1);
                let op = env.ctx_u64.clone();
                (None, Some(env), op)
            }
        };

        let mut task_fids = Vec::with_capacity(spawn_bodies.len());
        for body in spawn_bodies {
            let tname = format!("__task_fn_{}", self.synth_counter);
            self.synth_counter += 1;
            let mut tf = Function::new(tname, Type::I32, span);
            // The checker validated this lexical body against its enclosing
            // capability set. Keep that boundary through synthetic functions.
            tf.needs = bc.func.needs.clone();
            let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
            let entry = tf.add_block();
            tf.entry_block = entry;
            let mut tbc = BodyCtx::empty(tf, entry);
            tbc.task_worker = true;
            if let Some(hl) = single_u64 {
                tbc.locals.insert(hl, ctx_ml);
            } else if let Some(ref e) = env {
                let _ = self.unpack_env(&mut tbc, e, ctx_ml, span);
            }
            let _ = self.lower_expr(&mut tbc, body);
            if !tbc.terminated {
                tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::I32(0)),
                    span,
                });
            }
            task_fids.push(self.module.add_function(tbc.func));
        }

        let scope_fid = {
            let mut sf = Function::new(format!("__task_scope_{}", self.synth_counter), Type::I32, span);
            self.synth_counter += 1;
            sf.needs = bc.func.needs.clone();
            sf.add_param("ctx", Type::U64, false, span);
            sf.intrinsic = Some(MirIntrinsic::TaskScopeRun {
                tasks: task_fids,
                on_cancel: Vec::new(),
            });
            self.module.add_function(sf)
        };
        let status = self.call_stub(bc, scope_fid, vec![ctx_op], Type::I32, span);
        if let Some(e) = env {
            self.drop_env(bc, &e, span);
        }
        // A source-level tasks block has no status result the caller can
        // inspect. Propagate failure after joining and releasing captures.
        let cond = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: status.clone(), rhs: Operand::Const(ConstValue::I32(0)),
        }, span);
        let joined = bc.func.add_block();
        let failed = bc.func.add_block();
        bc.fork(cond, joined, failed, span);
        bc.cur_block = failed;
        self.emit_all_owned_drops(bc, span);
        // A worker must report failure to its enclosing join. Trapping on
        // that thread would bypass its siblings' cleanup in native code.
        let failure = if bc.task_worker {
            Terminator::Return { value: status, span }
        } else {
            Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
        };
        bc.func.block_mut(bc.cur_block).set_term(failure);
        bc.cur_block = joined;
        Operand::Const(ConstValue::Unit)
    }

    fn release_task_capture(&mut self, bc: &mut BodyCtx, e: &PackedEnv, ctx_ml: LocalId, span: MirSpan) {
        let sh_ty = Type::Struct(e.sh_sid);
        let sh_drop = bc.new_temp(sh_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(sh_drop),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(e.sh_sid),
                operands: vec![Operand::copy_local(ctx_ml)],
            },
            span,
        });
        let _ = self.call_stub(
            bc,
            e.drop_fid,
            vec![Operand::Move(Place::local(sh_drop))],
            Type::Unit,
            span,
        );
    }

    pub(super) fn lower_dynamic_spawn(
        &mut self,
        bc: &mut BodyCtx,
        scope_ml: LocalId,
        body: &HirExpr,
        span: MirSpan,
    ) {
        let mut free_all: Vec<HirLocal> = Vec::new();
        collect_free_locals_expr(body, &[], &mut free_all);
        let captured = dedup_outer_locals(bc, free_all);
        let (single_u64, env, ctx_op) = match (captured.as_slice(), bc.fixed_clock.is_none()) {
            ([], true) => (None, None, Operand::Const(ConstValue::U64(0))),
            ([only], true) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]))
            }
            _ => {
                let extras = bc
                    .fixed_clock
                    .into_iter()
                    .map(|delta| EnvCap {
                        hl: None,
                        ty: Type::F32,
                        op: Operand::copy_local(delta),
                    })
                    .collect();
                let Some(mut env) = self.pack_locals_env(bc, &captured, extras, true, span) else {
                    return;
                };
                env.clock_field = bc.fixed_clock.map(|_| env.fields.len() - 1);
                let op = env.ctx_u64.clone();
                (None, Some(env), op)
            }
        };

        let tname = format!("__task_fn_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut tf = Function::new(tname, Type::I32, span);
        tf.needs = bc.func.needs.clone();
        let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
        let entry = tf.add_block();
        tf.entry_block = entry;
        let mut tbc = BodyCtx::empty(tf, entry);
        tbc.task_worker = true;
        if let Some(hl) = single_u64 {
            tbc.locals.insert(hl, ctx_ml);
        } else if let Some(ref e) = env {
            let _ = self.unpack_env(&mut tbc, e, ctx_ml, span);
            // Release the per-iteration env wrapper cell immediately after unpacking
            // so peak memory stays O(max_in_flight) across large loops.
            self.release_task_capture(&mut tbc, e, ctx_ml, span);
        }
        let _ = self.lower_expr(&mut tbc, body);
        if !tbc.terminated {
            tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span,
            });
        }
        let task_fid = self.module.add_function(tbc.func);
        // An admitted child owns the wrapper even if cancellation wins
        // before the worker can unpack it. Never run the body just to free it.
        let discard = env.as_ref().map(|e| {
            let mut f = Function::new(format!("__task_discard_{}", task_fid.0), Type::Unit, span);
            let ctx = f.add_param("ctx", Type::U64, false, span);
            let entry = f.add_block();
            f.entry_block = entry;
            let mut cleanup = BodyCtx::empty(f, entry);
            self.release_task_capture(&mut cleanup, e, ctx, span);
            cleanup.func.block_mut(cleanup.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
            self.module.add_function(cleanup.func)
        });
        let spawn_stub = {
            let mut sf = Function::new(format!("__conc_tspawn_{}", self.synth_counter), Type::U64, span);
            self.synth_counter += 1;
            sf.needs = bc.func.needs.clone();
            sf.add_param("scope", Type::U64, false, span);
            sf.add_param("ctx", Type::U64, false, span);
            sf.intrinsic = Some(MirIntrinsic::TaskSpawn {
                task_fn: task_fid,
                on_cancel: None,
                discard,
            });
            self.module.add_function(sf)
        };
        let tid = self.call_stub(
            bc,
            spawn_stub,
            vec![Operand::copy_local(scope_ml), ctx_op],
            Type::U64,
            span,
        );
        if let Some(e) = env {
            // If spawn returned 0 (cancelled or OOM), free the unaccepted env cell in the parent.
            let skipped = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: tid,
                    rhs: Operand::Const(ConstValue::U64(0)),
                },
                span,
            );
            let drop_bb = bc.func.add_block();
            let cont_bb = bc.func.add_block();
            bc.fork(skipped, drop_bb, cont_bb, span);
            bc.cur_block = drop_bb;
            self.drop_env(bc, &e, span);
            bc.jumps(cont_bb);
            bc.cur_block = cont_bb;
        }
    }

    /// Lowers contextual `par for x in iter { body }` into `MirIntrinsic::ParForReduce`.
    pub(super) fn lower_par_for(
        &mut self,
        bc: &mut BodyCtx,
        for_expr: &HirExpr,
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Operand {
        let HirExprKind::For { binders, iter, body, .. } = &for_expr.kind else {
            return Operand::Const(ConstValue::Unit);
        };
        let out_chk = self
            .check
            .expr_types
            .get(&call_hir_id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            .unwrap_or(Ty::Unit);
        let elem_ty = self.lower_checked_ty(&out_chk);
        let is_float = elem_ty.is_float();
        let zero = match elem_ty {
            Type::F64 => ConstValue::F64(0.0),
            Type::F32 => ConstValue::F32(0.0),
            Type::I64 => ConstValue::I64(0),
            Type::U64 => ConstValue::U64(0),
            Type::U32 | Type::Unit => ConstValue::U32(0),
            _ => ConstValue::I32(0),
        };

        if let HirExprKind::Range { start: Some(lo_e), end: Some(hi_e), inclusive } = &iter.kind {
            let r = ParRange { binders, lo_e, hi_e, inclusive: *inclusive, body, elem_ty, is_float, zero };
            return self.lower_par_for_range(bc, r, span);
        }

        // Sequence path (`Vec<T>`, `[T]`, `[T; N]`): expose a read-only `Slice`/`Array` + `len`,
        // pack sequence + any outer captures into `Shared<Env>`, and dispatch via `ParForReduce`.
        let src_chk = self
            .check
            .expr_types
            .get(&iter.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
        let (storage, len_u64) = match &src_chk {
            Some(Ty::VecList(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len32 = bc.value(Type::U32, Rvalue::TableLen { table: sp.clone() }, span);
                let len = super::emit_cast(bc, slime_mir::CastKind::U32ToU64, len32, Type::U64, span);
                let view = self.buffer_view(bc, sp, false, span);
                (view, len)
            }
            Some(Ty::Array(_, Some(slime_check::ConstLen::Value(k)))) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                (holder, Operand::Const(ConstValue::U64(*k as u64)))
            }
            Some(Ty::Slice(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len32 = bc.value(Type::U32, Rvalue::Len(sp.clone()), span);
                let len = super::emit_cast(bc, slime_mir::CastKind::U32ToU64, len32, Type::U64, span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                (holder, len)
            }
            Some(Ty::ColumnsView { .. }) => {
                let view = self.materialize_place(bc, iter, false, span);
                let ty = self.place_ty(&bc.func, &view);
                if !matches!(ty, Type::ColumnsView { mutable: false, .. }) {
                    return self.unsupported_value(span, "parallel iteration requires a read-only column view");
                }
                let count = bc.value(Type::U32, Rvalue::ColumnsViewLen { view: view.clone() }, span);
                let len = super::emit_cast(bc, slime_mir::CastKind::U32ToU64, count, Type::U64, span);
                (bc.value_local(Operand::Copy(view), ty, span), len)
            }
            _ => return self.unsupported_value(span, "unsupported parallel iteration source"),
        };
        let (idx_binder, item_binder) = par_binders(binders);
        let mut bound = Vec::from_iter(idx_binder.into_iter().chain(item_binder));
        let mut free_hls = Vec::new();
        super::collect_free_locals_block(body, &mut bound, &mut free_hls);
        let captured = dedup_outer_locals(bc, free_hls);
        let src_ty = bc.func.locals[storage.index()].ty.clone();
        let src_cap = EnvCap { hl: None, ty: src_ty, op: Operand::copy_local(storage) };
        let Some(env) = self.pack_locals_env(bc, &captured, vec![src_cap], true, span) else {
            return Operand::Const(zero);
        };
        self.emit_par_for_reduce(
            bc,
            ParReduceSpec {
                len_u64,
                ctx_op: env.ctx_u64.clone(),
                single_u64: None,
                env: Some(env),
                body,
                elem_ty,
                is_float,
                zero,
                mode: ParLeafMode::Seq { idx_binder, item_binder },
            },
            span,
        )
    }

    fn lower_par_for_range(&mut self, bc: &mut BodyCtx, r: ParRange<'_>, span: MirSpan) -> Operand {
        let ParRange { binders, lo_e, hi_e, inclusive, body, elem_ty, is_float, zero } = r;
        let lo_val = self.lower_expr(bc, lo_e);
        let signed = self.operand_ty(&bc.func, &lo_val).is_signed_int();
        let lo_u64 = self.coerce_u64(bc, lo_val, span);
        // A Copy operand reads its place when consumed. Capture it before
        // evaluating an upper bound that might mutate that same place.
        let lo_u64 = bc.value(Type::U64, Rvalue::Use(lo_u64), span);
        let hi_val = self.lower_expr(bc, hi_e);
        let hi_u64 = self.coerce_u64(bc, hi_val, span);
        // Bias signed bounds into unsigned order so a range crossing
        // zero has the correct distance and a descending range is empty.
        let ordered = |bc: &mut BodyCtx, value| {
            if !signed {
                return value;
            }
            bc.value(Type::U64, Rvalue::BinaryOp {
                op: BinOp::BitXor, lhs: value, rhs: Operand::Const(ConstValue::U64(1 << 63)),
            }, span)
        };
        let lo = ordered(bc, lo_u64.clone());
        let hi = ordered(bc, hi_u64);
        let distance = bc.value(Type::U64, Rvalue::BinaryOp {
            op: BinOp::SatSub, lhs: hi.clone(), rhs: lo.clone(),
        }, span);
        let len_u64 = if inclusive {
            let nonempty = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: lo, rhs: hi }, span);
            bc.select_operand(Type::U64, nonempty, span,
                |bc| bc.value(Type::U64, Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd, lhs: distance, rhs: Operand::Const(ConstValue::U64(1)),
                }, span),
                |_| Operand::Const(ConstValue::U64(0)),
            )
        } else {
            distance
        };
        let lo_const = match &lo_e.kind {
            HirExprKind::Literal(slime_syntax::ast::Literal::Int { base, text, .. }) => {
                u64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            _ => None,
        };
        let (idx_binder, item_binder) = par_binders(binders);
        let mut bound = Vec::from_iter(idx_binder.into_iter().chain(item_binder));
        let mut free_hls = Vec::new();
        super::collect_free_locals_block(body, &mut bound, &mut free_hls);
        let captured = dedup_outer_locals(bc, free_hls);
        let binder_ty = self
            .check
            .expr_types
            .get(&lo_e.id)
            .or_else(|| self.check.expr_types.get(&hi_e.id))
            .map(|t| self.lower_checked_ty(&slime_check::ty::subst_ty(t, &self.type_args)))
            .unwrap_or(Type::U64);

        let (single_u64, env, ctx_op, lo_source) = match (lo_const, captured.as_slice()) {
            (Some(lo), []) => (None, None, Operand::Const(ConstValue::U64(0)), LoSource::Const(lo)),
            (Some(lo), [only]) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]), LoSource::Const(lo))
            }
            (None, []) => {
                let lo_ml = bc.value_local(lo_u64, Type::U64, span);
                (None, None, Operand::copy_local(lo_ml), LoSource::Ctx)
            }
            (Some(lo), _) => {
                let Some(env) = self.pack_locals_env(bc, &captured, Vec::new(), true, span) else {
                    return Operand::Const(zero);
                };
                let op = env.ctx_u64.clone();
                (None, Some(env), op, LoSource::Const(lo))
            }
            (None, _) => {
                let extra = vec![EnvCap { hl: None, ty: Type::U64, op: lo_u64 }];
                let Some(env) = self.pack_locals_env(bc, &captured, extra, true, span) else {
                    return Operand::Const(zero);
                };
                let op = env.ctx_u64.clone();
                (None, Some(env), op, LoSource::EnvSlot)
            }
        };
        self.emit_par_for_reduce(
            bc,
            ParReduceSpec {
                len_u64,
                ctx_op,
                single_u64,
                env,
                body,
                elem_ty,
                is_float,
                zero,
                mode: ParLeafMode::Range { idx_binder, item_binder, binder_ty, lo_source },
            },
            span,
        )
    }

    fn parallel_row(
        &mut self, bc: &mut BodyCtx, source: LocalId, index: LocalId, span: MirSpan,
    ) -> LocalId {
        let Type::ColumnsView { fields, elem_type, .. } = bc.func.locals[source.index()].ty.clone() else {
            let item = self.read_place_op(&bc.func, Place::local(source).index(index));
            let ty = self.operand_ty(&bc.func, &item);
            return bc.value_local(item, ty, span);
        };
        let elem = self.module.table_types[elem_type.index()].elem_ty.clone();
        let Type::Struct(row) = elem else {
            let invalid = self.unsupported_value(span, "column projections require a record");
            return bc.value_local(invalid, Type::Unit, span);
        };
        let def = &self.module.structs[row.index()];
        let full = fields.len() == def.fields.len();
        if (full && !self.module.is_type_copy(&elem))
            || fields.iter().any(|&i| !self.module.is_type_copy(&def.fields[i as usize].ty))
        {
            let invalid = self.unsupported_value(span, "parallel iteration requires a copyable projection");
            return bc.value_local(invalid, Type::Unit, span);
        }
        let mut inputs = Vec::with_capacity(fields.len());
        for (pos, &field) in fields.iter().enumerate() {
            let ty = def.fields[field as usize].ty.clone();
            let slice = bc.new_temp(Type::Slice { mutable: false, elem: Box::new(ty) }, span);
            bc.emit(Statement::Assign {
                place: Place::local(slice),
                rvalue: Rvalue::ColumnsViewField { view: Place::local(source), field_pos: pos as u32 },
                span,
            });
            inputs.push((field, Operand::Copy(Place::local(slice).index(index))));
        }
        let carrier = if full {
            inputs.sort_unstable_by_key(|(field, _)| *field);
            row
        } else {
            let projected = StructDef {
                id: StructId(0),
                name: format!("__par_row_{}", self.synth_counter),
                fields: fields.iter().map(|&i| def.fields[i as usize].clone()).collect(),
                is_copy: true,
                is_world: false,
                span,
            };
            self.synth_counter += 1;
            let id = self.module.add_struct(projected);
            self.t12.projected_rows.insert(id, fields);
            id
        };
        let local = bc.new_temp(Type::Struct(carrier), span);
        bc.emit(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(carrier),
                operands: inputs.into_iter().map(|(_, value)| value).collect(),
            },
            span,
        });
        local
    }

    fn emit_par_for_reduce(&mut self, bc: &mut BodyCtx, spec: ParReduceSpec<'_>, span: MirSpan) -> Operand {
        let ParReduceSpec { len_u64, ctx_op, single_u64, env, body, elem_ty, is_float, zero, mode } = spec;
        // The parallel runtime requires an addressable output even when
        // the body has only effects. Pass a private identity through the
        // tree and expose unit to the caller.
        let effects_only = elem_ty == Type::Unit;
        let elem_ty = if effects_only { Type::U32 } else { elem_ty };
        let reduce_op = if is_float { BinOp::FAdd } else { BinOp::WrapAdd };
        let ref_mut_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
        let ref_ty = Type::Ref { mutable: false, inner: Box::new(elem_ty.clone()) };

        // map_leaf(start: U64, end: U64, out: &mut elem_ty, ctx: U64) -> Unit
        let leaf_name = format!("__par_leaf_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut lf = Function::new(leaf_name, Type::Unit, span);
        let l_start = lf.add_param("start", Type::U64, false, span);
        let l_end = lf.add_param("end", Type::U64, false, span);
        let l_out = lf.add_param("out", ref_mut_ty.clone(), true, span);
        let l_ctx = lf.add_param("ctx", Type::U64, false, span);
        let l_entry = lf.add_block();
        lf.entry_block = l_entry;
        let mut lbc = BodyCtx::empty(lf, l_entry);
        lbc.is_ref_param.insert(l_out, true);
        let synth_slot = if let Some(hl) = single_u64 {
            lbc.locals.insert(hl, l_ctx);
            None
        } else if let Some(ref e) = env {
            self.unpack_env(&mut lbc, e, l_ctx, span)
        } else {
            None
        };
        let acc = (!effects_only).then(|| lbc.value_local(Operand::Const(zero.clone()), elem_ty.clone(), span));
        let idx = lbc.value_local(Operand::copy_local(l_start), Type::U64, span);
        let head = lbc.func.add_block();
        let body_bb = lbc.func.add_block();
        let done_bb = lbc.func.add_block();
        lbc.jumps(head);
        lbc.cur_block = head;
        let cond = lbc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(l_end) },
            span,
        );
        lbc.fork(cond, body_bb, done_bb, span);
        lbc.cur_block = body_bb;
        match mode {
            ParLeafMode::Range { idx_binder, item_binder, binder_ty, lo_source } => {
                let raw_i = match lo_source {
                    LoSource::Const(0) => Operand::copy_local(idx),
                    LoSource::Const(lo) => lbc.value(
                        Type::U64,
                        Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(lo)) },
                        span,
                    ),
                    LoSource::Ctx => lbc.value(
                        Type::U64,
                        Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(l_ctx) },
                        span,
                    ),
                    LoSource::EnvSlot => {
                        let lo_ml = synth_slot.unwrap_or(l_ctx);
                        lbc.value(
                            Type::U64,
                            Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(lo_ml) },
                            span,
                        )
                    }
                };
                let cast_i = match binder_ty {
                    Type::I64 => super::emit_cast(&mut lbc, slime_mir::CastKind::U64ToI64Wrap, raw_i, Type::I64, span),
                    Type::I32 => {
                        let tmp = super::emit_cast(&mut lbc, slime_mir::CastKind::U64ToI64Wrap, raw_i, Type::I64, span);
                        super::emit_cast(&mut lbc, slime_mir::CastKind::I64ToI32Trunc, tmp, Type::I32, span)
                    }
                    Type::U32 => super::emit_cast(&mut lbc, slime_mir::CastKind::U64ToU32Checked, raw_i, Type::U32, span),
                    _ => raw_i,
                };
                let i_ml = lbc.value_local(cast_i, binder_ty, span);
                if let Some(hl) = idx_binder {
                    // Enumeration starts at zero even when the first range value does not.
                    let native = if self.check.pointer_width == super::PointerWidth::W64 {
                        idx
                    } else {
                        let offset = self.coerce_u32_index(&mut lbc, Operand::copy_local(idx), span);
                        lbc.value_local(offset, Type::U32, span)
                    };
                    lbc.locals.insert(hl, native);
                }
                if let Some(hl) = item_binder {
                    lbc.locals.insert(hl, i_ml);
                }
            }
            ParLeafMode::Seq { idx_binder, item_binder } => {
                let src_ml = synth_slot.unwrap_or(l_ctx);
                let idx32 = super::emit_cast(&mut lbc, slime_mir::CastKind::U64ToU32Checked, Operand::copy_local(idx), Type::U32, span);
                let idx32_ml = lbc.value_local(idx32, Type::U32, span);
                if let Some(hl) = idx_binder {
                    let native = if self.check.pointer_width == super::PointerWidth::W64 {
                        lbc.value_local(Operand::copy_local(idx), Type::U64, span)
                    } else {
                        idx32_ml
                    };
                    lbc.locals.insert(hl, native);
                }
                if let Some(hl) = item_binder {
                    let item_ml = self.parallel_row(&mut lbc, src_ml, idx32_ml, span);
                    lbc.locals.insert(hl, item_ml);
                }
            }
        }
        if let Some(acc) = acc {
            let elem_val = self.lower_block_coerced(&mut lbc, body, Some(&elem_ty)).unwrap_or(Operand::Const(zero.clone()));
            let next_acc = lbc.value(
                elem_ty.clone(),
                Rvalue::BinaryOp { op: reduce_op, lhs: Operand::copy_local(acc), rhs: elem_val },
                span,
            );
            lbc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
        } else {
            self.lower_block(&mut lbc, body);
        }
        let next_idx = lbc.value(
            Type::U64,
            Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(1)) },
            span,
        );
        lbc.emit(Statement::Assign { place: Place::local(idx), rvalue: Rvalue::Use(next_idx), span });
        lbc.jumps(head);
        lbc.cur_block = done_bb;
        lbc.terminated = false;
        lbc.emit(Statement::Assign {
            place: Place::local(l_out).deref(),
            rvalue: Rvalue::Use(acc.map_or_else(|| Operand::Const(zero.clone()), Operand::copy_local)),
            span,
        });
        lbc.func.block_mut(lbc.cur_block).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
        let leaf_fid = self.module.add_function(lbc.func);

        // merge(left: &elem_ty, right: &elem_ty, out: &mut elem_ty, ctx: U64) -> Unit
        let merge_name = format!("__par_merge_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut mf = Function::new(merge_name, Type::Unit, span);
        let m_l = mf.add_param("left", ref_ty.clone(), true, span);
        let m_r = mf.add_param("right", ref_ty, true, span);
        let m_out = mf.add_param("out", ref_mut_ty, true, span);
        let _m_ctx = mf.add_param("ctx", Type::U64, false, span);
        let m_entry = mf.add_block();
        mf.entry_block = m_entry;
        let mut mbc = BodyCtx::empty(mf, m_entry);
        let sum = if effects_only {
            Operand::Const(zero.clone())
        } else {
            let lv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_l).deref())), span);
            let rv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_r).deref())), span);
            mbc.value(elem_ty.clone(), Rvalue::BinaryOp { op: reduce_op, lhs: lv, rhs: rv }, span)
        };
        mbc.emit(Statement::Assign { place: Place::local(m_out).deref(), rvalue: Rvalue::Use(sum), span });
        mbc.func.block_mut(mbc.cur_block).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
        let merge_fid = self.module.add_function(mbc.func);

        let par_stub = {
            let mut pf = Function::new(format!("__par_reduce_{}", self.synth_counter), elem_ty.clone(), span);
            self.synth_counter += 1;
            pf.add_param("threads", Type::U64, false, span);
            pf.add_param("len", Type::U64, false, span);
            pf.add_param("leaf", Type::U64, false, span);
            pf.add_param("identity", elem_ty.clone(), false, span);
            pf.add_param("ctx", Type::U64, false, span);
            pf.intrinsic = Some(MirIntrinsic::ParForReduce {
                elem_ty: elem_ty.clone(),
                map_leaf: leaf_fid,
                merge: merge_fid,
            });
            self.module.add_function(pf)
        };
        let out = self.call_stub(
            bc,
            par_stub,
            vec![
                Operand::Const(ConstValue::U64(0)),
                len_u64,
                Operand::Const(ConstValue::U64(0)),
                Operand::Const(zero),
                ctx_op,
            ],
            elem_ty,
            span,
        );
        if let Some(e) = env {
            self.drop_env(bc, &e, span);
        }
        if effects_only { Operand::Const(ConstValue::Unit) } else { out }
    }

    fn pack_locals_env(
        &mut self,
        bc: &mut BodyCtx,
        hls: &[HirLocal],
        mut extra: Vec<EnvCap>,
        reject_tables: bool,
        span: MirSpan,
    ) -> Option<PackedEnv> {
        let mut caps = Vec::with_capacity(hls.len() + extra.len());
        for &hl in hls {
            let ml = bc.locals[&hl];
            let ty = bc.func.locals[ml.index()].ty.clone();
            if reject_tables && matches!(ty, Type::Table(_)) {
                let name = self.hir.local(hl).map_or("?", |l| l.name.as_str());
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!(
                        "cannot capture owned `String`/`Vec`/table `{name}` directly across threads"
                    ))
                    .with_code("E0323")
                    .with_primary(
                        slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                        "pass a read-only view (e.g. `s.as_str()` or `xs[..]`) instead",
                    ),
                );
                return None;
            }
            let op = match &ty {
                Type::Struct(sid) if self.module.shared_structs.contains_key(sid) => {
                    self.copy_carrier(bc, &Place::local(ml), *sid, span)
                }
                _ => self.read_place_op(&bc.func, Place::local(ml)),
            };
            caps.push(EnvCap { hl: Some(hl), ty, op });
        }
        caps.append(&mut extra);

        let has_view = caps.iter().any(|c| self.ty_has_view(&c.ty));
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__t12_env_{}", self.synth_counter),
            fields: caps
                .iter()
                .enumerate()
                .map(|(i, c)| FieldDef {
                    name: format!("f{i}"),
                    ty: c.ty.clone(),
                    span,
                    default_value: None,
                })
                .collect(),
            is_copy: false,
            is_world: false,
            span,
        });
        self.synth_counter += 1;
        if has_view {
            self.module.view_structs.insert(env_sid);
        }
        let env_ty = Type::Struct(env_sid);
        let sh_sid = self.ensure_shared_struct(env_ty.clone());
        let sh_ty = Type::Struct(sh_sid);
        // A lexical binding and its storage can differ: non-copy read
        // parameters are implicit references. Carry that distinction through
        // the environment so field projection and reborrowing start at the
        // referent in the worker, including for nested spawns.
        let fields = caps.iter().map(|c| {
            let implicit_ref = c.hl.is_some_and(|hl| bc.is_ref_param.get(&bc.locals[&hl]).copied().unwrap_or(false));
            EnvField { hl: c.hl, ty: c.ty.clone(), implicit_ref }
        }).collect();
        let ops: Vec<Operand> = caps.into_iter().map(|c| c.op).collect();
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(env_sid), operands: ops },
            span,
        });
        // Borrowed env wrapper: `drop_fn: None` frees only the env cell on join without dropping
        // outer `Shared<T>`, `Atomic*`, `Chan`, `Lock`, `str`, or slice owners.
        let new_fid = self.add_env_stub(
            "new",
            vec![("val", env_ty.clone(), false)],
            sh_ty.clone(),
            MirIntrinsic::SharedNew { inner_ty: env_ty.clone(), shared_struct: sh_sid },
            span,
        );
        let get_fid = self.add_env_stub(
            "get",
            vec![("s", sh_ty.clone(), false)],
            env_ty.clone(),
            MirIntrinsic::SharedGet { inner_ty: env_ty.clone(), shared_struct: sh_sid },
            span,
        );
        let drop_fid = self.add_env_stub(
            "drop",
            vec![("s", sh_ty.clone(), false)],
            Type::Unit,
            MirIntrinsic::SharedDrop { inner_ty: env_ty, shared_struct: sh_sid, drop_fn: None },
            span,
        );
        let sh_local = bc.new_temp(sh_ty, span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(sh_local)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        let ctx_u64 = bc.value(Type::U64, Rvalue::Use(Operand::Copy(Place::local(sh_local).field(0))), span);
        Some(PackedEnv { env_sid, sh_sid, sh_local, ctx_u64, get_fid, drop_fid, fields, clock_field: None })
    }

    fn add_env_stub(
        &mut self,
        tag: &str,
        params: Vec<(&str, Type, bool)>,
        ret: Type,
        intr: MirIntrinsic,
        span: MirSpan,
    ) -> FuncId {
        let mut f = Function::new(format!("__t12_env_{tag}_{}", self.synth_counter), ret, span);
        self.synth_counter += 1;
        for (pn, pt, is_ref) in params {
            f.add_param(pn, pt, is_ref, span);
        }
        f.intrinsic = Some(intr);
        self.module.add_function(f)
    }

    fn unpack_env(&mut self, bc: &mut BodyCtx, env: &PackedEnv, ctx_ml: LocalId, span: MirSpan) -> Option<LocalId> {
        let sh_ty = Type::Struct(env.sh_sid);
        let sh_tmp = bc.new_temp(sh_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(sh_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(env.sh_sid),
                operands: vec![Operand::copy_local(ctx_ml)],
            },
            span,
        });
        let env_val = bc.new_temp(Type::Struct(env.env_sid), span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(env.get_fid),
            args: vec![Operand::Move(Place::local(sh_tmp))],
            dst: Some(Place::local(env_val)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        let mut synth_slot = None;
        for (fi, field) in env.fields.iter().enumerate() {
            let fty = &field.ty;
            let fp = Place::local(env_val).field(fi as u32);
            let op = match fty {
                Type::Struct(sid) if self.module.shared_structs.contains_key(sid) => {
                    self.copy_carrier(bc, &fp, *sid, span)
                }
                _ => self.read_place_op(&bc.func, fp),
            };
            let ml = bc.value_local(op, fty.clone(), span);
            if env.clock_field == Some(fi) {
                bc.fixed_clock = Some(ml);
                bc.func.needs.caps.remove("Clock");
            } else if let Some(hl) = field.hl {
                bc.locals.insert(hl, ml);
                if field.implicit_ref {
                    bc.is_ref_param.insert(ml, true);
                }
            } else {
                synth_slot = Some(ml);
            }
        }
        synth_slot
    }

    fn drop_env(&mut self, bc: &mut BodyCtx, env: &PackedEnv, span: MirSpan) {
        let _ = self.call_stub(bc, env.drop_fid, vec![Operand::Move(Place::local(env.sh_local))], Type::Unit, span);
    }

    fn ty_has_view(&self, ty: &Type) -> bool {
        match ty {
            Type::Slice { .. } | Type::Ref { .. } | Type::ColumnsView { .. } => true,
            Type::Struct(sid) => self.module.view_structs.contains(sid),
            Type::Array(inner, _) => self.ty_has_view(inner),
            _ => false,
        }
    }
}

struct EnvCap {
    hl: Option<HirLocal>,
    ty: Type,
    op: Operand,
}

struct EnvField {
    hl: Option<HirLocal>,
    ty: Type,
    implicit_ref: bool,
}

struct PackedEnv {
    env_sid: StructId,
    sh_sid: StructId,
    sh_local: LocalId,
    ctx_u64: Operand,
    get_fid: FuncId,
    drop_fid: FuncId,
    fields: Vec<EnvField>,
    clock_field: Option<usize>,
}

enum LoSource {
    Const(u64),
    Ctx,
    EnvSlot,
}

fn par_binders(binders: &[(bool, slime_hir::HirPattern)]) -> (Option<HirLocal>, Option<HirLocal>) {
    let binding = |pat: &slime_hir::HirPattern| match &pat.kind {
        HirPatternKind::Binding { local, .. } => Some(*local),
        _ => None,
    };
    match binders {
        [(_, index), (_, item)] => (binding(index), binding(item)),
        [(_, item)] => (None, binding(item)),
        _ => (None, None),
    }
}

enum ParLeafMode {
    Range {
        idx_binder: Option<HirLocal>,
        item_binder: Option<HirLocal>,
        binder_ty: Type,
        lo_source: LoSource,
    },
    Seq {
        idx_binder: Option<HirLocal>,
        item_binder: Option<HirLocal>,
    },
}

struct ParReduceSpec<'a> {
    len_u64: Operand,
    ctx_op: Operand,
    single_u64: Option<HirLocal>,
    env: Option<PackedEnv>,
    body: &'a HirBlock,
    elem_ty: Type,
    is_float: bool,
    zero: ConstValue,
    mode: ParLeafMode,
}

struct ParRange<'a> {
    binders: &'a [(bool, slime_hir::HirPattern)],
    lo_e: &'a HirExpr,
    hi_e: &'a HirExpr,
    inclusive: bool,
    body: &'a HirBlock,
    elem_ty: Type,
    is_float: bool,
    zero: ConstValue,
}

fn dedup_outer_locals(bc: &BodyCtx, free: Vec<HirLocal>) -> Vec<HirLocal> {
    let mut out = Vec::new();
    for hl in free {
        if bc.locals.contains_key(&hl) && !out.contains(&hl) {
            out.push(hl);
        }
    }
    out
}

fn unwrap_spawn_expr(e: &HirExpr) -> Option<&HirExpr> {
    if let HirExprKind::Call { callee, args, .. } = &e.kind {
        if matches!(&callee.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::FnSpawn), .. }) {
            return args.first().map(|a| match &a.value.kind {
                HirExprKind::Closure { body, .. } => body.as_ref(),
                _ => &a.value,
            });
        }
    }
    None
}
