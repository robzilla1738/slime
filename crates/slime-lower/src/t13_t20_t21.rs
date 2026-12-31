//! T13 (`extern "c"`, `Ptr<T>`, `MutPtr<T>`), T14 (`Secret<T>`), T18 (scalar `asin`/`acos`
//! `MirIntrinsic` dispatch), T20 (`sql_check`), and T21 (`embed("relative/path")`) MIR lowering.

use slime_check::Ty;
use slime_hir::{
    BuiltinSym, DefId, DefKind, HirCallArg, HirEnumPatPayload, HirExpr, HirExprKind, HirModule,
    HirPattern, HirPatternKind, HirVariantKind, LocalId as HirLocalId, Resolution,
};
use slime_mir::{
    ConstValue, ExternArgMode, ExternFnDef, ExternFnId, FuncId, Function, LocalId, MirIntrinsic,
    Operand, Place, Rvalue, Span as MirSpan, Statement, Terminator, Type,
};
use slime_syntax::ast::Literal;

use super::{text_type, BodyCtx, MirLowerCtx};

impl<'a> MirLowerCtx<'a> {
    /// Registers a `T13` `extern "c" fn` declaration into `module.extern_fns` + stub `Function`.
    pub(super) fn register_extern_fn(&mut self, did: DefId) -> Option<FuncId> {
        let hfn = self.hir.fns.get(&did)?.clone();
        if self.hir.def(did).map_or(true, |d| d.kind != DefKind::ExternFn) {
            return None;
        }
        let mut params = Vec::with_capacity(hfn.params.len());
        let mut param_is_mut_ptr = Vec::with_capacity(hfn.params.len());
        for p in &hfn.params {
            let chk = p
                .ty
                .as_ref()
                .map(|t| slime_check::resolve_hir_type(self.hir, t))
                .unwrap_or(Ty::Unit);
            param_is_mut_ptr.push(matches!(chk, Ty::MutPtr(_)));
            let mty = match self.lower_checked_ty(&chk) {
                Type::Slice { elem, .. } if p.mode == slime_syntax::ast::ParamMode::Mut => {
                    Type::Slice { mutable: true, elem }
                }
                other => other,
            };
            params.push(mty);
        }
        let ret = hfn
            .ret
            .as_ref()
            .map(|r| self.lower_hir_type(r))
            .unwrap_or(Type::Unit);
        let eid = self.module.add_extern_fn(ExternFnDef {
            id: ExternFnId(0),
            symbol: hfn.name.clone(),
            library: None,
            params: params.clone(),
            param_is_mut_ptr,
            ret: ret.clone(),
        });
        let sp = Self::mir_span(hfn.span);
        let mut f = Function::new(hfn.name.clone(), ret, sp);
        f.extern_c = Some(eid);
        for (p, pty) in hfn.params.iter().zip(params) {
            f.add_param(p.name.clone(), pty, false, Self::mir_span(p.span));
        }
        let fid = self.module.add_function(f);
        self.func_map.insert(did, fid);
        Some(fid)
    }

