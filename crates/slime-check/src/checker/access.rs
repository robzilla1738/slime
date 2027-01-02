use super::*;


impl Checker<'_> {
    pub(crate) fn check_path_res(
        &mut self,
        id: HirId,
        segments: &[String],
        res: &Resolution,
        span: Span,
        expected: Option<&Ty>,
    ) -> Ty {
        match res {
            Resolution::Local(lid) => {
                if self.is_fork_capture(*lid) {
                    if let Some(reason) = self.local_types.get(lid)
                        .and_then(|ty| t10::contains_interior_mutability(self.hir, &self.tctx.resolve(ty)))
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!("`forks` cannot capture shared mutable state ({reason})"))
                                .with_code("E0421")
                                .with_primary(span, "read the value before forking and pass a snapshot"),
                        );
                    }
                }
                if let Some((_, split)) = self.split_owners.iter().find(|(owner, _)| owner == lid) {
                    self.diagnostics.push(Diagnostic::error("cannot use the original buffer during a mutable split")
                        .with_code("E0404").with_primary(span, "access overlaps the split views")
                        .with_secondary(*split, "exclusive split begins here")
                        .with_help("use the left or right view inside this arm"));
                }
                if let Some(&moved_at) = self.moved_locals.get(lid) {
                    let name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                    self.diagnostics.push(
                        Diagnostic::error(format!("use of moved value `{name}` of type `{}`",
                            self.local_types.get(lid).unwrap_or(&Ty::Error).display(self.hir)))
                            .with_code("E0407")
                            .with_primary(span, "value used here after move")
                            .with_secondary(moved_at, "value moved here")
                            .with_help("use the value before moving it, or mark the type @copy if its fields support copying"),
                    );
                }
                let access = self.view_access.take();
                if let Some(view) = self.borrowed_views.get(lid).filter(|_| !matches!(access, Some(view_fields::Access::Write))) {
                    let mut selected;
                    let vinfo = if let Some(view_fields::Access::Read(path)) = access {
                        selected = BorrowedViewInfo::default();
                        for slot in &view.fields {
                            if view_fields::overlaps(&slot.path, &path) {
                                selected.sources.extend_from_slice(&slot.sources);
                                selected.invalidated_at = selected.invalidated_at.or(slot.invalidated_at);
                            }
                        }
                        &selected
                    } else { view };
                    if self.is_shared_binding(*lid)
                        || matches!(
                            self.local_types.get(lid),
                            Some(
                                Ty::Named(..)
                                    | Ty::Array(..)
                                    | Ty::Tuple(..)
                                    | Ty::Option(..)
                                    | Ty::Result(..)
                                    | Ty::DynTrait(..)
                            )
                        )
                    {
                        if let Some(owner) = vinfo.sources.iter()
                            .find(|p| !self.in_scope_locals.contains(&p.root))
                            .and_then(|p| self.hir.local(p.root))
                        {
                            self.diagnostics.push(
                                Diagnostic::error(format!("borrowed view outlives local `{}`", owner.name))
                                    .with_code("E0409")
                                    .with_primary(span, "view used after the owner left scope")
                                    .with_secondary(owner.span, "this owner was local to an inner scope")
                                    .with_help("keep the owner in the outer scope or finish using the view inside the block"),
                            );
                        }
                    }
                    if let Some((owner, inv_span)) = vinfo.invalidated_at {
                        let view_name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                        let owner_name = self
                            .hir
                            .local(owner)
                            .map(|l| l.name.as_str())
                            .unwrap_or("?");
                        let mut diag = Diagnostic::error(format!(
                                "borrowed view `{view_name}` was invalidated by mutation/refill of `{owner_name}`"
                            ))
                            .with_code("E0409")
                            .with_primary(span, "view used here after owner was mutated")
                            .with_secondary(inv_span, format!("`{owner_name}` mutated/refilled here"))
                            .with_help(format!(
                                "consume `{view_name}` before mutating `{owner_name}`, or take an explicit owned copy first"
                            ));
                        if let Some(init) = vinfo.string_init {
                            diag = diag.with_string_snapshot(init);
                        }
                        self.diagnostics.push(diag);
                    }
                }
                if let Some(bounds) = self.opaque_locals.get(lid).cloned() {
                    self.opaque_exprs.insert(id, bounds);
                }
                self.local_types.get(lid).cloned().unwrap_or(Ty::Error)
            }
            Resolution::Def(def_id) => {
                targets::check_def_guard(self, *def_id, span);
                if let Some(sig) = self.fn_sigs.get(def_id) {
                    if let Some(index) = &mut self.calls {
                        index.escaped.insert(*def_id);
                    }
                    let g_vars: Vec<Ty> = (0..sig.num_generics)
                        .map(|_| self.tctx.fresh(InferKind::General))
                        .collect();
                    let params = sig
                        .params
                        .iter()
                        .map(|(_, m, t, _, _)| (*m, subst_ty(t, &g_vars)))
                        .collect();
                    let ret = subst_ty(&sig.ret, &g_vars);
                    let ty = Ty::Fn {
                        params,
                        ret: Box::new(ret),
                        needs: self.callee_caps(*def_id, &sig.needs),
                    };
                    // Keep the same inference variables as the function value.
                    // A later use of an alias can still constrain its arguments.
                    if !g_vars.is_empty() {
                        if sig.generic_bounds.iter().any(|bounds| !bounds.is_empty()) {
                            self.bounded_function_values.push((id, *def_id, span, segments.join(".")));
                        }
                        self.generic_path(id, *def_id, span, g_vars, segments);
                    }
                    return ty;
                }
                if let Some(cty) = self.const_types.get(def_id) {
                    if self.hir.consts.get(def_id).is_some_and(|c| c.is_once) {
                        if self.current_gpu_stage.is_some() {
                            self.diagnostics.push(
                                Diagnostic::error("cannot read `@once const` inside a `@gpu` function")
                                    .with_code("E0510")
                                    .with_primary(span, "`@once` storage is CPU-only"),
                            );
                        }
                        if !cty.is_copy(self.hir) {
                            return Ty::View(Box::new(cty.clone()));
                        }
                    }
                    return cty.clone();
                }
                if self.hir.structs.contains_key(def_id) || self.hir.enums.contains_key(def_id) {
                    return Ty::TypeRef(Box::new(Ty::Named(*def_id, Vec::new())));
                }
                if let Some(cap) = self.hir.def(*def_id) {
                    if self.hir.capabilities.contains_key(&cap.name) {
                        return Ty::Capability(cap.name.clone());
                    }
                }
                Ty::Error
            }
            Resolution::Variant(enum_id, vidx) => {
                targets::check_def_guard(self, *enum_id, span);
                if let Some(e) = self.hir.enums.get(enum_id) {
                    if let Some(v) = e.variants.get(*vidx) {
                        let args: Vec<_> = e.generics.iter().map(|_| self.tctx.fresh(InferKind::General)).collect();
                        let ret = Ty::Named(*enum_id, args.clone());
                        return match &v.kind {
                            HirVariantKind::Unit => ret,
                            HirVariantKind::Tuple(ts) => Ty::Fn {
                                params: ts
                                    .iter()
                                    .map(|t| (ParamMode::Read, subst_ty(&self.lower_hir_type(t), &args)))
                                    .collect(),
                                ret: Box::new(ret),
                                needs: Vec::new(),
                            },
                            HirVariantKind::Struct(_) => Ty::TypeRef(Box::new(ret)),
                        };
                    }
                }
                Ty::Error
            }
            Resolution::Builtin(b) => {
                if let Some(cap) = b.capability_name() {
                    return Ty::Capability(cap.to_owned());
                }
                match b {
                    BuiltinSym::GpuResource(_) | BuiltinSym::Dpdx | BuiltinSym::Dpdy
                    | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma => {
                        self.gpu_error(span, "GPU types and operations cannot be used as values");
                        Ty::Error
                    }
                    // A broken sibling branch may have type Error and supply no
                    // constraints. The expected Option still determines None.
                    BuiltinSym::None => match expected.map(|ty| self.tctx.resolve(ty)) {
                        Some(option @ Ty::Option(_)) => option,
                        _ => Ty::Option(Box::new(self.tctx.fresh(InferKind::General))),
                    },
                    BuiltinSym::Some => {
                        let t = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, t.clone())],
                            ret: Box::new(Ty::Option(Box::new(t))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Ok => {
                        let t = self.tctx.fresh(InferKind::General);
                        let e = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, t.clone())],
                            ret: Box::new(Ty::Result(Box::new(t), Box::new(e))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Err => {
                        let t = self.tctx.fresh(InferKind::General);
                        let e = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, e.clone())],
                            ret: Box::new(Ty::Result(Box::new(t), Box::new(e))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Box => Ty::TypeRef(Box::new(Ty::BoxDyn(BOX_CONSTRUCTOR))),
                    BuiltinSym::FnGrad => {
                        self.diagnostics.push(
                            Diagnostic::error("`grad` must be called immediately as `grad(f)(args...)`")
                                .with_code("E_AD_UNSUPPORTED_OP")
                                .with_primary(span, "call `grad(f)` with arguments"),
                        );
                        Ty::Error
                    }
                    _ => {
                        if let Some(ty) = Ty::from_builtin(*b, Vec::new()) {
                            Ty::TypeRef(Box::new(ty))
                        } else {
                            Ty::Error
                        }
                    }
                }
            }
            Resolution::SelfType(Some(id)) => Ty::TypeRef(Box::new(Ty::Named(*id, Vec::new()))),
            Resolution::TypeParam(idx, _) if self.active_const_params.contains(idx) => {
                Ty::Int(IntTy::Usize)
            }
            Resolution::TypeParam(idx, name) => {
                Ty::TypeRef(Box::new(Ty::TypeParam(*idx, name.clone())))
            }
            Resolution::SelfType(None) | Resolution::Error => {
                if !segments.is_empty() && matches!(res, Resolution::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("cannot find value `{}` in this scope", segments.join(".")))
                            .with_code("E0211")
                            .with_primary(span, "not found in scope"),
                    );
                }
                Ty::Error
            }
        }
    }

    pub(crate) fn check_variant_args(
        &mut self,
        payload: &[HirType],
        type_args: &[Ty],
        args: &[HirCallArg],
        span: Span,
    ) {
        if args.len() != payload.len() {
            self.diagnostics.push(Diagnostic::error(format!(
                "variant expects {} argument(s), found {}", payload.len(), args.len()))
                .with_code("E0309").with_primary(span, "incorrect argument count"));
        }
        for (arg, field) in args.iter().zip(payload) {
            let expected = subst_ty(&self.lower_hir_type(field), type_args);
            let actual = self.check_expr(&arg.value, Some(&expected));
            self.record_move(&arg.value, &expected);
            if !self.tctx.unify_coerce(&actual, &expected) {
                self.type_mismatch(arg.span, &expected, &actual);
            }
        }
    }

    pub(crate) fn check_enum_shorthand(
        &mut self,
        name: &str,
        args: Option<&[HirCallArg]>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let resolved_exp = expected.map(|e| self.tctx.resolve(e));
        if let Some(Ty::Named(enum_id, type_args)) = &resolved_exp {
            if let Some(enum_def) = self.hir.enums.get(enum_id).cloned() {
                if let Some(v) = enum_def.variants.iter().find(|v| v.name == name) {
                    match (&v.kind, args) {
                        (HirVariantKind::Unit, None) => {}
                        (HirVariantKind::Tuple(ts), Some(call_args)) => {
                            self.check_variant_args(ts, type_args, call_args, span);
                        }
                        _ => {
                            self.diagnostics.push(Diagnostic::error("incorrect variant payload")
                                .with_code("E0309").with_primary(span, "expected the declared payload shape"));
                        }
                    }
                    return Ty::Named(*enum_id, type_args.clone());
                } else {
                    self.emit_unknown_variant(&enum_def, name, ".", span);
                    return Ty::Error;
                }
            }
        }
        // Built-in sums have no user enum definition. They still require
        // the declared variant and payload. Treating the expected type as
        // the result of an arbitrary shorthand can invent a checked buffer
        // where MIR only has a unit value.
        let payload = match (&resolved_exp, name) {
            (Some(Ty::Option(_)), "None") if args.is_none() => return resolved_exp.unwrap_or(Ty::Error),
            (Some(Ty::Option(inner)), "Some")
            | (Some(Ty::Result(inner, _)), "Ok")
            | (Some(Ty::Result(_, inner)), "Err") => Some(inner.as_ref()),
            _ => None,
        };
        if let (Some(expected), Some([arg])) = (payload, args) {
            let actual = self.check_expr(&arg.value, Some(expected));
            self.record_move(&arg.value, expected);
            if !self.tctx.unify_coerce(&actual, expected) {
                self.type_mismatch(arg.span, expected, &actual);
            }
            return resolved_exp.unwrap_or(Ty::Error);
        }
        for arg in args.unwrap_or_default() {
            let _ = self.check_expr(&arg.value, None);
        }
        if payload.is_some() {
            self.diagnostics.push(Diagnostic::error("variant expects one argument")
                .with_code("E0309").with_primary(span, "incorrect variant payload"));
        } else if !matches!(resolved_exp, Some(Ty::Error)) {
            self.diagnostics.push(Diagnostic::error(format!("cannot resolve variant `.{name}`"))
                .with_code("E0305").with_primary(span, "expected an enum declaring this variant"));
        }
        Ty::Error
    }

    pub(crate) fn check_struct_lit(
        &mut self,
        res: &Resolution,
        name: &str,
        fields: &[(String, HirExpr, Span)],
        rest: Option<&HirExpr>,
        span: Span,
    ) -> Ty {
        if let Some(r) = rest {
            let _ = self.check_expr(r, None);
        }
        match res {
            Resolution::Def(def_id) => {
                targets::check_def_guard(self, *def_id, span);
                let Some(sdef) = self.hir.structs.get(def_id).cloned() else {
                    for (_, e, _) in fields {
                        let _ = self.check_expr(e, None);
                    }
                    return Ty::Named(*def_id, Vec::new());
                };
                let g_vars: Vec<Ty> = (0..sdef.generics.len())
                    .map(|_| self.tctx.fresh(InferKind::General))
                    .collect();
                self.check_named_fields(
                    &sdef.name,
                    &sdef.fields,
                    &g_vars,
                    fields,
                    rest.is_some(),
                    span,
                );
                Ty::Named(*def_id, g_vars)
            }
            Resolution::Variant(enum_id, vidx) => {
                targets::check_def_guard(self, *enum_id, span);
                let mut g_vars = Vec::new();
                if let Some(edef) = self.hir.enums.get(enum_id).cloned() {
                    g_vars = (0..edef.generics.len())
                        .map(|_| self.tctx.fresh(InferKind::General))
                        .collect();
                    if let Some(v) = edef.variants.get(*vidx) {
                        if let HirVariantKind::Struct(vfields) = &v.kind {
                            let label = format!("{}.{}", edef.name, v.name);
                            self.check_named_fields(
                                &label,
                                vfields,
                                &g_vars,
                                fields,
                                rest.is_some(),
                                span,
                            );
                        }
                    }
                }
                Ty::Named(*enum_id, g_vars)
            }
            _ => {
                for (_, e, _) in fields {
                    let _ = self.check_expr(e, None);
                }
                self.diagnostics.push(
                    Diagnostic::error(format!("cannot find struct `{name}` in this scope"))
                        .with_code("E0211")
                        .with_primary(span, "unknown struct"),
                );
                Ty::Error
            }
        }
    }

    pub(crate) fn check_named_fields(
        &mut self,
        owner_name: &str,
        declared: &[HirField],
        g_vars: &[Ty],
        inits: &[(String, HirExpr, Span)],
        has_rest: bool,
        lit_span: Span,
    ) {
        let mut provided = HashSet::new();
        for (fname, fexpr, fspan) in inits {
            if !provided.insert(fname.as_str()) {
                self.diagnostics.push(Diagnostic::error(format!("field `{fname}` initialized more than once"))
                    .with_code("E0306").with_primary(*fspan, "duplicate field initializer")
                    .with_help("supply each field exactly once"));
            }
            if let Some(fdef) = declared.iter().find(|f| f.name == *fname) {
                let raw_exp = self.lower_hir_type(&fdef.ty);
                let exp_ty = if g_vars.is_empty() {
                    raw_exp
                } else {
                    subst_ty(&raw_exp, g_vars)
                };
                let got_ty = self.check_expr(fexpr, Some(&exp_ty));
                if !self.can_coerce_t10(&got_ty, &exp_ty) && !self.tctx.unify_coerce(&got_ty, &exp_ty) {
                    self.type_mismatch(fexpr.span, &exp_ty, &got_ty);
                }
                if !matches!(self.tctx.resolve(&exp_ty), Ty::Slice(_) | Ty::Str) {
                    self.mark_moved_if_non_copy(fexpr, &got_ty);
                }
                if let Some(ref pred) = fdef.refinement {
                    self.check_literal_refinement(pred, fexpr, &format!("{owner_name}.{fname}"));
                }
            } else {
                let _ = self.check_expr(fexpr, None);
                self.diagnostics.push(
                    Diagnostic::error(format!("struct `{owner_name}` has no field `{fname}`"))
                        .with_code("E0306")
                        .with_primary(*fspan, "unknown field"),
                );
            }
        }
        if !has_rest {
            for fdef in declared {
                if fdef.default.is_none() && !provided.contains(fdef.name.as_str()) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "missing required field `{}` in `{owner_name}` literal",
                            fdef.name
                        ))
                        .with_code("E0307")
                        .with_primary(lit_span, format!("missing field `{}`", fdef.name)),
                    );
                }
            }
        }
    }

    pub(crate) fn check_field_access(
        &mut self,
        expr_id: HirId,
        base: &HirExpr,
        field: &str,
        field_span: Span,
    ) -> Ty {
        let base_ty = self.check_expr(base, None);
        if let Some(bounds) = self.opaque_exprs.get(&base.id) {
            let names = bounds.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>().join(" + ");
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "cannot access field `{field}` on opaque return type `impl {names}`"
                ))
                .with_code("E0306")
                .with_primary(field_span, "concrete fields of `impl Trait` are hidden from callers"),
            );
            return Ty::Error;
        }
        let mut resolved = self.tctx.resolve(&base_ty);
        let mut view_mutability = None;
        loop {
            match resolved {
                Ty::View(inner) => {
                    view_mutability = Some(false);
                    resolved = self.tctx.resolve(&inner);
                }
                Ty::MutView(inner) => {
                    view_mutability = Some(true);
                    resolved = self.tctx.resolve(&inner);
                }
                Ty::Box(inner) => {
                    resolved = self.tctx.resolve(&inner);
                }
                _ => break,
            }
        }
        match resolved {
            Ty::Named(def_id, type_args) => {
                if let Some(s) = self.hir.structs.get(&def_id) {
                    if let Some(f) = s.fields.iter().find(|f| f.name == field) {
                        let raw = self.lower_hir_type(&f.ty);
                        let field_ty = if type_args.is_empty() {
                            raw
                        } else {
                            subst_ty(&raw, &type_args)
                        };
                        return match view_mutability {
                            Some(is_mut)
                                if !self.tctx.zonk(&field_ty, true).is_copy(self.hir)
                                    && !matches!(
                                        field_ty,
                                        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_)
                                    ) =>
                            {
                                if is_mut {
                                    Ty::MutView(Box::new(field_ty))
                                } else {
                                    Ty::View(Box::new(field_ty))
                                }
                            }
                            _ => field_ty,
                        };
                    }
                    self.diagnostics.push(
                        Diagnostic::error(format!("struct `{}` has no field `{field}`", s.name))
                            .with_code("E0306")
                            .with_primary(field_span, "unknown field"),
                    );
                    return Ty::Error;
                }
                Ty::Error
            }
            Ty::Vec(el, dim) => {
                if let Some(out) = check_swizzle(el, dim, field) {
                    out
                } else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "invalid vector swizzle `.{field}` on `{}`",
                            Ty::Vec(el, dim).display(self.hir)
                        ))
                        .with_code("E0306")
                        .with_primary(field_span, "invalid component or mixed swizzle set"),
                    );
                    Ty::Error
                }
            }
            Ty::Tuple(elems) => {
                if let Ok(idx) = field.parse::<usize>() {
                    if let Some(t) = elems.get(idx) {
                        return t.clone();
                    }
                }
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "tuple index `.{field}` out of range for tuple of length {}",
                        elems.len()
                    ))
                    .with_code("E0306")
                    .with_primary(field_span, "invalid tuple index"),
                );
                Ty::Error
            }
            Ty::DiffWitness(inner) => match field {
                "tick" => Ty::Int(IntTy::U32),
                "left" | "right" => *inner,
                _ => Ty::Error,
            },
            Ty::StrSpan | Ty::ByteSpan => match field {
                "start" | "len" => Ty::Int(IntTy::U32),
                _ => Ty::Error,
            },
            Ty::StrSpan64 => match field {
                "start" | "len" => Ty::Int(IntTy::U64),
                _ => Ty::Error,
            },
            Ty::ComptimeField => match field {
                "name" | "ty" | "element_ty" | "key_ty" => Ty::Str,
                "index" | "offset" | "size" | "align" | "gpu_offset" | "gpu_size" | "gpu_align" => {
                    Ty::Int(IntTy::Usize)
                }
                "attrs" => Ty::Slice(Box::new(Ty::Str)),
                "is_pub" | "is_copy" | "is_struct" | "is_enum" | "is_option" | "is_vector" | "is_array" | "is_map" => Ty::Bool,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("comptime field descriptor has no property `{field}`"))
                            .with_code("E0306")
                            .with_primary(field_span, "expected `name`, `ty`, `element_ty`, `key_ty`, `index`, `offset`, `size`, `align`, `gpu_offset`, `gpu_size`, `gpu_align`, `attrs`, `is_pub`, `is_copy`, `is_struct`, `is_enum`, `is_option`, `is_vector`, `is_array`, or `is_map`"),
                    );
                    Ty::Error
                }
            },
            Ty::ComptimeVariant => match field {
                "name" => Ty::Str,
                "index" => Ty::Int(IntTy::U32),
                "field_count" => Ty::Int(IntTy::Usize),
                "is_struct" | "is_tuple" => Ty::Bool,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("comptime variant descriptor has no property `{field}`"))
                            .with_code("E0306")
                            .with_primary(field_span, "expected `name`, `index`, `field_count`, `is_struct`, or `is_tuple`"),
                    );
                    Ty::Error
                }
            },
            Ty::TableStats => {
                if Ty::TABLE_STATS_FIELDS.contains(&field) {
                    Ty::Int(IntTy::Usize)
                } else {
                    self.diagnostics.push(Diagnostic::error(format!("TableStats has no field `{field}`"))
                        .with_code("E0306").with_primary(field_span, "unknown table counter"));
                    Ty::Error
                }
            }
            Ty::ColumnsView { elem, fields } => {
                if !fields.iter().any(|f| f == field) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "column `{field}` is not in projected view `columns<{}, {}>`",
                            elem.display(self.hir),
                            fields.join(", ")
                        ))
                        .with_code("E0306")
                        .with_primary(field_span, "column not projected"),
                    );
                    return Ty::Error;
                }
                match self.resolve_struct_field_ty(&elem, field) {
                    Some(fty) => Ty::Slice(Box::new(fty)),
                    None => Ty::Error,
                }
            }
            Ty::TypeRef(inner) => {
                if *inner == Ty::FmtError && field == "BufferTooSmall" {
                    return Ty::FmtError;
                }
                if inner.error_code(field).is_some() {
                    return *inner;
                }
                match inner.as_ref() {
                    Ty::RecvState(elem) if matches!(field, "Empty" | "Closed") => {
                        return Ty::RecvState(elem.clone());
                    }
                    Ty::SendOwnedResult(elem) if field == "Ok" => {
                        return Ty::SendOwnedResult(elem.clone());
                    }
                    Ty::RecvWaitResult(elem) if matches!(field, "Closed" | "TimedOut" | "Cancelled") => {
                        return Ty::RecvWaitResult(elem.clone());
                    }
                    Ty::SendWaitResult(elem) if field == "Ok" => {
                        return Ty::SendWaitResult(elem.clone());
                    }
                    Ty::WaitEvent(elem) if field == "TimeUp" => {
                        return Ty::WaitEvent(elem.clone());
                    }
                    _ => {}
                }
                if let Ty::Named(enum_id, _) = *inner {
                    if let Some(e) = self.hir.enums.get(&enum_id).cloned() {
                        if e.variants.iter().any(|v| v.name == field) {
                            return Ty::Named(enum_id, Vec::new());
                        }
                        self.emit_unknown_variant(&e, field, "", field_span);
                        return Ty::Error;
                    }
                }
                if !self.hir.traits.is_empty()
                    && matches!(inner.as_ref(), Ty::Named(..) | Ty::TypeParam(..))
                {
                    let mut found: Vec<(DefId, Ty)> = Vec::new();
                    let mut seen_traits = HashSet::new();
                    match inner.as_ref() {
                        Ty::TypeParam(idx, _) => {
                            let bounds = self
                                .active_type_param_bounds
                                .get(idx)
                                .cloned()
                                .unwrap_or_default();
                            for (tid_opt, _, _) in self.expand_trait_bounds(&bounds) {
                                let Some(tid) = tid_opt else { continue };
                                if !seen_traits.insert(tid) {
                                    continue;
                                }
                                if let Some(tr) = self.hir.traits.get(&tid) {
                                    if let Some(ac) = tr.assoc_consts.iter().find(|c| c.name == field) {
                                        found.push((tid, self.lower_hir_type(&ac.ty)));
                                    }
                                }
                            }
                        }
                        Ty::Named(did, _) => {
                            if let Some(tr) = self.hir.traits.get(did) {
                                if let Some(ac) = tr.assoc_consts.iter().find(|c| c.name == field) {
                                    found.push((*did, self.lower_hir_type(&ac.ty)));
                                }
                            } else {
                                for imp in &self.hir.impls {
                                    let Some(tid) = imp.trait_id else { continue };
                                    if !seen_traits.insert(tid) {
                                        continue;
                                    }
                                    if let Some((cty, _)) =
                                        crate::checker::traits::coherence::resolve_assoc_const(
                                            self.hir,
                                            inner.as_ref(),
                                            tid,
                                            field,
                                            &self.active_type_param_bounds,
                                        )
                                    {
                                        found.push((tid, cty));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    if found.len() == 1 {
                        let (tid, ty) = found.pop().expect("len 1");
                        self.call_trait_ids.insert(expr_id, tid);
                        return ty;
                    }
                    if found.len() > 1 {
                        let mut diag = Diagnostic::error(format!(
                            "ambiguous associated constant `{field}` on `{}`",
                            inner.display(self.hir)
                        ))
                        .with_code("E0317")
                        .with_primary(field_span, "multiple traits define this associated constant");
                        for (tid, _) in found {
                            if let Some(tr) = self.hir.traits.get(&tid) {
                                diag = diag.with_secondary(
                                    tr.span,
                                    format!("candidate from trait `{}`", tr.name),
                                );
                            }
                        }
                        self.diagnostics.push(diag);
                        return Ty::Error;
                    }
                    let report_missing = match inner.as_ref() {
                        Ty::TypeParam(..) => true,
                        Ty::Named(did, _) => self.hir.structs.contains_key(did),
                        _ => false,
                    };
                    if report_missing {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "type `{}` has no associated constant `{field}`",
                                inner.display(self.hir)
                            ))
                            .with_code("E0306")
                            .with_primary(field_span, "unknown associated constant"),
                        );
                    }
                }
                Ty::Error
            }
            Ty::Capability(cap) => {
                if let Some(spec) = builtin_cap_spec(&cap) {
                    if spec.provider_values.contains(&field) {
                        return Ty::Capability(cap);
                    }
                    if spec.methods.contains(&field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability operation `{cap}.{field}` must be called with `()`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing call parentheses")
                            .with_help(format!("write `{cap}.{field}()`")),
                        );
                        return Ty::Error;
                    }
                    if spec.provider_ctors.contains(&field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability provider `{cap}.{field}` must be called with `(...)`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing provider arguments")
                            .with_help(format!("write `{cap}.{field}(...)`")),
                        );
                        return Ty::Error;
                    }
                    self.emit_unknown_cap_op(
                        &cap,
                        field,
                        spec.methods,
                        spec.provider_values,
                        field_span,
                        true,
                    );
                    return Ty::Error;
                }
                if let Some(cdef) = self.hir.capabilities.get(&cap) {
                    let mut ops: Vec<&str> = cdef.ops.keys().map(String::as_str).collect();
                    ops.sort_unstable();
                    if cdef.ops.contains_key(field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability operation `{cap}.{field}` must be called with `()`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing call parentheses")
                            .with_help(format!("write `{cap}.{field}()`")),
                        );
                        return Ty::Error;
                    }
                    self.emit_unknown_cap_op(&cap, field, &ops, &[], field_span, true);
                    return Ty::Error;
                }
                self.emit_unknown_cap_op(&cap, field, &[], &[], field_span, true);
                Ty::Error
            }
            Ty::Error | Ty::Never => Ty::Error,
            other => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "type `{}` has no field `{field}`",
                        other.display(self.hir)
                    ))
                    .with_code("E0306")
                    .with_primary(field_span, "field not found"),
                );
                Ty::Error
            }
        }
    }

}
