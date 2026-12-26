//! T12 MIR lowering: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`, structured
//! `tasks { spawn { ... }; ... }` scopes, and deterministic binary chunk-tree `par for` reductions.

use std::collections::HashMap;

use slime_check::Ty;
use slime_hir::{
    BuiltinSym, HirBlock, HirCallArg, HirExpr, HirExprKind, HirPatternKind, HirStmtKind,
    LocalId as HirLocal, Resolution,
};
use slime_mir::{
    BinOp, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Operand, Place, Rvalue,
    Span as MirSpan, Statement, Terminator, Type,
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
        let (name, intr) = match kind {
            ConcKind::AtomicU64 => ("__conc_au64_drop", MirIntrinsic::AtomicU64Drop),
            ConcKind::AtomicBool => ("__conc_abool_drop", MirIntrinsic::AtomicBoolDrop),
            ConcKind::Chan => ("__conc_chan_drop", MirIntrinsic::ChanDrop),
            ConcKind::Lock => ("__conc_lock_drop", MirIntrinsic::LockDrop),
        };
        let fid = self.get_or_add_conc_stub(name.to_owned(), vec![("h", Type::U64, false)], Type::Unit, intr, span);
        let _ = self.call_stub(bc, fid, vec![Operand::copy_local(ml)], Type::Unit, span);
        true
    }

    /// Lowers static constructors & instance methods on `AtomicU64`, `AtomicBool`, `Chan<T>`, and `Lock<T>`.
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
                let key = format!("__conc_chan_new_{:?}", elem_ty);
                let fid = self.get_or_add_conc_stub(key, vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![cap], Type::U64, span))
            }
            (Ty::Chan(elem_chk), "send") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let v = self.lower_expr(bc, &args[0].value);
                let key = format!("__conc_chan_send_{:?}", elem_ty);
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("v", elem_ty.clone(), false)], Type::Bool, MirIntrinsic::ChanSend { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![h, v], Type::Bool, span))
            }
            (Ty::Chan(elem_chk), "recv") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let h = self.lower_expr(bc, base);
                let slot = bc.value_local(super::default_const_for_type(&elem_ty), elem_ty.clone(), span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_recv_{:?}", elem_ty);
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
                        operands: vec![Operand::copy_local(slot)],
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
                let slot = bc.value_local(super::default_const_for_type(&elem_ty), elem_ty.clone(), span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span,
                });
                let key = format!("__conc_chan_try_recv_{:?}", elem_ty);
                let fid = self.get_or_add_conc_stub(key, vec![("h", Type::U64, false), ("o", ref_ty, true)], Type::I32, MirIntrinsic::ChanTryRecv { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![h, Operand::Move(Place::local(rp))], Type::I32, span))
            }
            (Ty::Chan(_), "close") if args.is_empty() => {
                let h = self.lower_expr(bc, base);
                let fid = self.get_or_add_conc_stub("__conc_chan_close".into(), vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::ChanClose, span);
                Some(self.call_stub(bc, fid, vec![h], Type::Unit, span))
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Lock(_)) && args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let elem_ty = self.operand_ty(&bc.func, &v);
                let key = format!("__conc_lock_new_{:?}", elem_ty);
                let fid = self.get_or_add_conc_stub(key, vec![("i", elem_ty.clone(), false)], Type::U64, MirIntrinsic::LockNew { elem_ty }, span);
                Some(self.call_stub(bc, fid, vec![v], Type::U64, span))
            }
            (Ty::Lock(elem_chk), "with") if args.len() == 1 => {
                let HirExprKind::Closure { params, body, .. } = &args[0].value.kind else {
                    return Some(Operand::Const(ConstValue::I64(0)));
                };
                let elem_ty = self.lower_checked_ty(elem_chk);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                let cb_name = format!("__lock_cb_{}", self.synth_counter);
                self.synth_counter += 1;
                let mut cb = Function::new(cb_name, Type::I64, span);
                let p_ml = cb.add_param("val", ref_ty, true, span);
                let _extra = cb.add_param("extra", Type::U64, false, span);
                let entry = cb.add_block();
                cb.entry_block = entry;
                let mut cbc = BodyCtx::empty(cb, entry);
                cbc.is_ref_param.insert(p_ml, true);
                let mut bound = Vec::new();
                if let Some((_, pat, _)) = params.first() {
                    if let HirPatternKind::Binding { local, .. } = &pat.kind {
                        bound.push(*local);
                        cbc.locals.insert(*local, p_ml);
                    }
                }
                let mut free = Vec::new();
                collect_free_locals_expr(body, &bound, &mut free);
                for hl in free {
                    if bc.locals.contains_key(&hl) {
                        let name = self.hir.local(hl).map_or("?", |l| l.name.as_str());
                        self.diagnostics.push(
                            slime_diagnostics::Diagnostic::error(format!(
                                "`Lock.with` closure cannot capture outer local `{name}`"
                            ))
                            .with_code("E0323")
                            .with_primary(
                                slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                                "pass values through the locked state or compute outside `with`",
                            ),
                        );
                        return Some(Operand::Const(ConstValue::I64(0)));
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
                Some(self.call_stub(bc, fid, vec![h, Operand::Const(ConstValue::U64(0))], Type::I64, span))
            }
            _ => None,
        }
    }

    fn coerce_u64(&self, bc: &mut BodyCtx, op: Operand, span: MirSpan) -> Operand {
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

    /// Lowers contextual `tasks { spawn { ... }; ... }` into `MirIntrinsic::TaskScopeRun`.
    pub(super) fn lower_tasks_scope(&mut self, bc: &mut BodyCtx, block: &HirBlock, span: MirSpan) -> Operand {
        let mut spawn_bodies: Vec<&HirExpr> = Vec::new();
        for stmt in &block.stmts {
            if let HirStmtKind::Expr { expr: e, .. } = &stmt.kind {
                if let Some(body) = unwrap_spawn_expr(e) {
                    spawn_bodies.push(body);
                    continue;
                }
                let _ = self.lower_expr(bc, e);
            } else {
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

        // Collect every distinct outer local captured across tasks. `TaskScopeRun` carries a single
        // portable `ctx: u64` handle across VM, Cranelift, native, and wasm32; reject extra or
        // non-`u64` captures explicitly with `E0323` instead of dropping them.
        let mut captured: Vec<HirLocal> = Vec::new();
        for b in &spawn_bodies {
            let mut free = Vec::new();
            collect_free_locals_expr(b, &[], &mut free);
            for hl in free {
                if bc.locals.contains_key(&hl) && !captured.contains(&hl) {
                    captured.push(hl);
                }
            }
        }
        let shared_hl: Option<HirLocal> = match captured.as_slice() {
            [] => None,
            [only] if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => Some(*only),
            _ => {
                let names: Vec<&str> = captured
                    .iter()
                    .map(|hl| self.hir.local(*hl).map_or("?", |l| l.name.as_str()))
                    .collect();
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!(
                        "`tasks` scope captures unsupported locals ({}); at most one shared `u64` handle is supported",
                        names.join(", ")
                    ))
                    .with_code("E0323")
                    .with_primary(
                        slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                        "combine shared state into one `AtomicU64`/`AtomicBool`/`Chan`/`Lock`",
                    ),
                );
                return Operand::Const(ConstValue::Unit);
            }
        };
        let ctx_op = shared_hl
            .and_then(|hl| bc.locals.get(&hl).copied())
            .map(Operand::copy_local)
            .unwrap_or(Operand::Const(ConstValue::U64(0)));

        let mut task_fids = Vec::with_capacity(spawn_bodies.len());
        for body in spawn_bodies {
            let tname = format!("__task_fn_{}", self.synth_counter);
            self.synth_counter += 1;
            let mut tf = Function::new(tname, Type::I32, span);
            let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
            let entry = tf.add_block();
            tf.entry_block = entry;
            let mut tbc = BodyCtx::empty(tf, entry);
            if let Some(hl) = shared_hl {
                tbc.locals.insert(hl, ctx_ml);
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
            sf.add_param("ctx", Type::U64, false, span);
            sf.intrinsic = Some(MirIntrinsic::TaskScopeRun {
                tasks: task_fids,
                on_cancel: Vec::new(),
            });
            self.module.add_function(sf)
        };
        let _ = self.call_stub(bc, scope_fid, vec![ctx_op], Type::I32, span);
        Operand::Const(ConstValue::Unit)
    }

    /// Lowers contextual `par for x in iter { body }` into deterministic binary chunk-tree reduction.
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
            Type::U32 => ConstValue::U32(0),
            _ => ConstValue::I32(0),
        };
        if elem_ty == Type::Unit {
            return Operand::Const(ConstValue::Unit);
        }

        // Direct `MirIntrinsic::ParForReduce` path for `par for i in lo..hi { body }`,
        // dispatching deterministic binary chunk-tree reduction across real worker threads on native
        // LLVM / Cranelift and identically ordered recursive binary splitting on VM / wasm32.
        if let HirExprKind::Range { start: Some(lo_e), end: Some(hi_e), inclusive } = &iter.kind {
            let r = ParRange { binders, lo_e, hi_e, inclusive: *inclusive, body, elem_ty, is_float, zero };
            return self.lower_par_for_range(bc, r, span);
        }

        // Bind source sequence once and run a deterministic reduction over its elements.
        let src_chk = self
            .check
            .expr_types
            .get(&iter.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
        let (storage, len_op) = match &src_chk {
            Some(Ty::VecList(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len = bc.value(Type::U32, Rvalue::TableLen { table: sp.clone() }, span);
                let view = self.buffer_view(bc, sp, false, span);
                (view, len)
            }
            Some(Ty::Array(_, Some(slime_check::ConstLen::Value(k)))) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                (holder, Operand::Const(ConstValue::U32(*k as u32)))
            }
            Some(Ty::Slice(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len = bc.value(Type::U32, Rvalue::Len(sp.clone()), span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                (holder, len)
            }
            _ => return Operand::Const(zero),
        };
        let acc = bc.value_local(Operand::Const(zero.clone()), elem_ty.clone(), span);
        let i_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
        let head = bc.func.add_block();
        let loop_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let cond = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i_ml), rhs: len_op }, span);
        bc.fork(cond, loop_bb, done, span);
        bc.cur_block = loop_bb;
        let cur_item = self.read_place_op(&bc.func, Place::local(storage).index(i_ml));
        let item_ty = self.operand_ty(&bc.func, &cur_item);
        let item_ml = bc.value_local(cur_item, item_ty, span);
        let mut saved: Vec<(HirLocal, Option<LocalId>)> = Vec::new();
        for (bi, (_, pat)) in binders.iter().enumerate() {
            if let HirPatternKind::Binding { local, .. } = &pat.kind {
                let target = if binders.len() == 2 && bi == 0 { i_ml } else { item_ml };
                saved.push((*local, bc.locals.insert(*local, target)));
            }
        }
        let val = self.lower_block_coerced(bc, body, Some(&elem_ty)).unwrap_or(Operand::Const(zero));
        let op = if is_float { BinOp::FAdd } else { BinOp::WrapAdd };
        let next_acc = bc.value(elem_ty, Rvalue::BinaryOp { op, lhs: Operand::copy_local(acc), rhs: val }, span);
        bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
        let next_i = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i_ml), rhs: Operand::Const(ConstValue::U32(1)) }, span);
        bc.emit(Statement::Assign { place: Place::local(i_ml), rvalue: Rvalue::Use(next_i), span });
        bc.jumps(head);
        for (hl, prev) in saved.into_iter().rev() {
            if let Some(old) = prev { bc.locals.insert(hl, old); } else { bc.locals.remove(&hl); }
        }
        bc.cur_block = done;
        bc.terminated = false;
        self.read_place_op(&bc.func, Place::local(acc))
    }

    fn lower_par_for_range(&mut self, bc: &mut BodyCtx, r: ParRange<'_>, span: MirSpan) -> Operand {
        let ParRange { binders, lo_e, hi_e, inclusive, body, elem_ty, is_float, zero } = r;
        let lo_val = self.lower_expr(bc, lo_e);
        let lo_u64 = self.coerce_u64(bc, lo_val, span);
        let hi_val = self.lower_expr(bc, hi_e);
        let hi_raw = self.coerce_u64(bc, hi_val, span);
        let hi_u64 = if inclusive {
            bc.value(
                Type::U64,
                Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: hi_raw, rhs: Operand::Const(ConstValue::U64(1)) },
                span,
            )
        } else {
            hi_raw
        };
        let len_u64 = bc.value(
            Type::U64,
            Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: hi_u64.clone(), rhs: lo_u64.clone() },
            span,
        );
        // Bake constant `lo` into `map_leaf` or capture at most one `u64` local via `user_ctx`.
        let lo_const = match &lo_e.kind {
            HirExprKind::Literal(slime_syntax::ast::Literal::Int { base, text, .. }) => {
                u64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            _ => None,
        };
        let mut free_hls = Vec::new();
        let mut bound = Vec::new();
        super::collect_free_locals_block(body, &mut bound, &mut free_hls);
        let binder_hl = binders.first().and_then(|(_, p)| match &p.kind {
            HirPatternKind::Binding { local, .. } => Some(*local),
            _ => None,
        });
        let mut captured: Vec<HirLocal> = Vec::new();
        for hl in free_hls {
            if Some(hl) != binder_hl && bc.locals.contains_key(&hl) && !captured.contains(&hl) {
                captured.push(hl);
            }
        }
        // Use `user_ctx` for a single captured `u64` when `lo` is constant, or for runtime `lo`
        // itself when there are no captures; otherwise run the exact deterministic range loop so
        // no outer capture is ever silently dropped.
        let (cap_hl, ctx_op, lo_from_ctx) = if lo_const.is_some() && captured.is_empty() {
            (None, Operand::Const(ConstValue::U64(0)), false)
        } else if lo_const.is_some()
            && captured.len() == 1
            && bc.func.locals[bc.locals[&captured[0]].index()].ty == Type::U64
        {
            (Some(captured[0]), Operand::copy_local(bc.locals[&captured[0]]), false)
        } else if lo_const.is_none() && captured.is_empty() {
            (None, Operand::copy_local(bc.value_local(lo_u64.clone(), Type::U64, span)), true)
        } else {
            return self.lower_par_for_range_seq(bc, SeqRange { binder_hl, lo_u64, hi_u64, body, elem_ty, is_float, zero }, span);
        };
        let binder_ty = self
            .check
            .expr_types
            .get(&lo_e.id)
            .or_else(|| self.check.expr_types.get(&hi_e.id))
            .map(|t| self.lower_checked_ty(&slime_check::ty::subst_ty(t, &self.type_args)))
            .unwrap_or(Type::U64);
        let lo_off = lo_const.unwrap_or(0);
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
        if let Some(hl) = cap_hl {
            lbc.locals.insert(hl, l_ctx);
        }
        let acc = lbc.value_local(Operand::Const(zero.clone()), elem_ty.clone(), span);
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
        let raw_i = if lo_from_ctx {
            lbc.value(
                Type::U64,
                Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(l_ctx) },
                span,
            )
        } else if lo_off == 0 {
            Operand::copy_local(idx)
        } else {
            lbc.value(
                Type::U64,
                Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(lo_off)) },
                span,
            )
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
        if let Some(hl) = binder_hl {
            lbc.locals.insert(hl, i_ml);
        }
        let elem_val = self.lower_block_coerced(&mut lbc, body, Some(&elem_ty)).unwrap_or(Operand::Const(zero.clone()));
        let next_acc = lbc.value(
            elem_ty.clone(),
            Rvalue::BinaryOp { op: reduce_op, lhs: Operand::copy_local(acc), rhs: elem_val },
            span,
        );
        lbc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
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
            rvalue: Rvalue::Use(Operand::copy_local(acc)),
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
        let lv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_l).deref())), span);
        let rv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_r).deref())), span);
        let sum = mbc.value(elem_ty.clone(), Rvalue::BinaryOp { op: reduce_op, lhs: lv, rhs: rv }, span);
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
        self.call_stub(
            bc,
            par_stub,
            vec![
                Operand::Const(ConstValue::U64(0)),
                len_u64,
                Operand::Const(ConstValue::U64(64)),
                Operand::Const(zero),
                ctx_op,
            ],
            elem_ty,
            span,
        )
    }
    fn lower_par_for_range_seq(&mut self, bc: &mut BodyCtx, r: SeqRange<'_>, span: MirSpan) -> Operand {
        let SeqRange { binder_hl, lo_u64, hi_u64, body, elem_ty, is_float, zero } = r;
        let reduce_op = if is_float { BinOp::FAdd } else { BinOp::WrapAdd };
        let acc = bc.value_local(Operand::Const(zero.clone()), elem_ty.clone(), span);
        let idx = bc.value_local(lo_u64, Type::U64, span);
        let hi_ml = bc.value_local(hi_u64, Type::U64, span);
        let head = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(hi_ml) },
            span,
        );
        bc.fork(cond, body_bb, done_bb, span);
        bc.cur_block = body_bb;
        let prev = binder_hl.and_then(|hl| bc.locals.insert(hl, idx));
        let val = self.lower_block_coerced(bc, body, Some(&elem_ty)).unwrap_or(Operand::Const(zero));
        let next_acc = bc.value(elem_ty, Rvalue::BinaryOp { op: reduce_op, lhs: Operand::copy_local(acc), rhs: val }, span);
        bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
        let next_idx = bc.value(
            Type::U64,
            Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(1)) },
            span,
        );
        bc.emit(Statement::Assign { place: Place::local(idx), rvalue: Rvalue::Use(next_idx), span });
        bc.jumps(head);
        if let Some(hl) = binder_hl {
            if let Some(old) = prev { bc.locals.insert(hl, old); } else { bc.locals.remove(&hl); }
        }
        bc.cur_block = done_bb;
        bc.terminated = false;
        self.read_place_op(&bc.func, Place::local(acc))
    }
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

struct SeqRange<'a> {
    binder_hl: Option<HirLocal>,
    lo_u64: Operand,
    hi_u64: Operand,
    body: &'a HirBlock,
    elem_ty: Type,
    is_float: bool,
    zero: ConstValue,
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
