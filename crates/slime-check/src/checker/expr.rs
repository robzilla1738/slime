use super::*;


impl Checker<'_> {
    pub(crate) fn check_expr(&mut self, expr: &HirExpr, expected: Option<&Ty>) -> Ty {
        self.check_signed_expr(expr, expected, false)
    }

    pub(crate) fn check_expr_inner(&mut self, expr: &HirExpr, expected: Option<&Ty>) -> Ty {
        match &expr.kind {
            HirExprKind::Literal(lit) => match lit {
                Literal::Int { suffix, .. } => match suffix.as_deref() {
                    Some(s) => IntTy::from_suffix(s)
                        .map(Ty::Int)
                        .unwrap_or(Ty::Error),
                    None => self.tctx.fresh(InferKind::Int),
                },
                Literal::Float { suffix, .. } => match suffix.as_deref() {
                    Some(s) => FloatTy::from_suffix(s)
                        .map(Ty::Float)
                        .unwrap_or(Ty::Error),
                    None => self.tctx.fresh(InferKind::Float),
                },
                Literal::String(s) => {
                    if self.hir.source_editions.get(&expr.span.file).copied().unwrap_or(self.edition) == Edition::V04 {
                        self.warn_v04_interpolation_braces(s, expr.span);
                    }
                    if expected.is_some_and(|e| self.tctx.resolve(e) == Ty::String) {
                        self.coerced_string_literals.insert(expr.id);
                        Ty::String
                    } else {
                        Ty::Str
                    }
                }
                Literal::RawString { .. } => {
                    if expected.is_some_and(|e| self.tctx.resolve(e) == Ty::String) {
                        self.coerced_string_literals.insert(expr.id);
                        Ty::String
                    } else {
                        Ty::Str
                    }
                }
                Literal::Char(_) => Ty::Char,
                Literal::Bool(_) => Ty::Bool,
            },
            HirExprKind::Path { segments, res } => {
                self.check_path_res(expr.id, segments, res, expr.span, expected)
            }
            HirExprKind::EnumShorthand { name, args } => {
                self.check_enum_shorthand(name, args.as_deref(), expected, expr.span)
            }
            HirExprKind::Tuple(elems) if elems.is_empty() => Ty::Unit,
            HirExprKind::Tuple(elems) => {
                let exp_elems = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Tuple(ts) if ts.len() == elems.len() => Some(ts),
                    _ => None,
                });
                let tys = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let ty = self.check_expr(e, exp_elems.as_ref().and_then(|ts| ts.get(i)));
                        self.record_move(e, &ty);
                        ty
                    })
                    .collect();
                Ty::Tuple(tys)
            }
            HirExprKind::Array(elems) => {
                let wants_vec = expected.is_some_and(|e| matches!(self.tctx.resolve(e), Ty::VecList(_)));
                let exp_elem = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) => Some(*t),
                    _ => None,
                });
                let elem_ty = exp_elem.unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                for e in elems {
                    let et = self.check_expr(e, Some(&elem_ty));
                    self.record_move(e, &et);
                    if !self.tctx.unify(&et, &elem_ty) {
                        self.type_mismatch(e.span, &elem_ty, &et);
                    }
                }
                if wants_vec {
                    self.coerced_vec_literals.insert(expr.id);
                    Ty::VecList(Box::new(elem_ty))
                } else {
                    Ty::Array(Box::new(elem_ty), Some(ConstLen::Value(elems.len())))
                }
            }
            HirExprKind::ArrayRepeat {
                value,
                count,
                const_len,
            } => {
                let exp_elem = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Array(t, _) | Ty::Slice(t) => Some(*t),
                    _ => None,
                });
                let vt = self.check_expr(value, exp_elem.as_ref());
                self.record_move(value, &vt);
                let repeated = self.tctx.zonk(&vt, true);
                let arr_len = if let Some((idx, name)) = self.hir.array_const_params.get(&expr.id) {
                    Some(ConstLen::Param(*idx, name.clone()))
                } else if let Some(cexpr) = self.hir.array_const_exprs.get(&expr.id) {
                    Some(ConstLen::Expr(Box::new(cexpr.clone())))
                } else {
                    const_len.map(ConstLen::Value)
                };
                let may_repeat = matches!(arr_len, Some(ConstLen::Value(n)) if n > 1)
                    || matches!(arr_len, Some(ConstLen::Param(..) | ConstLen::Expr(..)));
                if may_repeat && !repeated.is_copy(self.hir) && !matches!(repeated, Ty::TypeParam(..)) {
                    self.diagnostics.push(Diagnostic::error(format!(
                        "array repetition would copy a non-Copy value of type `{}`", repeated.display(self.hir)))
                        .with_code("E0407").with_primary(value.span, "this initializer is evaluated once")
                        .with_help("construct each element separately or mark the type @copy when all fields can be copied"));
                }
                let ct = self.check_expr(count, Some(&Ty::Int(IntTy::Usize)));
                let _ = self.tctx.unify(&ct, &Ty::Int(IntTy::Usize));
                Ty::Array(Box::new(vt), arr_len)
            }
            HirExprKind::MapLit(entries) => {
                let kty = self.tctx.fresh(InferKind::General);
                let vty = self.tctx.fresh(InferKind::General);
                for (k, v) in entries {
                    let kt = self.check_expr(k, Some(&kty));
                    let vt = self.check_expr(v, Some(&vty));
                    self.record_move(k, &kt);
                    self.record_move(v, &vt);
                    let _ = self.tctx.unify(&kt, &kty);
                    let _ = self.tctx.unify(&vt, &vty);
                }
                Ty::Map(Box::new(kty), Box::new(vty))
            }
            HirExprKind::StructLit {
                res,
                name,
                fields,
                rest,
            } => self.check_struct_lit(res, name, fields, rest.as_deref(), expr.span),
            HirExprKind::Unary { op, expr: inner } => {
                let inner_ty = self.check_signed_expr(inner, expected, *op == UnaryOp::Neg);
                match op {
                    UnaryOp::Neg => {
                        let r = self.tctx.resolve(&inner_ty);
                        if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &r, "Neg", "neg") {
                            self.call_trait_ids.insert(expr.id, tid);
                            if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                                return sig.ret;
                            }
                        }
                        match r {
                            Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Wrapping(_) | Ty::Saturating(_) | Ty::Decimal | Ty::BigInt | Ty::Error | Ty::Never => r,
                            Ty::Infer(v) if matches!(v.kind, InferKind::Int | InferKind::Float | InferKind::General) => r,
                            _ => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("cannot negate type `{}`", r.display(self.hir)))
                                        .with_code("E0302")
                                        .with_primary(expr.span, "invalid operand for unary `-`"),
                                );
                                Ty::Error
                            }
                        }
                    }
                    UnaryOp::Not => {
                        if !self.tctx.unify(&inner_ty, &Ty::Bool) {
                            self.type_mismatch(inner.span, &Ty::Bool, &inner_ty);
                        }
                        Ty::Bool
                    }
                    UnaryOp::BitNot => inner_ty,
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    self.borrowed_place_exprs.insert(lhs.id);
                    self.borrowed_place_exprs.insert(rhs.id);
                }
                let l_ty = self.check_expr(lhs, None);
                let l_resolved = self.tctx.resolve(&l_ty);
                if let Some((tname, mname)) = match op {
                    BinaryOp::Add => Some(("Add", "add")),
                    BinaryOp::Sub => Some(("Sub", "sub")),
                    BinaryOp::Mul => Some(("Mul", "mul")),
                    BinaryOp::Div => Some(("Div", "div")),
                    _ => None,
                } {
                    if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &l_resolved, tname, mname) {
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            let rhs_exp = sig.params.get(1).map(|(_, _, t, _, _)| t.clone());
                            let r_ty = self.check_expr(rhs, rhs_exp.as_ref());
                            if let Some(ref re) = rhs_exp {
                                if !self.tctx.unify_coerce(&r_ty, re) {
                                    self.type_mismatch(rhs.span, re, &r_ty);
                                }
                            }
                            self.call_trait_ids.insert(expr.id, tid);
                            return sig.ret;
                        }
                    }
                }
                let r_ty = self.check_binary_rhs(*op, &l_resolved, rhs);
                self.check_binary_types(*op, &l_ty, &r_ty, expr.span)
            }
            HirExprKind::Range { start, end, .. } => {
                if start.is_none() || end.is_none() {
                    self.diagnostics.push(Diagnostic::error("a range value requires both endpoints")
                        .with_code("E0322").with_primary(expr.span,"missing endpoint"));
                }
                let elem = self.tctx.fresh(InferKind::Int);
                if let Some(s) = start {
                    let st = self.check_expr(s, Some(&elem));
                    if !self.tctx.unify(&st, &elem) {
                        self.type_mismatch(s.span, &elem, &st);
                    }
                }
                if let Some(e) = end {
                    let et = self.check_expr(e, Some(&elem));
                    if !self.tctx.unify(&et, &elem) {
                        self.type_mismatch(e.span, &elem, &et);
                    }
                }
                Ty::Range(Box::new(elem))
            }
            HirExprKind::Try(inner) => {
                if !self.defer_scopes.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("cannot use `?` inside `defer` or `errdefer`")
                            .with_code("E0313")
                            .with_primary(expr.span, "error propagation cannot leave a cleanup body"),
                    );
                }
                let inner_ty = self.check_expr(inner, None);
                match self.tctx.resolve(&inner_ty) {
                    Ty::Result(ok, err) => {
                        if !self.in_test {
                            match self.cur_ret_ty.clone().map(|r| self.tctx.resolve(&r)) {
                                Some(Ty::Result(_, ret_err)) => {
                                    if !self.tctx.unify(&err, &ret_err) {
                                        let ez = self.tctx.resolve(&err);
                                        let rz = self.tctx.resolve(&ret_err);
                                        match t10::resolve_from_impl(
                                            self.hir,
                                            &rz,
                                            &ez,
                                            &self.active_type_param_bounds,
                                        ) {
                                            t10::FromResolution::Unique {
                                                fn_id, impl_args, ..
                                            } => {
                                                self.try_from_impls.insert(expr.id, fn_id);
                                                if !impl_args.is_empty() {
                                                    self.call_type_args.insert(expr.id, impl_args);
                                                }
                                            }
                                            t10::FromResolution::Ambiguous(cands) => {
                                                let mut diag = Diagnostic::error(format!(
                                                    "`?` conversion from `{}` to `{}` is ambiguous",
                                                    err.display(self.hir),
                                                    ret_err.display(self.hir),
                                                ))
                                                .with_code("E0317")
                                                .with_primary(
                                                    expr.span,
                                                    "multiple `From` implementations match",
                                                );
                                                for (tid, _, sp) in cands {
                                                    let tname = self
                                                        .hir
                                                        .traits
                                                        .get(&tid)
                                                        .map_or("From", |t| t.name.as_str());
                                                    diag = diag.with_secondary(
                                                        sp,
                                                        format!("candidate from trait `{tname}`"),
                                                    );
                                                }
                                                self.diagnostics.push(diag);
                                            }
                                            t10::FromResolution::None => {
                                                self.diagnostics.push(
                                                    Diagnostic::error(format!(
                                                        "`?` cannot convert error type `{}` to `{}`",
                                                        err.display(self.hir),
                                                        ret_err.display(self.hir)
                                                    ))
                                                    .with_code("E0313")
                                                    .with_primary(expr.span, "incompatible error type")
                                                    .with_help(format!(
                                                        "implement `From` for `{}` with `fn from(e: {}) -> {}`",
                                                        rz.display(self.hir),
                                                        ez.display(self.hir),
                                                        rz.display(self.hir),
                                                    )),
                                                );
                                            }
                                        }
                                    }
                                }
                                _ => {
                                    self.diagnostics.push(
                                        Diagnostic::error("`?` on `Result` requires enclosing function returning `Result<_, E>` (or a `test` block)")
                                            .with_code("E0313")
                                            .with_primary(expr.span, "cannot propagate `Result` here"),
                                    );
                                }
                            }
                        }
                        *ok
                    }
                    Ty::Option(some) => {
                        if !self.in_test
                            && !matches!(
                                self.cur_ret_ty.clone().map(|r| self.tctx.resolve(&r)),
                                Some(Ty::Option(_))
                            )
                        {
                            self.diagnostics.push(
                                Diagnostic::error("`?` on `Option` requires enclosing function returning `Option<_>` (or a `test` block)")
                                    .with_code("E0313")
                                    .with_primary(expr.span, "cannot propagate `Option` here"),
                            );
                        }
                        *some
                    }
                    Ty::Error | Ty::Never => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot apply `?` operator to type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0313")
                            .with_primary(expr.span, "expected `Result` or `Option`"),
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Field {
                base,
                field,
                field_span,
            } => {
                self.borrowed_place_exprs.insert(base.id);
                self.select_view_read(expr);
                let ty = self.check_field_access(expr.id, base, field, *field_span);
                if self.non_copy_index_ids.contains(&base.id) {
                    self.non_copy_index_ids.insert(expr.id);
                }
                ty
            }
            HirExprKind::FieldProject {
                base,
                field_local,
                field_name,
                field_span,
            } => {
                self.borrowed_place_exprs.insert(base.id);
                let bty = self.check_expr(base, None);
                let resolved = match self.tctx.resolve(&bty) {
                    Ty::View(inner) | Ty::MutView(inner) => self.tctx.resolve(&inner),
                    other => other,
                };
                if !matches!(resolved, Ty::Named(..) | Ty::TypeParam(..) | Ty::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "comptime field projection requires a struct value, found `{}`",
                            resolved.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(*field_span, "not a struct"),
                    );
                }
                if !matches!(self.comptime_env.get(field_local), Some(Ty::ComptimeField)) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`{field_name}` is not an active `comptime for ... in T.fields` descriptor"
                        ))
                        .with_code("E0313")
                        .with_primary(*field_span, "expected field descriptor"),
                    );
                }
                Ty::ComptimeProj
            }
            HirExprKind::MethodCall {
                base,
                method,
                method_span,
                type_args,
                args,
            } => {
                if method == "dispatch" {
                    self.saw_gpu_dispatch = true;
                }
                if method == "split_at_mut" && self.split_scrutinee != Some(expr.id) {
                    self.diagnostics.push(Diagnostic::error("mutable split views must stay inside a match arm")
                        .with_code("E0409").with_primary(expr.span, "match the split result here")
                        .with_help("use match buffer.split_at_mut(mid) { Some((mut left, mut right)) => { ... }, None => { ... } }"));
                }
                self.borrowed_place_exprs.insert(base.id);
                let ty = self.check_method_call(expr.id, base, method, *method_span, type_args, args, expected, expr.span);
                // Some builtins mutate storage without invalidating its views.
                // A task still needs exclusive access for those operations.
                // Synchronized interior-mutability handles (atomics, channels,
                // locks, Shared) are safe to call concurrently on one binding.
                let shared_handle = self.expr_types.get(&base.id).is_some_and(|ty| {
                    matches!(
                        self.tctx.resolve(ty),
                        Ty::AtomicU64 | Ty::AtomicBool | Ty::Chan(_) | Ty::Lock(_) | Ty::Shared(_)
                    )
                });
                if !self.task_captures.is_empty()
                    && !shared_handle
                    && (self.mut_access_exprs.contains(&base.id) || is_builtin_mutating_method(method))
                {
                    if let Some(place) = self.extract_place_path(base) {
                        self.check_task_write(&place, expr.span);
                    }
                }
                if self.non_copy_index_ids.contains(&base.id)
                    && matches!(self.tctx.resolve(&ty), Ty::Str | Ty::Slice(_))
                {
                    // An indexed str is already a view. Its subviews borrow
                    // the backing bytes, not the Vec slot holding the descriptor.
                    let edition = self.hir.source_editions.get(&expr.span.file).copied().unwrap_or(self.edition);
                    let indexed_str = edition == Edition::V05
                        && matches!(base.kind, HirExprKind::Index { .. })
                        && self.expr_types.get(&base.id).is_some_and(|t| self.tctx.resolve(t) == Ty::Str);
                    if !indexed_str {
                        self.temp_row_view_ids.insert(expr.id);
                    }
                }
                ty
            }
            HirExprKind::TypeApply { expr: inner, type_args } => {
                let lowered: Vec<Ty> = type_args.iter().map(|t| self.lower_hir_type(t)).collect();
                if let HirExprKind::Path {
                    res: Resolution::Builtin(sym @ (BuiltinSym::Table | BuiltinSym::Columns | BuiltinSym::Vec | BuiltinSym::Map | BuiltinSym::Set | BuiltinSym::Owned)),
                    ..
                } = &inner.kind
                {
                    let count = if *sym == BuiltinSym::Map { 2 } else { 1 };
                    if lowered.len() != count {
                        self.diagnostics.push(Diagnostic::error(format!("expected {count} type arguments"))
                            .with_code("E0309").with_primary(expr.span,"incorrect type argument count"));
                    }
                    return Ty::TypeRef(Box::new(Ty::from_builtin(*sym, lowered).unwrap_or(Ty::Error)));
                }
                if let HirExprKind::Path {
                    res: Resolution::Def(def_id),
                    ..
                } = &inner.kind
                {
                    if self.hir.structs.contains_key(def_id) || self.hir.enums.contains_key(def_id) {
                        targets::check_def_guard(self, *def_id, expr.span);
                        return Ty::TypeRef(Box::new(Ty::Named(*def_id, lowered)));
                    }
                }
                self.check_expr(inner, None)
            }
            HirExprKind::Call {
                callee,
                type_args,
                args,
            } => self.check_call(expr.id, callee, type_args, args, expected, expr.span),
            HirExprKind::Index { base, index } => {
                self.select_view_read(expr);
                self.borrowed_place_exprs.insert(base.id);
                let bty = self.check_expr(base, None);
                let bty_unwrapped = match self.tctx.resolve(&bty) {
                    Ty::View(inner) | Ty::MutView(inner) => *inner,
                    other => other,
                };
                if let HirExprKind::Range { start, end, inclusive } = &index.kind {
                    let width = Ty::Int(IntTy::Usize);
                    for bound in start.iter().chain(end.iter()) {
                        let got = self.check_expr(bound, Some(&width));
                        if !self.tctx.unify(&got, &width) {
                            self.type_mismatch(bound.span, &width, &got);
                        }
                    }
                    self.expr_types.insert(index.id, Ty::Range(Box::new(width)));
                    if *inclusive && end.is_none() {
                        self.diagnostics.push(Diagnostic::error("an inclusive slice needs an end index")
                            .with_code("E0304").with_primary(index.span, "provide an upper bound or use .."));
                    }
                    if let Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) = bty_unwrapped {
                        return Ty::Slice(elem);
                    }
                    if matches!(bty_unwrapped, Ty::String | Ty::Str) {
                        return Ty::Str;
                    }
                    self.diagnostics.push(Diagnostic::error("range indexing requires an array, slice, String, or str")
                        .with_code("E0304").with_primary(base.span, "not contiguous storage"));
                    return Ty::Error;
                }
                if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &bty_unwrapped, "Index", "index") {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        let i_exp = sig.params.get(1).map(|(_, _, t, _, _)| t.clone());
                        let ity = self.check_expr(index, i_exp.as_ref());
                        if let Some(ref ie) = i_exp {
                            if !self.tctx.unify_coerce(&ity, ie) {
                                self.type_mismatch(index.span, ie, &ity);
                            }
                        }
                        self.call_trait_ids.insert(expr.id, tid);
                        return sig.ret;
                    }
                }
                if let Ty::Map(k, v) = bty_unwrapped {
                    let allow_str = self.tctx.resolve(&k) == Ty::String;
                    let ity = self.check_expr(index, if allow_str { None } else { Some(&k) });
                    let ok = if allow_str {
                        let rg = self.tctx.resolve(&ity);
                        matches!(rg, Ty::String | Ty::Str | Ty::Error | Ty::Never)
                            || self.tctx.unify_coerce(&ity, &k)
                    } else {
                        self.tctx.unify_coerce(&ity, &k)
                    };
                    if !ok {
                        self.type_mismatch(index.span, &k, &ity);
                    }
                    let val_ty = self.tctx.zonk(&v, true);
                    if !matches!(val_ty, Ty::Infer(_) | Ty::TypeParam(..))
                        && !val_ty.is_copy(self.hir)
                    {
                        self.non_copy_index_ids.insert(expr.id);
                    }
                    return *v;
                }
                let ity = self.check_expr(index, None);
                let ir = self.tctx.resolve(&ity);
                if !matches!(
                    ir,
                    Ty::Int(IntTy::Usize | IntTy::U32 | IntTy::I32)
                        | Ty::Infer(crate::ty::InferVar {
                            kind: InferKind::Int | InferKind::General,
                            ..
                        })
                        | Ty::Error
                        | Ty::Never
                ) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "index must be an integer, found `{}`",
                            ir.display(self.hir)
                        ))
                        .with_code("E0304")
                        .with_primary(index.span, "invalid index type"),
                    );
                }
                match bty_unwrapped {
                    Ty::Vec(elem, _) => elem.scalar_ty(),
                    Ty::Str => Ty::Int(IntTy::U8),
                    Ty::String => {
                        self.diagnostics.push(
                            Diagnostic::error("cannot index value of type `String`")
                                .with_code("E0304")
                                .with_primary(expr.span, "choose a byte or a string slice")
                                .with_help("use `s.as_bytes()[i]` for a byte or `s.as_str()[i..j]` for a UTF-8 slice"),
                        );
                        Ty::Error
                    }
                    Ty::VecList(elem) => {
                        let elem_ty = self.tctx.zonk(&elem, true);
                        if !matches!(elem_ty, Ty::Infer(_) | Ty::TypeParam(..))
                            && !elem_ty.is_copy(self.hir)
                        {
                            self.non_copy_index_ids.insert(expr.id);
                        }
                        *elem
                    }
                    Ty::Array(elem, _) | Ty::Slice(elem) | Ty::Columns(elem) => *elem,
                    Ty::Error | Ty::Never => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot index value of type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0304")
                            .with_primary(expr.span, "not indexable"),
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Block(b) => self.check_block(b, expected),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                let before_moved = self.moved_locals.clone();
                self.view_branches.begin();
                let then_ty = self.check_block(then_branch, expected);
                self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || then_ty != Ty::Never);
                let then_moved = std::mem::replace(&mut self.moved_locals, before_moved.clone());
                if let Some(ref eb) = else_branch {
                    let else_ty = self.check_expr(eb, expected.or(Some(&then_ty)));
                    self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || else_ty != Ty::Never);
                    self.view_branches.end(&mut self.borrowed_views);
                    let else_moved = std::mem::replace(&mut self.moved_locals, before_moved);
                    if then_ty == Ty::Never && else_ty != Ty::Never {
                        self.moved_locals = else_moved;
                    } else if else_ty == Ty::Never && then_ty != Ty::Never {
                        self.moved_locals = then_moved;
                    } else {
                        self.moved_locals = then_moved;
                        for (k, v) in else_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    // In a slice context both branches must agree on the element
                    // type, but their backing arrays need not have the same length.
                    if let Some(slice @ Ty::Slice(_)) = expected.map(|ty| self.tctx.resolve(ty)) {
                        for (ty, span) in [(&then_ty, then_branch.span), (&else_ty, eb.span)] {
                            if !self.tctx.unify_coerce(ty, &slice) {
                                self.type_mismatch(span, &slice, ty);
                            }
                        }
                        if then_ty == Ty::Never && else_ty == Ty::Never { Ty::Never } else { slice }
                    } else {
                        if !self.tctx.unify(&then_ty, &else_ty) {
                            self.type_mismatch(eb.span, &then_ty, &else_ty);
                        }
                        if then_ty == Ty::Never { else_ty } else { then_ty }
                    }
                } else {
                    self.view_branches.finish_arm(&mut self.borrowed_views, true);
                    self.view_branches.end(&mut self.borrowed_views);
                    self.moved_locals = before_moved;
                    // A diverging arm cannot reach the implicit else join.
                    // Inside a loop, break and continue also have type Never
                    // and can carry a move to a later iteration or loop exit.
                    if then_ty != Ty::Never || !self.loops.is_empty() {
                        for (k, v) in then_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    Ty::Unit
                }
            }
            HirExprKind::When {
                cond,
                cond_span,
                then_branch,
                else_branch,
            } => {
                targets::validate_declared_features(
                    &self.target_guards,
                    cond,
                    *cond_span,
                    &mut self.diagnostics,
                );
                let before_moved = self.moved_locals.clone();
                let prev_when = self.active_when_cond.clone();
                self.view_branches.begin();
                self.active_when_cond =
                    slime_syntax::targets::TargetCond::conjoin(prev_when.clone(), cond.clone());
                let then_ty = self.check_block(then_branch, expected);
                self.view_branches.finish_arm(
                    &mut self.borrowed_views,
                    self.conditional_writes || then_ty != Ty::Never,
                );
                let then_moved = std::mem::replace(&mut self.moved_locals, before_moved.clone());
                let result = if let Some(ref eb) = else_branch {
                    self.active_when_cond = slime_syntax::targets::TargetCond::conjoin(
                        prev_when.clone(),
                        cond.clone().negate(),
                    );
                    let else_ty = self.check_expr(eb, expected.or(Some(&then_ty)));
                    self.view_branches.finish_arm(
                        &mut self.borrowed_views,
                        self.conditional_writes || else_ty != Ty::Never,
                    );
                    self.view_branches.end(&mut self.borrowed_views);
                    let else_moved = std::mem::replace(&mut self.moved_locals, before_moved);
                    if then_ty == Ty::Never && else_ty != Ty::Never {
                        self.moved_locals = else_moved;
                    } else if else_ty == Ty::Never && then_ty != Ty::Never {
                        self.moved_locals = then_moved;
                    } else {
                        self.moved_locals = then_moved;
                        for (k, v) in else_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    if !self.tctx.unify(&then_ty, &else_ty) {
                        self.type_mismatch(eb.span, &then_ty, &else_ty);
                    }
                    if then_ty == Ty::Never { else_ty } else { then_ty }
                } else {
                    self.view_branches.finish_arm(&mut self.borrowed_views, true);
                    self.view_branches.end(&mut self.borrowed_views);
                    self.moved_locals = before_moved;
                    if then_ty != Ty::Never || !self.loops.is_empty() {
                        for (k, v) in then_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    // A `when` without `else` evaluates to `()` on targets where `cond` is false,
                    // so the `then` branch must also be compatible with `()`.
                    if !self.tctx.unify(&then_ty, &Ty::Unit) {
                        let tail_span = then_branch
                            .tail
                            .as_ref()
                            .map(|t| t.span)
                            .unwrap_or(then_branch.span);
                        self.type_mismatch(tail_span, &Ty::Unit, &then_ty);
                    }
                    Ty::Unit
                };
                self.active_when_cond = prev_when;
                result
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, expected, expr.span)
            }
            HirExprKind::For {
                label,
                binders,
                iter,
                body,
            } => self.check_for(label.as_deref(), binders, iter, body, expr.span),
            HirExprKind::While { label, cond, body } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                self.loops.push((label.clone(), None));
                let _ = self.check_block(body, Some(&Ty::Unit));
                self.loops.pop();
                Ty::Unit
            }
            HirExprKind::Loop { label, body } => {
                let result = expected.cloned().unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                self.loops.push((label.clone(), Some((result.clone(), false))));
                let _ = self.check_block(body, None);
                match self.loops.pop() {
                    Some((_, Some((_, true)))) => self.tctx.resolve(&result),
                    _ => Ty::Never,
                }
            }
            HirExprKind::Break { label, value: val } => {
                let target_idx = match label.as_deref() {
                    Some(l) => self.loops.iter().rposition(|(lbl, _)| lbl.as_deref() == Some(l)),
                    None => self.loops.len().checked_sub(1),
                };
                if let Some(idx) = target_idx {
                    if self.defer_scopes.last().is_some_and(|&base| idx < base) {
                        self.diagnostics.push(
                            Diagnostic::error("cannot `break` out of `defer` or `errdefer`")
                                .with_code("E0314")
                                .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                        );
                    }
                    if self.current_gpu_stage.is_some()
                        && label.is_some()
                        && idx + 1 != self.loops.len()
                    {
                        self.diagnostics.push(
                            Diagnostic::error("labelled `break` targeting an outer loop is not supported inside `@gpu` functions")
                                .with_code("E0510")
                                .with_primary(expr.span, "multi-level loop jump disallowed in `@gpu`"),
                        );
                    }
                } else if self.defer_scopes.last().is_some_and(|&base| self.loops.len() <= base) {
                    self.diagnostics.push(
                        Diagnostic::error("cannot `break` out of `defer` or `errdefer`")
                            .with_code("E0314")
                            .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                    );
                }
                let result = match target_idx.and_then(|idx| self.loops.get_mut(idx)) {
                    Some((_, Some((ty, seen)))) => {
                        *seen = true;
                        Some(ty.clone())
                    }
                    Some((_, None)) if val.is_none() => None,
                    other => {
                        let message = match (other.is_none(), label.as_deref()) {
                            (true, Some(l)) => format!("use of undeclared label `'{l}`"),
                            (true, None) => "`break` outside of a loop".to_owned(),
                            (false, _) => "only `loop` can yield a break value".to_owned(),
                        };
                        self.diagnostics.push(Diagnostic::error(message)
                            .with_code("E0314").with_primary(expr.span, "invalid break"));
                        None
                    }
                };
                let actual = val.as_ref().map(|v| {
                    let ty = self.check_expr(v, result.as_ref());
                    self.record_move(v, result.as_ref().unwrap_or(&ty));
                    ty
                }).unwrap_or(Ty::Unit);
                if let Some(ty) = result {
                    if !self.tctx.unify_coerce(&actual, &ty) {
                        self.type_mismatch(expr.span, &ty, &actual);
                    }
                }
                Ty::Never
            }
            HirExprKind::Continue { label } => {
                let target_idx = match label.as_deref() {
                    Some(l) => self.loops.iter().rposition(|(lbl, _)| lbl.as_deref() == Some(l)),
                    None => self.loops.len().checked_sub(1),
                };
                if let Some(idx) = target_idx {
                    if self.defer_scopes.last().is_some_and(|&base| idx < base) {
                        self.diagnostics.push(
                            Diagnostic::error("cannot `continue` out of `defer` or `errdefer`")
                                .with_code("E0314")
                                .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                        );
                    }
                    if self.current_gpu_stage.is_some()
                        && label.is_some()
                        && idx + 1 != self.loops.len()
                    {
                        self.diagnostics.push(
                            Diagnostic::error("labelled `continue` targeting an outer loop is not supported inside `@gpu` functions")
                                .with_code("E0510")
                                .with_primary(expr.span, "multi-level loop jump disallowed in `@gpu`"),
                        );
                    }
                } else {
                    if self.defer_scopes.last().is_some_and(|&base| self.loops.len() <= base) {
                        self.diagnostics.push(
                            Diagnostic::error("cannot `continue` out of `defer` or `errdefer`")
                                .with_code("E0314")
                                .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                        );
                    }
                    let msg = match label.as_deref() {
                        Some(l) => format!("use of undeclared label `'{l}`"),
                        None => "`continue` outside of a loop".to_owned(),
                    };
                    self.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E0314")
                            .with_primary(expr.span, "invalid continue"),
                    );
                }
                Ty::Never
            }
            HirExprKind::Yield(val) => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("`yield` generators are not supported inside `@gpu` functions")
                            .with_code("E0510")
                            .with_primary(expr.span, "generator `yield` disallowed in `@gpu`"),
                    );
                    let _ = self.check_expr(val, None);
                    return Ty::Unit;
                }
                if !self.defer_scopes.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("cannot `yield` from inside `defer` or `errdefer`")
                            .with_code("E0314")
                            .with_primary(expr.span, "yield inside cleanup scope"),
                    );
                    let _ = self.check_expr(val, None);
                    return Ty::Unit;
                }
                let ret_elem = (self.closure_depth == 0)
                    .then_some(self.cur_ret_ty.as_ref())
                    .flatten()
                    .and_then(|r| match self.tctx.resolve(r) {
                        Ty::Iter(elem) => Some(*elem),
                        _ => None,
                    });
                if let Some(elem) = ret_elem {
                    self.saw_yield = true;
                    let got = self.check_expr(val, Some(&elem));
                    self.mark_moved_if_non_copy(val, &elem);
                    if !self.tctx.unify_coerce(&got, &elem) {
                        self.type_mismatch(val.span, &elem, &got);
                    }
                } else {
                    let _ = self.check_expr(val, None);
                    self.diagnostics.push(
                        Diagnostic::error("`yield` requires an enclosing function returning `Iter<T>`")
                            .with_code("E0314")
                            .with_primary(expr.span, "not inside a generator function"),
                    );
                }
                Ty::Unit
            }
            HirExprKind::Return(val) if self.task_body.is_some() => {
                if !self.defer_scopes.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("cannot `return` from inside `defer` or `errdefer`")
                            .with_code("E0314")
                            .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                    );
                }
                // The worker reports a status to its join. It cannot return a
                // borrowed result via the enclosing function's loan contract.
                if let Some(value) = val {
                    let status = Ty::Int(IntTy::I32);
                    let ty = self.check_expr(value, Some(&status));
                    if views::contains_return_view_in(self.hir, &self.tctx.zonk(&ty, true)) {
                        self.diagnostics.push(
                            Diagnostic::error("a spawned task cannot return a borrowed value")
                                .with_code("E0409")
                                .with_primary(value.span, "this view cannot leave the task")
                                .with_help("consume the view inside the task and send an owned result"),
                        );
                    } else if !self.tctx.unify_coerce(&ty, &status) {
                        self.type_mismatch(value.span, &status, &ty);
                    }
                }
                Ty::Never
            }
            HirExprKind::Return(val) => {
                if !self.defer_scopes.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("cannot `return` from inside `defer` or `errdefer`")
                            .with_code("E0314")
                            .with_primary(expr.span, "control flow cannot leave a cleanup body"),
                    );
                }
                let ret_exp = self.cur_ret_ty.clone();
                if let Some(v) = val {
                    let vt = self.check_expr(v, ret_exp.as_ref());
                    if let Some(ref re) = ret_exp {
                        if !self.tctx.unify_coerce(&vt, re) {
                            self.type_mismatch(v.span, re, &vt);
                        }
                    }
                    self.record_move(v, ret_exp.as_ref().unwrap_or(&vt));
                    self.check_escaping_return(v, &vt);
                } else if let Some(ref re) = ret_exp {
                    if !self.tctx.unify(&Ty::Unit, re) {
                        self.type_mismatch(expr.span, re, &Ty::Unit);
                    }
                }
                Ty::Never
            }
            HirExprKind::Assert { cond, message } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                if let Some(m) = message {
                    let mty = self.check_expr(m, Some(&Ty::Str));
                    if !self.tctx.unify_coerce(&mty, &Ty::Str) {
                        self.type_mismatch(m.span, &Ty::Str, &mty);
                    }
                }
                Ty::Unit
            }
            HirExprKind::Closure { params, ret, body } => {
                self.check_closure(params, ret.as_deref(), body, expected)
            }
            HirExprKind::Provide { providers, body } => {
                let prev_caps = self.active_caps.clone();
                let has_spawn = super::t12::block_contains_spawn(body);
                for p in providers {
                    if let Some((cap_name, val_expr)) = t11::parse_cap_binding(p) {
                        let val_ty = self.check_expr(val_expr, None);
                        if has_spawn {
                            let val_ty = self.tctx.zonk(&val_ty, true);
                            self.check_provider_cross_task(&val_ty, cap_name, val_expr.span);
                        }
                        self.active_caps.insert(cap_name.to_owned());
                    } else {
                        let _ = self.check_expr(p, None);
                        if let Some(cap_name) = extract_provider_cap(p) {
                            self.active_caps.insert(cap_name);
                        }
                    }
                }
                let ty = self.check_block(body, expected);
                self.active_caps = prev_caps;
                ty
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.borrowed_place_exprs.insert(inner.id);
                        let got = self.check_expr(inner, None);
                        self.check_output(&got, inner.span, "format");
                    }
                }
                Ty::String
            }
            HirExprKind::ComptimeFor {
                binder,
                binder_name: _,
                target,
                kind,
                body,
            } => {
                if *kind == slime_syntax::ast::ReflectKind::Block {
                    let bty = self.check_block(body, expected);
                    if matches!(self.tctx.resolve(&bty), Ty::ComptimeField | Ty::ComptimeVariant) {
                        self.diagnostics.push(
                            Diagnostic::error("comptime field/variant descriptor cannot escape block")
                                .with_code("E0313")
                                .with_primary(expr.span, "descriptor is compile-time only"),
                        );
                    }
                    return bty;
                }
                let (target_ty, reflected_parent) = match (&kind, &target.kind) {
                    (
                        slime_syntax::ast::ReflectKind::Fields,
                        HirTypeKind::Named { res: Resolution::Local(lid), args, .. },
                    ) if args.is_empty() => (
                        self.local_types.get(lid).cloned().unwrap_or(Ty::Error),
                        self.reflected_types.get(lid).cloned(),
                    ),
                    _ => (self.lower_hir_type(target), None),
                };
                let resolved_t = self.tctx.resolve(&target_ty);
                let desc_ty = match (kind, &resolved_t) {
                    (slime_syntax::ast::ReflectKind::Fields, Ty::ComptimeVariant) => {
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Fields, Ty::Named(did, _)) => {
                        if let Some(s) = self.hir.structs.get(did) {
                            if s.fields.len() > 1024 {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "comptime reflection over `{}` exceeds fuel limit of 1024 fields",
                                        s.name
                                    ))
                                    .with_code("E0313")
                                    .with_primary(target.span, "too many fields"),
                                );
                            }
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`.fields` reflection requires a struct type, found `{}`",
                                    resolved_t.display(self.hir)
                                ))
                                .with_code("E0313")
                                .with_primary(target.span, "not a struct"),
                            );
                        }
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Variants, Ty::Named(did, _)) => {
                        if let Some(e) = self.hir.enums.get(did) {
                            if e.variants.len() > 1024 {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "comptime reflection over `{}` exceeds fuel limit of 1024 variants",
                                        e.name
                                    ))
                                    .with_code("E0313")
                                    .with_primary(target.span, "too many variants"),
                                );
                            }
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`.variants` reflection requires an enum type, found `{}`",
                                    resolved_t.display(self.hir)
                                ))
                                .with_code("E0313")
                                .with_primary(target.span, "not an enum"),
                            );
                        }
                        Ty::ComptimeVariant
                    }
                    (slime_syntax::ast::ReflectKind::Fields, Ty::TypeParam(..) | Ty::Error) => {
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Variants, Ty::TypeParam(..) | Ty::Error) => {
                        Ty::ComptimeVariant
                    }
                    (k, other) => {
                        let attr = match k {
                            slime_syntax::ast::ReflectKind::Fields => "fields",
                            slime_syntax::ast::ReflectKind::Variants => "variants",
                            slime_syntax::ast::ReflectKind::Block => unreachable!(),
                        };
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`.{attr}` reflection is not supported on `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0313")
                            .with_primary(target.span, "unsupported reflected type"),
                        );
                        match k {
                            slime_syntax::ast::ReflectKind::Fields => Ty::ComptimeField,
                            slime_syntax::ast::ReflectKind::Variants => Ty::ComptimeVariant,
                            slime_syntax::ast::ReflectKind::Block => unreachable!(),
                        }
                    }
                };
                self.local_types.insert(*binder, desc_ty.clone());
                let prev = self.comptime_env.insert(*binder, desc_ty);
                self.reflected_types.insert(*binder, reflected_parent.unwrap_or(resolved_t));
                let bty = self.check_block(body, Some(&Ty::Unit));
                self.reflected_types.remove(binder);
                if let Some(old) = prev {
                    self.comptime_env.insert(*binder, old);
                } else {
                    self.comptime_env.remove(binder);
                }
                if matches!(self.tctx.resolve(&bty), Ty::ComptimeField | Ty::ComptimeVariant) {
                    self.diagnostics.push(
                        Diagnostic::error("comptime field/variant descriptor cannot escape loop")
                            .with_code("E0313")
                            .with_primary(expr.span, "descriptor is compile-time only"),
                    );
                }
                Ty::Unit
            }
            HirExprKind::Error => Ty::Error,
        }
    }

}