    /// Lowers a trusted `extern "c"` call that lends one or more Slime slices/buffers or
    /// scalar places strictly for the duration of the single call (`MirIntrinsic::ExternCall`).
    pub(super) fn lower_extern_call(
        &mut self,
        bc: &mut BodyCtx,
        did: DefId,
        hfn: &slime_hir::HirFn,
        args: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let lends = self.check.extern_lends.as_deref()?;
        let has_any = (0..hfn.params.len()).any(|i| lends.contains_key(&(call_hir_id, i)));
        if !has_any {
            return None;
        }
        let base_fid = self.lookup_func(&did)?;
        let eid = self.module.functions[base_fid.index()].extern_c?;
        let mut ordered: Vec<Option<&HirCallArg>> = vec![None; hfn.params.len()];
        let mut pos = 0usize;
        for arg in args {
            let slot = if let Some(ref label) = arg.label {
                hfn.params.iter().position(|p| p.name == *label)
            } else {
                let s = pos;
                pos += 1;
                Some(s)
            };
            if let Some(i) = slot.filter(|&i| i < ordered.len()) {
                ordered[i] = Some(arg);
            }
        }
        let mut call_ops = Vec::with_capacity(hfn.params.len());
        let mut modes = Vec::with_capacity(hfn.params.len());
        let mut param_tys = Vec::with_capacity(hfn.params.len());
        for (idx, slot) in ordered.into_iter().enumerate() {
            let arg = slot?;
            match lends.get(&(call_hir_id, idx)) {
                Some(slime_check::ExternLend::Slice { mutable, elem, narrow_bits, signed }) => {
                    let mir_elem = self.lower_checked_ty(elem);
                    let expr_ty = self.effective_expr_ty(&arg.value).map(|t| match t {
                        Ty::View(inner) | Ty::MutView(inner) => *inner,
                        other => other,
                    });
                    let op = match expr_ty {
                        Some(Ty::VecList(_) | Ty::String) => {
                            let view_place = self.as_view(bc, &arg.value, *mutable, span);
                            if *mutable && view_place.is_plain_local() {
                                Operand::move_local(view_place.local)
                            } else {
                                self.read_place_op(&bc.func, view_place)
                            }
                        }
                        Some(Ty::Array(_, _)) => {
                            let src = self.slice_source(bc, &arg.value, span);
                            let (pl, ty) = self.storage_place(&bc.func, src);
                            self.full_slice(bc, pl, &ty, *mutable, span)
                        }
                        _ => {
                            let src = self.as_view(bc, &arg.value, *mutable, span);
                            let (pl, ty) = self.storage_place(&bc.func, src);
                            match ty {
                                Type::Slice { .. } if *mutable && pl.is_plain_local() => {
                                    Operand::move_local(pl.local)
                                }
                                Type::Slice { .. } => self.read_place_op(&bc.func, pl),
                                Type::Array(_, _) => self.full_slice(bc, pl, &ty, *mutable, span),
                                _ => self.lower_expr(bc, &arg.value),
                            }
                        }
                    };
                    let op_ty = self.operand_ty(&bc.func, &op);
                    call_ops.push(op);
                    param_tys.push(op_ty);
                    modes.push(ExternArgMode::Slice {
                        mutable: *mutable,
                        elem: mir_elem,
                        narrow_bits: *narrow_bits,
                        signed: *signed,
                    });
                }
                Some(slime_check::ExternLend::ScalarRef { mutable, elem, narrow_bits, signed }) => {
                    let mir_elem = self.lower_checked_ty(elem);
                    let place = if *mutable {
                        let Some(p) = self.place_for_access(bc, &arg.value, true) else {
                            return Some(self.unsupported_value(span, "expected mutable scalar place for extern call"));
                        };
                        p
                    } else if let Some(p) = self.place_for_access(bc, &arg.value, false) {
                        p
                    } else {
                        let v = self.lower_expr(bc, &arg.value);
                        let tmp = bc.new_temp(mir_elem.clone(), span);
                        bc.emit(slime_mir::Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Use(v),
                            span,
                        });
                        Place::local(tmp)
                    };
                    let ref_ty = Type::Ref {
                        mutable: *mutable,
                        inner: Box::new(mir_elem.clone()),
                    };
                    let tmp = bc.new_temp(ref_ty.clone(), span);
                    bc.emit(slime_mir::Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Borrow { mutable: *mutable, place },
                        span,
                    });
                    let op = if *mutable {
                        Operand::move_local(tmp)
                    } else {
                        Operand::copy_local(tmp)
                    };
                    call_ops.push(op);
                    param_tys.push(ref_ty);
                    modes.push(ExternArgMode::ScalarRef {
                        mutable: *mutable,
                        elem: mir_elem,
                        narrow_bits: *narrow_bits,
                        signed: *signed,
                    });
                }
                None => {
                    let op = self.lower_expr(bc, &arg.value);
                    let op_ty = self.operand_ty(&bc.func, &op);
                    call_ops.push(op);
                    param_tys.push(op_ty);
                    modes.push(ExternArgMode::Direct);
                }
            }
        }
        let key = (eid, modes.clone());
        let ret_ty = self.module.extern_fns[eid.index()].ret.clone();
        let fid = if let Some(&existing) = self.extern_call_stubs.get(&key) {
            existing
        } else {
            let sym = self.module.extern_fns[eid.index()].symbol.clone();
            let stub_idx = self.extern_call_stubs.len();
            let mut f = Function::new(format!("__slime_extcall_{sym}_{stub_idx}"), ret_ty.clone(), span);
            for (i, pty) in param_tys.into_iter().enumerate() {
                f.add_param(format!("a{i}"), pty, false, span);
            }
            f.intrinsic = Some(MirIntrinsic::ExternCall { extern_id: eid, args: modes });
            let id = self.module.add_function(f);
            self.extern_call_stubs.insert(key, id);
            id
        };
        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: call_ops,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        Some(match dst {
            Some(l) => self.read_place_op(&bc.func, Place::local(l)),
            None => Operand::Const(ConstValue::Unit),
        })
    }

    /// Lowers `T18` scalar `f32`/`f64` `asin`/`acos` through `9f3da97`'s `MirIntrinsic`s,
    /// propagating `bc.func.is_fast_math` onto the wrapper stub per `#212`.
    pub(super) fn emit_asin_acos(
        &mut self,
        bc: &mut BodyCtx,
        sym: BuiltinSym,
        elem: &Type,
        arg: Operand,
        span: MirSpan,
    ) -> Operand {
        let is_f64 = *elem == Type::F64;
        let fast = bc.func.is_fast_math;
        let key = (sym, is_f64, fast);
        let fid = if let Some(&id) = self.math_stubs.get(&key) {
            id
        } else {
            let (name, intr) = match (sym, is_f64) {
                (BuiltinSym::FnAsin, false) => ("__slime_asin_f32", MirIntrinsic::FAsinF32),
                (BuiltinSym::FnAcos, false) => ("__slime_acos_f32", MirIntrinsic::FAcosF32),
                (BuiltinSym::FnAsin, true) => ("__slime_asin_f64", MirIntrinsic::FAsinF64),
                _ => ("__slime_acos_f64", MirIntrinsic::FAcosF64),
            };
            let full_name = if fast { format!("{name}_fast") } else { name.to_owned() };
            let mut f = Function::new(full_name, elem.clone(), span);
            f.is_fast_math = fast;
            f.add_param("x", elem.clone(), false, span);
            f.intrinsic = Some(intr);
            let id = self.module.add_function(f);
            self.math_stubs.insert(key, id);
            id
        };
        let dst = bc.new_temp(elem.clone(), span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: vec![arg],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }

    /// Lowers `embed("relative/path")` (`T21`) to a static `[u8]` slice (`StaticBytes`).
    pub(super) fn lower_embed_call(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let Some(HirExprKind::Literal(Literal::String(raw) | Literal::RawString { value: raw, .. })) =
            args.first().map(|a| &a.value.kind)
        else {
            return Operand::Const(ConstValue::Unit);
        };
        self.embed_sites.insert(span, (raw.clone(), args[0].span));
        // Resolve against the declaring package, including imported modules.
        // Validate again here since assets may change after type checking.
        let base = self.hir.source_roots.get(&args[0].span.file).or(self.embed_root.as_ref());
        let bytes = match slime_check::validate_embed_path(raw, base.map(|p| p.as_path()))
            .and_then(|path| std::fs::read(path).map_err(|err| err.to_string())) {
            Ok(b) => b,
            Err(e) => {
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!("cannot read embedded asset `{raw}`: {e}"))
                        .with_code("E0333")
                        .with_primary(
                            slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                            "embedded asset unreadable at lowering time",
                        ),
                );
                return bc.value(text_type(), Rvalue::StaticBytes(Vec::new()), span);
            }
        };
        let logical = base.map(|dir| dir.join(raw)).unwrap_or_else(|| raw.into());
        self.module.embedded_assets.insert(span, logical);
        bc.value(text_type(), Rvalue::StaticBytes(bytes), span)
    }

    /// Lowers `sql_check.<T>("...")` (`T20`) to the validated static SQL string slice.
    pub(super) fn lower_sql_check_call(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let Some(HirExprKind::Literal(Literal::String(sql) | Literal::RawString { value: sql, .. })) =
            args.first().map(|a| &a.value.kind)
        else {
            return bc.value(text_type(), Rvalue::StaticBytes(Vec::new()), span);
        };
        bc.value(text_type(), Rvalue::StaticBytes(sql.as_bytes().to_vec()), span)
    }

    /// Transparent lowering for `Secret.new(v)` and `.expose_secret()`.
    pub(super) fn lower_secret_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
    ) -> Option<Operand> {
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        match (&base_chk, method) {
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Secret(_)) && args.len() == 1 => {
                self.module.contains_secrets = true;
                let op = self.lower_expr(bc, &args[0].value);
                let sp = MirSpan::new(args[0].span.file.0, args[0].span.start, args[0].span.end);
                Some(self.mark_secret_buffers_in_op(bc, op, sp))
            }
            (Ty::TypeRef(inner), "declassify_ct_bit")
                if matches!(inner.as_ref(), Ty::Secret(_)) && args.len() == 1 =>
            {
                self.module.contains_secrets = true;
                let raw = self.lower_expr(bc, &args[0].value);
                let sp = MirSpan::new(args[0].span.file.0, args[0].span.start, args[0].span.end);
                Some(bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: slime_mir::BinOp::BitAnd,
                        lhs: raw,
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    sp,
                ))
            }
            (Ty::TypeRef(inner), "declassify_ciphertext")
                if matches!(inner.as_ref(), Ty::Secret(_)) && args.len() == 1 =>
            {
                self.module.contains_secrets = true;
                let _ = self.lower_expr(bc, &args[0].value);
                Some(Operand::Const(ConstValue::Unit))
            }
            (Ty::Secret(_), "expose_secret") if args.is_empty() => {
                self.module.contains_secrets = true;
                let op = self.lower_expr(bc, base);
                if let Operand::Move(p) | Operand::Copy(p) = &op {
                    if p.projections.is_empty() && bc.func.locals[p.local.index()].is_temporary {
                        self.track_secret_local(bc, p.local, &base_chk);
                    }
                }
                Some(op)
            }
            _ => None,
        }
    }

    /// Marks any contiguous heap buffers (`String`, `Vec<T>`, `Box<T>`) held directly
    /// or inside structs/tuples/arrays by `op` so free/realloc/remove paths volatile-zero
    /// their backing storage without touching non-secret allocations.
    pub(super) fn mark_secret_buffers_in_op(
        &mut self,
        bc: &mut BodyCtx,
        op: Operand,
        span: MirSpan,
    ) -> Operand {
        let ty = self.operand_ty(&bc.func, &op);
        if !has_secret_buffer(&self.module, &ty) {
            return op;
        }
        let tmp = match &op {
            Operand::Move(p) | Operand::Copy(p)
                if p.is_plain_local() && bc.func.locals[p.local.index()].is_temporary =>
            {
                p.local
            }
            _ => {
                let l = bc.new_temp(ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(l),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                l
            }
        };
        self.emit_secret_mark_place(bc, Place::local(tmp), &ty, span);
        Operand::Move(Place::local(tmp))
    }

    fn ensure_secret_mark_buf_stub(
        &mut self,
        etid: slime_mir::ElemTypeId,
        span: MirSpan,
    ) -> FuncId {
        let name = format!("__slime_secret_mark_buf_{}", etid.0);
        if let Some(f) = self.module.func_by_name(&name) {
            return f.id;
        }
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(Type::Table(etid)),
        };
        let mut f = Function::new(name, Type::Unit, span);
        f.is_no_alloc = true;
        f.add_param("buf", ref_ty, true, span);
        f.intrinsic = Some(MirIntrinsic::SecretMarkBuf);
        self.module.add_function(f)
    }

    fn emit_secret_mark_place(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        span: MirSpan,
    ) {
        match ty {
            Type::Table(etid)
                if self
                    .module
                    .table_types
                    .get(etid.index())
                    .is_some_and(|tt| tt.buffer.is_some()) =>
            {
                let fid = self.ensure_secret_mark_buf_stub(*etid, span);
                let ref_ty = Type::Ref {
                    mutable: true,
                    inner: Box::new(ty.clone()),
                };
                let ref_tmp = bc.new_temp(ref_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ref_tmp),
                    rvalue: Rvalue::Borrow {
                        mutable: true,
                        place,
                    },
                    span,
                });
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(fid),
                    args: vec![Operand::Move(Place::local(ref_tmp))],
                    dst: None,
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
            }
            Type::Struct(sid) => {
                let fields: Vec<(usize, Type)> = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (i, f.ty.clone()))
                    .collect();
                for (i, fty) in fields {
                    if has_secret_buffer(&self.module, &fty) {
                        self.emit_secret_mark_place(bc, place.clone().field(i as u32), &fty, span);
                    }
                }
            }
            Type::Tuple(ts) => {
                for (i, fty) in ts.iter().enumerate() {
                    if has_secret_buffer(&self.module, fty) {
                        self.emit_secret_mark_place(bc, place.clone().field(i as u32), fty, span);
                    }
                }
            }
            Type::Enum(eid) => {
                let variants: Vec<(u32, Vec<(u32, Type)>)> = self
                    .module
                    .enums
                    .get(eid.index())
                    .map(|e| {
                        e.variants
                            .iter()
                            .enumerate()
                            .filter_map(|(vi, v)| {
                                let fields: Vec<(u32, Type)> = v
                                    .payload
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, fty)| has_secret_buffer(&self.module, fty))
                                    .map(|(fi, fty)| (fi as u32, fty.clone()))
                                    .collect();
                                (!fields.is_empty()).then_some((vi as u32, fields))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if variants.is_empty() {
                    return;
                }
                let tag = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                let dispatch = bc.cur_block;
                let done = bc.func.add_block();
                let mut targets = Vec::with_capacity(variants.len());
                for (vi, fields) in variants {
                    let arm = bc.func.add_block();
                    targets.push((u64::from(vi), arm));
                    bc.cur_block = arm;
                    for (fi, fty) in fields {
                        self.emit_secret_mark_place(
                            bc,
                            place.clone().downcast(vi).field(fi),
                            &fty,
                            span,
                        );
                    }
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(done));
                }
                bc.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
                    discr: tag,
                    targets,
                    otherwise: done,
                    span,
                });
                bc.cur_block = done;
            }
            Type::Array(elem, len)
                if *len > 0 && has_secret_buffer(&self.module, elem) =>
            {
                let idx_l = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx_l),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let hdr = bc.func.add_block();
                let body = bc.func.add_block();
                let done = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(hdr));
                bc.cur_block = hdr;
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: slime_mir::BinOp::Lt,
                        lhs: Operand::Copy(Place::local(idx_l)),
                        rhs: Operand::Const(ConstValue::U32(*len)),
                    },
                    span,
                );
                bc.func.block_mut(hdr).set_term(Terminator::Branch {
                    cond,
                    then_block: body,
                    else_block: done,
                    span,
                });
                bc.cur_block = body;
                self.emit_secret_mark_place(bc, place.index(idx_l), elem, span);
                let next_i = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: slime_mir::BinOp::WrapAdd,
                        lhs: Operand::Copy(Place::local(idx_l)),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(idx_l),
                    rvalue: Rvalue::Use(next_i),
                    span,
                });
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(hdr));
                bc.cur_block = done;
            }
            _ => {}
        }
    }

    /// Marks an owned local as requiring a non-elidable zero write on scope exit
    /// or return when its static type is or transitively contains `Secret<T>`.
    pub(super) fn mark_secret_local(&self, bc: &mut BodyCtx, local: LocalId, ty: &Ty) -> bool {
        if !self.module.contains_secrets || matches!(bc.func.locals[local.index()].ty, Type::Ref { .. }) {
            return false;
        }
        let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
        if !slime_check::ty_contains_secret(self.hir, &concrete) {
            return false;
        }
        bc.func.secret_locals.insert(local)
    }

    /// Marks an owned local as secret and registers it in the current lexical scope drop list.
    pub(super) fn track_secret_local(&self, bc: &mut BodyCtx, local: LocalId, ty: &Ty) {
        if self.mark_secret_local(bc, local, ty) {
            push_secret_scope_drop(bc, local);
        }
    }

    /// Records HIR locals bound by `pat` whose static type is or transitively contains `Secret<T>`.
    pub(super) fn collect_secret_pattern_locals(
        &self,
        bc: &mut BodyCtx,
        ty: &Ty,
        pat: &HirPattern,
    ) {
        if !self.module.contains_secrets {
            return;
        }
        let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
        collect_secret_pat_inner(self.hir, &concrete, pat, &mut bc.secret_hir_locals);
    }

    /// Marks `ml` as secret and pushes it to the current scope drop list if `hl` was flagged.
    pub(super) fn record_secret_binding(bc: &mut BodyCtx, hl: HirLocalId, ml: LocalId) {
        if matches!(bc.func.locals[ml.index()].ty, Type::Ref { .. })
            || !bc.secret_hir_locals.contains(&hl)
        {
            return;
        }
        if bc.func.secret_locals.insert(ml) {
            push_secret_scope_drop(bc, ml);
        }
    }

    pub(super) fn emit_secret_temp_dead(bc: &mut BodyCtx, temps: Vec<LocalId>, span: MirSpan) {
        for local in temps {
            bc.emit(Statement::StorageDead { local, span });
        }
    }

    /// Marks one unnamed temporary argument holding or containing `Secret<T>`
    /// so callers can volatile-zero it immediately after the call returns.
    pub(super) fn note_secret_arg_temp(
        &self,
        bc: &mut BodyCtx,
        op: &Operand,
        expr_id: slime_hir::HirId,
        out: &mut Vec<LocalId>,
    ) {
        if !self.module.contains_secrets {
            return;
        }
        if let Operand::Move(p) | Operand::Copy(p) = op {
            if p.projections.is_empty()
                && bc.func.locals[p.local.index()].is_temporary
                && !out.contains(&p.local)
            {
                if let Some(ty) = self.check.expr_types.get(&expr_id) {
                    if self.mark_secret_local(bc, p.local, ty) {
                        out.push(p.local);
                    }
                }
            }
        }
    }

    /// Marks unnamed temporary call arguments holding or containing `Secret<T>`
    /// so callers can volatile-zero them immediately after the call returns.
    pub(super) fn collect_secret_arg_temps(
        &self,
        bc: &mut BodyCtx,
        ops: &[Operand],
        args: &[HirCallArg],
    ) -> Vec<LocalId> {
        let mut out = Vec::new();
        for (op, arg) in ops.iter().zip(args) {
            self.note_secret_arg_temp(bc, op, arg.value.id, &mut out);
        }
        out
    }

    /// Emits `StorageDead` for exiting `secret_locals` after saving `ret_val`
    /// into a non-secret temporary whenever it reads one of the zeroed locals.
    pub(super) fn emit_secret_exit_zeroes(
        &mut self,
        bc: &mut BodyCtx,
        ret_val: Option<Operand>,
        include_block_scopes: bool,
        span: MirSpan,
    ) -> Option<Operand> {
        if bc.func.secret_locals.is_empty() {
            return ret_val;
        }
        let mut locals = Vec::new();
        if include_block_scopes {
            for (_, scope) in bc.scope_drop_locals.iter().rev() {
                for &ml in scope.iter().rev() {
                    if bc.func.secret_locals.contains(&ml) && !locals.contains(&ml) {
                        locals.push(ml);
                    }
                }
            }
        }
        for i in (0..bc.func.param_count).rev() {
            let ml = LocalId(i as u32);
            if bc.func.secret_locals.contains(&ml) && !locals.contains(&ml) {
                locals.push(ml);
            }
        }
        if locals.is_empty() {
            return ret_val;
        }
        let saved = ret_val.map(|op| match &op {
            Operand::Copy(p) | Operand::Move(p) if locals.contains(&p.local) => {
                self.materialize_cleanup_value(bc, op, span)
            }
            _ => op,
        });
        for ml in locals {
            bc.emit(Statement::StorageDead { local: ml, span });
        }
        saved
    }
}

