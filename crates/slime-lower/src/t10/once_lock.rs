//! Dynamic `OnceLock<T>` MIR lowering (`OnceLock.new`, `.clone`, `.get`, `.set`, `.get_or_init`).

use std::collections::HashSet;

use slime_check::{ClosureKind, Ty};
use slime_hir::{HirCallArg, HirExpr, HirExprKind, HirId};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, EnumId, FieldDef, FuncId, Function, MirIntrinsic, Operand,
    Place, Rvalue, Span as MirSpan, Statement, StructDef, StructId, Terminator, Type,
};

use super::closures::ClosureSig;
use super::{BodyCtx, MirLowerCtx};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum OnceLockOp {
    New,
    Clone,
    Drop,
    IsInit,
    Begin,
    Commit,
    Abort,
    Read,
}

impl<'a> MirLowerCtx<'a> {
    pub(in crate::mir_lower) fn ensure_once_lock_struct(&mut self, inner_ty: Type) -> StructId {
        if let Some(&sid) = self.t10.once_lock_structs.get(&inner_ty) {
            return sid;
        }
        let idx = self.t10.once_lock_structs.len();
        let sp = MirSpan::new(0, 0, 0);
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__OnceLock_{idx}"),
            fields: vec![FieldDef {
                name: "ptr".into(),
                ty: Type::U64,
                span: sp,
                default_value: None,
            }],
            is_copy: false,
            is_world: false,
            span: sp,
        });
        self.module.once_lock_structs.insert(sid, inner_ty.clone());
        self.t10.once_lock_structs.insert(inner_ty, sid);
        sid
    }

    pub(super) fn ensure_once_lock_stub(&mut self, inner_ty: &Type, op: OnceLockOp) -> FuncId {
        let sid = self.ensure_once_lock_struct(inner_ty.clone());
        if let Some(&fid) = self.t10.once_lock_stubs.get(&(sid, op)) {
            return fid;
        }
        let s_ty = Type::Struct(sid);
        let sp = MirSpan::new(0, 0, 0);
        let fid = match op {
            OnceLockOp::New => {
                let mut f = Function::new(format!("__once_lock_new_{}", sid.0), s_ty, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockNew {
                    elem_ty: inner_ty.clone(),
                    once_struct: sid,
                });
                self.module.add_function(f)
            }
            OnceLockOp::Clone => {
                let mut f = Function::new(format!("__once_lock_clone_{}", sid.0), s_ty.clone(), sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockClone { once_struct: sid });
                self.module.add_function(f)
            }
            OnceLockOp::Drop => {
                let drop_fn = self.ensure_value_drop_fn(inner_ty);
                let mut f = Function::new(format!("__once_lock_drop_{}", sid.0), Type::Unit, sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockDrop {
                    elem_ty: inner_ty.clone(),
                    once_struct: sid,
                    drop_fn,
                });
                self.module.add_function(f)
            }
            OnceLockOp::IsInit => {
                let mut f = Function::new(format!("__once_lock_is_init_{}", sid.0), Type::Bool, sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockIsInit { once_struct: sid });
                self.module.add_function(f)
            }
            OnceLockOp::Begin => {
                let mut f = Function::new(format!("__once_lock_begin_{}", sid.0), Type::U32, sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockBegin { once_struct: sid });
                self.module.add_function(f)
            }
            OnceLockOp::Commit => {
                let mut f = Function::new(format!("__once_lock_commit_{}", sid.0), Type::Unit, sp);
                f.add_param("c", s_ty, false, sp);
                f.add_param("v", inner_ty.clone(), false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockCommit {
                    elem_ty: inner_ty.clone(),
                    once_struct: sid,
                });
                self.module.add_function(f)
            }
            OnceLockOp::Abort => {
                let mut f = Function::new(format!("__once_lock_abort_{}", sid.0), Type::Unit, sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockAbort { once_struct: sid });
                self.module.add_function(f)
            }
            OnceLockOp::Read => {
                let ret_ty = if self.module.is_type_copy(inner_ty) {
                    inner_ty.clone()
                } else {
                    Type::Ref {
                        mutable: false,
                        inner: Box::new(inner_ty.clone()),
                    }
                };
                let mut f = Function::new(format!("__once_lock_read_{}", sid.0), ret_ty, sp);
                f.add_param("c", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::OnceLockRead {
                    elem_ty: inner_ty.clone(),
                    once_struct: sid,
                });
                self.module.add_function(f)
            }
        };
        self.t10.once_lock_stubs.insert((sid, op), fid);
        fid
    }

    /// Synthesizes a drop helper `fn(p: &mut T)` covering both T10 handles and `Table`/`Columns`/user `Drop`.
    pub(crate) fn ensure_value_drop_fn(&mut self, ty: &Type) -> Option<FuncId> {
        let has_t10 = super::t10_owned_contains(&self.module, ty);
        let has_mir_drop = self.module.type_needs_drop(ty);
        if !has_t10 && !has_mir_drop {
            return None;
        }
        if let Some(&fid) = self.t10.value_drop_fns.get(ty) {
            return Some(fid);
        }
        let idx = self.t10.value_drop_fns.len();
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(format!("__val_drop_{idx}"), Type::Unit, sp);
        let p_ml = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(ty.clone()) }, true, sp);
        let bb = f.add_block();
        f.entry_block = bb;
        let fid = self.module.add_function(f);
        self.t10.value_drop_fns.insert(ty.clone(), fid);
        let func = self.module.functions[fid.index()].clone();
        let mut bc = BodyCtx::empty(func, bb);
        bc.is_ref_param.insert(p_ml, true);
        let place = Place::local(p_ml).deref();
        if has_t10 {
            self.emit_t10_drop_place(&mut bc, place.clone(), ty, sp);
        }
        if has_mir_drop && !has_t10 {
            bc.emit(Statement::Drop { place, span: sp });
        } else if has_mir_drop {
            // `emit_t10_drop_place` already emits `Statement::Drop` only for user drops;
            // emit `Statement::Drop` for any remaining table/columns fields inside `ty`.
            self.emit_non_t10_mir_drops(&mut bc, place, ty, sp);
        }
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
        }
        self.module.functions[fid.index()] = bc.func;
        Some(fid)
    }

    fn emit_non_t10_mir_drops(&self, bc: &mut BodyCtx, place: Place, ty: &Type, span: MirSpan) {
        if slime_mir::cleanup::type_has_user_drop(&self.module, &self.module.user_drops, ty) {
            return;
        }
        match ty {
            Type::Table(_) | Type::Columns(_) => {
                bc.emit(Statement::Drop { place, span });
            }
            Type::Struct(sid)
                if !self.module.shared_structs.contains_key(sid)
                    && !self.module.once_lock_structs.contains_key(sid)
                    && !self.module.fat_ptr_structs.contains_key(sid) =>
            {
                let fields: Vec<(u32, Type)> = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (i as u32, f.ty.clone()))
                    .collect();
                for (fi, fty) in fields {
                    if self.module.type_needs_drop(&fty) {
                        self.emit_non_t10_mir_drops(bc, place.clone().field(fi), &fty, span);
                    }
                }
            }
            Type::Tuple(ts) => {
                for (i, t) in ts.iter().enumerate() {
                    if self.module.type_needs_drop(t) {
                        self.emit_non_t10_mir_drops(bc, place.clone().field(i as u32), t, span);
                    }
                }
            }
            _ => {}
        }
    }

    pub(in crate::mir_lower) fn is_copy_env_type(&self, ty: &Type) -> bool {
        let mut vs = HashSet::new();
        let mut ve = HashSet::new();
        self.is_copy_env_inner(ty, &mut vs, &mut ve)
    }

    fn is_copy_env_inner(
        &self,
        ty: &Type,
        vs: &mut HashSet<StructId>,
        ve: &mut HashSet<EnumId>,
    ) -> bool {
        match ty {
            Type::Ref { .. } | Type::Table(_) | Type::Columns(_) | Type::Slice { .. } => false,
            Type::Struct(sid) => {
                if self.module.shared_structs.contains_key(sid)
                    || self.module.once_lock_structs.contains_key(sid)
                    || self.module.fat_ptr_structs.get(sid).is_some_and(|d| d.owned)
                    || self.module.user_drops.struct_drops.contains_key(sid)
                {
                    return false;
                }
                if !vs.insert(*sid) {
                    return true;
                }
                let ok = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .all(|f| self.is_copy_env_inner(&f.ty, vs, ve));
                vs.remove(sid);
                ok
            }
            Type::Enum(eid) => {
                if self.module.user_drops.enum_drops.contains_key(eid) {
                    return false;
                }
                if !ve.insert(*eid) {
                    return true;
                }
                let ok = self.module.enums[eid.index()]
                    .variants
                    .iter()
                    .flat_map(|v| v.payload.iter())
                    .all(|pt| self.is_copy_env_inner(pt, vs, ve));
                ve.remove(eid);
                ok
            }
            Type::Tuple(ts) => ts.iter().all(|t| self.is_copy_env_inner(t, vs, ve)),
            Type::Array(inner, _) => self.is_copy_env_inner(inner, vs, ve),
            _ => self.module.is_type_copy(ty),
        }
    }

    pub(super) fn ensure_fat_clone_stub(&mut self, fat_sid: StructId) -> FuncId {
        if let Some(&fid) = self.t10.fat_clone_stubs.get(&fat_sid) {
            return fid;
        }
        let f_ty = Type::Struct(fat_sid);
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(format!("__fat_clone_{}", fat_sid.0), f_ty.clone(), sp);
        f.add_param("f", f_ty, false, sp);
        f.intrinsic = Some(MirIntrinsic::FatPtrClone { fat_struct: fat_sid });
        let fid = self.module.add_function(f);
        self.t10.fat_clone_stubs.insert(fat_sid, fid);
        fid
    }

    fn call_once_stub(
        &self,
        bc: &mut BodyCtx,
        stub: FuncId,
        args: Vec<Operand>,
        ret_ty: Type,
        span: MirSpan,
    ) -> Operand {
        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(stub),
            args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::mir_lower) fn lower_once_lock_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        base_chk: &Ty,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let unwrapped = match base_chk {
            Ty::View(inner) | Ty::MutView(inner)
                if matches!(inner.as_ref(), Ty::OnceLock(_)) =>
            {
                inner.as_ref()
            }
            other => other,
        };
        match (unwrapped, method) {
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::OnceLock(_)) && args.is_empty() => {
                let call_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
                let Ty::OnceLock(elem_chk) = call_ty else {
                    return Some(Operand::Const(ConstValue::Unit));
                };
                let elem_ty = self.lower_checked_ty(&elem_chk);
                let sid = self.ensure_once_lock_struct(elem_ty.clone());
                let stub = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::New);
                Some(self.call_once_stub(bc, stub, Vec::new(), Type::Struct(sid), span))
            }
            (Ty::OnceLock(elem_chk), "clone") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let sid = self.ensure_once_lock_struct(elem_ty.clone());
                let stub = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Clone);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, sid, span);
                Some(self.call_once_stub(bc, stub, vec![recv], Type::Struct(sid), span))
            }
            (Ty::OnceLock(elem_chk), "get") if args.is_empty() => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let sid = self.ensure_once_lock_struct(elem_ty.clone());
                let is_init_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::IsInit);
                let read_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Read);
                let read_ty = if self.module.is_type_copy(&elem_ty) {
                    elem_ty.clone()
                } else {
                    Type::Ref { mutable: false, inner: Box::new(elem_ty) }
                };
                let opt_eid = self.ensure_option_enum(read_ty.clone());
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv_local = bc.new_temp(Type::Struct(sid), span);
                let c0 = self.copy_carrier(bc, &recv_place, sid, span);
                bc.emit(Statement::Assign {
                    place: Place::local(recv_local),
                    rvalue: Rvalue::Use(c0),
                    span,
                });
                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                let ready = self.call_once_stub(bc, is_init_fn, vec![c_arg], Type::Bool, span);
                let out = bc.new_temp(Type::Enum(opt_eid), span);
                let some_bb = bc.func.add_block();
                let none_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: ready,
                    then_block: some_bb,
                    else_block: none_bb,
                    span,
                });
                bc.cur_block = some_bb;
                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                let val = self.call_once_stub(bc, read_fn, vec![c_arg], read_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: opt_eid, variant: 1 },
                        operands: vec![val],
                    },
                    span,
                });
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                bc.cur_block = none_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: opt_eid, variant: 0 },
                        operands: Vec::new(),
                    },
                    span,
                });
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                bc.cur_block = join_bb;
                Some(Operand::Move(Place::local(out)))
            }
            (Ty::OnceLock(elem_chk), "set") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let sid = self.ensure_once_lock_struct(elem_ty.clone());
                let begin_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Begin);
                let commit_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Commit);
                let res_eid = self.ensure_result_enum(Type::Unit, elem_ty.clone());
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv_local = bc.new_temp(Type::Struct(sid), span);
                let c0 = self.copy_carrier(bc, &recv_place, sid, span);
                bc.emit(Statement::Assign {
                    place: Place::local(recv_local),
                    rvalue: Rvalue::Use(c0),
                    span,
                });
                let val_op = self.lower_expr_coerced(bc, &args[0].value, &elem_ty, span);
                super::mark_moved_expr(bc, &args[0].value);
                let val_local = bc.value_local(val_op, elem_ty.clone(), span);
                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                let state = self.call_once_stub(bc, begin_fn, vec![c_arg], Type::U32, span);
                let won = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: state,
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                let out = bc.new_temp(Type::Enum(res_eid), span);
                let ok_bb = bc.func.add_block();
                let err_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: won,
                    then_block: ok_bb,
                    else_block: err_bb,
                    span,
                });
                bc.cur_block = ok_bb;
                let v_commit = self.read_place_op(&bc.func, Place::local(val_local));
                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                let _ = self.call_once_stub(bc, commit_fn, vec![c_arg, v_commit], Type::Unit, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: res_eid, variant: 0 },
                        operands: vec![Operand::Const(ConstValue::Unit)],
                    },
                    span,
                });
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                bc.cur_block = err_bb;
                let v_err = self.read_place_op(&bc.func, Place::local(val_local));
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: res_eid, variant: 1 },
                        operands: vec![v_err],
                    },
                    span,
                });
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                bc.cur_block = join_bb;
                Some(Operand::Move(Place::local(out)))
            }
            (Ty::OnceLock(elem_chk), "get_or_init") if args.len() == 1 => {
                let elem_ty = self.lower_checked_ty(elem_chk);
                let sid = self.ensure_once_lock_struct(elem_ty.clone());
                let begin_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Begin);
                let commit_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Commit);
                let _abort_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Abort);
                let read_fn = self.ensure_once_lock_stub(&elem_ty, OnceLockOp::Read);
                let read_ty = if self.module.is_type_copy(&elem_ty) {
                    elem_ty.clone()
                } else {
                    Type::Ref { mutable: false, inner: Box::new(elem_ty.clone()) }
                };
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv_local = bc.new_temp(Type::Struct(sid), span);
                let c0 = self.copy_carrier(bc, &recv_place, sid, span);
                bc.emit(Statement::Assign {
                    place: Place::local(recv_local),
                    rvalue: Rvalue::Use(c0),
                    span,
                });

                let init_expr = &args[0].value;
                let is_inline = matches!(init_expr.kind, HirExprKind::Closure { .. });
                let fat_holder = if is_inline {
                    None
                } else {
                    let fat_sid = self.ensure_closure_struct(Vec::new(), elem_ty.clone());
                    let f_op = self.lower_expr_coerced(bc, init_expr, &Type::Struct(fat_sid), span);
                    super::mark_moved_expr(bc, init_expr);
                    let f_local = bc.value_local(f_op, Type::Struct(fat_sid), span);
                    Some((fat_sid, f_local))
                };

                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                let state = self.call_once_stub(bc, begin_fn, vec![c_arg], Type::U32, span);
                let won = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: state,
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                let init_bb = bc.func.add_block();
                let skip_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: won,
                    then_block: init_bb,
                    else_block: skip_bb,
                    span,
                });
                bc.cur_block = init_bb;
                bc.terminated = false;
                let init_val = if let HirExprKind::Closure { body, .. } = &init_expr.kind {
                    self.lower_expr_coerced(bc, body, &elem_ty, span)
                } else {
                    let (_, f_local) = fat_holder.expect("non-inline fat holder");
                    let sig = ClosureSig {
                        kind: ClosureKind::FnOnce,
                        params: &[],
                        ret: elem_chk,
                    };
                    self.emit_closure_call(bc, sig, Err(Operand::Move(Place::local(f_local))), &[], span)
                };
                if !bc.terminated {
                    let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                    let _ = self.call_once_stub(bc, commit_fn, vec![c_arg, init_val], Type::Unit, span);
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                }
                bc.cur_block = skip_bb;
                bc.terminated = false;
                if let Some((fat_sid, f_local)) = fat_holder {
                    self.emit_t10_drop_place(bc, Place::local(f_local), &Type::Struct(fat_sid), span);
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                bc.cur_block = join_bb;
                bc.terminated = false;
                let c_arg = self.copy_carrier(bc, &Place::local(recv_local), sid, span);
                Some(self.call_once_stub(bc, read_fn, vec![c_arg], read_ty, span))
            }
            _ => None,
        }
    }
}