fn has_secret_buffer(module: &slime_mir::Module, ty: &Type) -> bool {
    type_contains_buffer(
        module,
        ty,
        &mut std::collections::HashSet::new(),
        &mut std::collections::HashSet::new(),
    )
}

fn type_contains_buffer(
    module: &slime_mir::Module,
    ty: &Type,
    visited_structs: &mut std::collections::HashSet<slime_mir::StructId>,
    visited_enums: &mut std::collections::HashSet<slime_mir::EnumId>,
) -> bool {
    match ty {
        Type::Table(etid) => module
            .table_types
            .get(etid.index())
            .is_some_and(|tt| tt.buffer.is_some()),
        Type::Struct(sid) => {
            if !visited_structs.insert(*sid) {
                return false;
            }
            let found = module.structs.get(sid.index()).is_some_and(|s| {
                s.fields
                    .iter()
                    .any(|f| type_contains_buffer(module, &f.ty, visited_structs, visited_enums))
            });
            visited_structs.remove(sid);
            found
        }
        Type::Enum(eid) => {
            if !visited_enums.insert(*eid) {
                return false;
            }
            let found = module.enums.get(eid.index()).is_some_and(|e| {
                e.variants.iter().any(|v| {
                    v.payload
                        .iter()
                        .any(|fty| type_contains_buffer(module, fty, visited_structs, visited_enums))
                })
            });
            visited_enums.remove(eid);
            found
        }
        Type::Tuple(ts) => ts
            .iter()
            .any(|t| type_contains_buffer(module, t, visited_structs, visited_enums)),
        Type::Array(elem, len) => {
            *len > 0 && type_contains_buffer(module, elem, visited_structs, visited_enums)
        }
        _ => false,
    }
}

fn push_secret_scope_drop(bc: &mut BodyCtx, local: LocalId) {
    if let Some((_, drops)) = bc.scope_drop_locals.last_mut() {
        if !drops.contains(&local) {
            drops.push(local);
        }
    }
}

fn collect_secret_pat_inner(
    hir: &HirModule,
    ty: &Ty,
    pat: &HirPattern,
    out: &mut std::collections::HashSet<HirLocalId>,
) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            if slime_check::ty_contains_secret(hir, ty) {
                out.insert(*local);
            }
            if let Some(sub) = subpattern {
                collect_secret_pat_inner(hir, ty, sub, out);
            }
        }
        HirPatternKind::Or(alts) => {
            for alt in alts {
                collect_secret_pat_inner(hir, ty, alt, out);
            }
        }
        HirPatternKind::Tuple(items) => {
            if let Ty::Tuple(ts) = ty {
                for (ft, item) in ts.iter().zip(items) {
                    collect_secret_pat_inner(hir, ft, item, out);
                }
            }
        }
        HirPatternKind::Slice(items) => {
            if let Ty::Array(elem, _) | Ty::Slice(elem) = ty {
                for item in items {
                    collect_secret_pat_inner(hir, elem, item, out);
                }
            }
        }
        HirPatternKind::Struct { res: Resolution::Variant(_, vidx), fields, .. } => {
            if let Ty::Named(did, args) = ty {
                if let Some(edef) = hir.enums.get(did) {
                    if let Some(v) = edef.variants.get(*vidx) {
                        if let HirVariantKind::Struct(sfields) = &v.kind {
                            collect_secret_struct_fields(hir, args, sfields, fields, out);
                        }
                    }
                }
            }
        }
        HirPatternKind::Struct { fields, .. } => {
            if let Ty::Named(did, args) = ty {
                if let Some(sdef) = hir.structs.get(did) {
                    collect_secret_struct_fields(hir, args, &sdef.fields, fields, out);
                }
            }
        }
        HirPatternKind::TupleStruct { res, segments, fields, .. } => {
            match (res, ty) {
                (Resolution::Builtin(BuiltinSym::Some), Ty::Option(inner)) if !fields.is_empty() => {
                    collect_secret_pat_inner(hir, inner, &fields[0], out);
                }
                (Resolution::Builtin(BuiltinSym::Ok), Ty::Result(ok, _)) if !fields.is_empty() => {
                    collect_secret_pat_inner(hir, ok, &fields[0], out);
                }
                (Resolution::Builtin(BuiltinSym::Err), Ty::Result(_, err)) if !fields.is_empty() => {
                    collect_secret_pat_inner(hir, err, &fields[0], out);
                }
                (Resolution::Variant(_, vidx), Ty::Named(did, args)) => {
                    if let Some(v) = hir.enums.get(did).and_then(|e| e.variants.get(*vidx)) {
                        if let HirVariantKind::Tuple(ts) = &v.kind {
                            for (ft, fp) in ts.iter().zip(fields) {
                                let resolved =
                                    slime_check::ty::subst_ty(&slime_check::resolve_hir_type(hir, ft), args);
                                collect_secret_pat_inner(hir, &resolved, fp, out);
                            }
                        }
                    }
                }
                (_, Ty::Option(inner)) if !fields.is_empty() => {
                    collect_secret_pat_inner(hir, inner, &fields[0], out);
                }
                (_, Ty::Named(did, args)) => {
                    if let Some(vname) = segments.get(1) {
                        if let Some(v) = hir
                            .enums
                            .get(did)
                            .and_then(|e| e.variants.iter().find(|v| &v.name == vname))
                        {
                            if let HirVariantKind::Tuple(ts) = &v.kind {
                                for (ft, fp) in ts.iter().zip(fields) {
                                    let resolved = slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(hir, ft),
                                        args,
                                    );
                                    collect_secret_pat_inner(hir, &resolved, fp, out);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        HirPatternKind::EnumShorthand { name, payload } => {
            match (ty, name.as_str(), payload) {
                (Ty::Option(inner), "Some", HirEnumPatPayload::Tuple(ps)) if !ps.is_empty() => {
                    collect_secret_pat_inner(hir, inner, &ps[0], out);
                }
                (Ty::Result(ok, _), "Ok", HirEnumPatPayload::Tuple(ps)) if !ps.is_empty() => {
                    collect_secret_pat_inner(hir, ok, &ps[0], out);
                }
                (Ty::Result(_, err), "Err", HirEnumPatPayload::Tuple(ps)) if !ps.is_empty() => {
                    collect_secret_pat_inner(hir, err, &ps[0], out);
                }
                (Ty::Named(did, args), _, _) => {
                    if let Some(v) = hir
                        .enums
                        .get(did)
                        .and_then(|e| e.variants.iter().find(|v| &v.name == name))
                    {
                        match (&v.kind, payload) {
                            (HirVariantKind::Tuple(ts), HirEnumPatPayload::Tuple(ps)) => {
                                for (ft, fp) in ts.iter().zip(ps) {
                                    let resolved = slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(hir, ft),
                                        args,
                                    );
                                    collect_secret_pat_inner(hir, &resolved, fp, out);
                                }
                            }
                            (
                                HirVariantKind::Struct(sfields),
                                HirEnumPatPayload::Struct { fields, .. },
                            ) => collect_secret_struct_fields(hir, args, sfields, fields, out),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn collect_secret_struct_fields(
    hir: &HirModule,
    args: &[Ty],
    decl_fields: &[slime_hir::HirField],
    pat_fields: &[slime_hir::HirStructPatField],
    out: &mut std::collections::HashSet<HirLocalId>,
) {
    for pf in pat_fields {
        let Some(df) = decl_fields.iter().find(|d| d.name == pf.name) else { continue };
        let fty = slime_check::ty::subst_ty(&slime_check::resolve_hir_type(hir, &df.ty), args);
        if let Some(hl) = pf.shorthand_local {
            if slime_check::ty_contains_secret(hir, &fty) {
                out.insert(hl);
            }
        } else if let Some(sub) = &pf.pattern {
            collect_secret_pat_inner(hir, &fty, sub, out);
        }
    }
}
