use super::*;


impl Checker<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_method_call(
        &mut self,
        call_id: HirId,
        base: &HirExpr,
        method: &str,
        method_span: Span,
        type_args: &[HirType],
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        // Check Law of Exclusivity across call args (and check mutable iteration structural mutation!).
        if method != "project" {
            self.check_exclusivity_in_args(args);
        }
        self.check_mut_iter_structural_op(base, method, method_span);

        if matches!(
            base.kind,
            HirExprKind::Path { res: Resolution::Builtin(slime_hir::BuiltinSym::TaskScope), .. }
        ) {
            return self.check_task_scope_method(method, type_args, args, call_span);
        }

        let base_ty = self.check_expr(base, None);
        let resolved = self.tctx.resolve(&base_ty);

        if let Ty::Wrapping(ref inner) | Ty::Saturating(ref inner) = resolved {
            if method == "value" && args.is_empty() && type_args.is_empty() {
                return inner.as_ref().clone();
            }
        }
        if resolved == Ty::Decimal {
            match method {
                "mantissa" if args.is_empty() => return Ty::Int(IntTy::I128),
                "scale" if args.is_empty() => return Ty::Int(IntTy::U32),
                "normalize" | "neg" | "abs" if args.is_empty() => return Ty::Decimal,
                "to_string" if args.is_empty() => return Ty::String,
                "checked_add" | "checked_sub" | "checked_mul" if args.len() == 1 => {
                    let g = self.check_expr(&args[0].value, Some(&Ty::Decimal));
                    if !self.tctx.unify(&g, &Ty::Decimal) {
                        self.type_mismatch(args[0].span, &Ty::Decimal, &g);
                    }
                    return Ty::Option(Box::new(Ty::Decimal));
                }
                "checked_div" if args.len() == 3 => {
                    let g0 = self.check_expr(&args[0].value, Some(&Ty::Decimal));
                    if !self.tctx.unify(&g0, &Ty::Decimal) {
                        self.type_mismatch(args[0].span, &Ty::Decimal, &g0);
                    }
                    for a in &args[1..] {
                        let g = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::U32)) {
                            self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &g);
                        }
                    }
                    return Ty::Option(Box::new(Ty::Decimal));
                }
                "round_to" if args.len() == 2 => {
                    for a in args {
                        let g = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::U32)) {
                            self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &g);
                        }
                    }
                    return Ty::Option(Box::new(Ty::Decimal));
                }
                _ => {}
            }
        }
        if resolved == Ty::BigInt {
            match method {
                "neg" | "abs" | "clone" if args.is_empty() => return Ty::BigInt,
                "to_string" if args.is_empty() => return Ty::String,
                "to_i64" if args.is_empty() => return Ty::Option(Box::new(Ty::Int(IntTy::I64))),
                "to_i128" if args.is_empty() => return Ty::Option(Box::new(Ty::Int(IntTy::I128))),
                "to_u128" if args.is_empty() => return Ty::Option(Box::new(Ty::Int(IntTy::U128))),
                "add" | "sub" | "mul" | "div" | "rem" | "bitand" | "bitor" | "bitxor" if args.len() == 1 => {
                    let g = self.check_expr(&args[0].value, Some(&Ty::BigInt));
                    if !self.tctx.unify(&g, &Ty::BigInt) {
                        self.type_mismatch(args[0].span, &Ty::BigInt, &g);
                    }
                    return Ty::BigInt;
                }
                "shl" | "shr" if args.len() == 1 => {
                    let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U32)));
                    if !self.tctx.unify(&g, &Ty::Int(IntTy::U32)) {
                        self.type_mismatch(args[0].span, &Ty::Int(IntTy::U32), &g);
                    }
                    return Ty::BigInt;
                }
                _ => {}
            }
        }
        if let Ty::Secret(ref inner) = resolved {
            if method == "expose_secret" && args.is_empty() {
                return inner.as_ref().clone();
            }
        }
        if method == "clone" && args.is_empty() && type_args.is_empty() {
            if let Some(ret) = self.derived_clone(&resolved, call_span) {
                return ret;
            }
        }
        if let Some(ret) = self.check_t12_instance_method(&resolved, method, args, call_span) {
            return ret;
        }
        if let Ty::BuiltinHandle(hk) = resolved {
            return self.check_builtin_handle_method(base, hk, method, args, call_span);
        }
        let (smart_inner, smart_is_ro) = match &resolved {
            Ty::View(t) => (t.as_ref(), true),
            Ty::MutView(t) => (t.as_ref(), false),
            other => (other, false),
        };
        if let Ty::Box(ref inner) = smart_inner {
            match method {
                "get" if args.is_empty() => {
                    if inner.is_copy(self.hir) {
                        return inner.as_ref().clone();
                    }
                    return Ty::View(inner.clone());
                }
                "get_mut" if args.is_empty() && !smart_is_ro => {
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    if let Some(root) = self.place_root_local(base) {
                        self.invalidate_place_views(root, base, None, call_span);
                    }
                    return Ty::MutView(inner.clone());
                }
                "replace" if args.len() == 1 && !smart_is_ro => {
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    let vt = self.check_expr(&args[0].value, Some(inner));
                    let _ = self.tctx.unify_coerce(&vt, inner);
                    self.mark_moved_if_non_copy(&args[0].value, &self.tctx.zonk(&vt, true));
                    if let Some(root) = self.place_root_local(base) {
                        self.invalidate_place_views(root, base, None, call_span);
                    }
                    return self.tctx.zonk(inner, true);
                }
                "set" if args.len() == 1 && !smart_is_ro => {
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    let vt = self.check_expr(&args[0].value, Some(inner));
                    let _ = self.tctx.unify_coerce(&vt, inner);
                    self.mark_moved_if_non_copy(&args[0].value, &self.tctx.zonk(&vt, true));
                    if let Some(root) = self.place_root_local(base) {
                        self.invalidate_place_views(root, base, None, call_span);
                    }
                    return Ty::Unit;
                }
                "into_inner" if args.is_empty() && !smart_is_ro => {
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    self.mark_moved_if_non_copy(base, &resolved);
                    return self.tctx.zonk(inner, true);
                }
                _ => {}
            }
        }
        if let Ty::Shared(ref inner) = smart_inner {
            match method {
                "clone" if args.is_empty() => {
                    let out = smart_inner.clone();
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                "downgrade" if args.is_empty() => {
                    let out = Ty::Weak(inner.clone());
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                "get" if args.is_empty() => {
                    if inner.is_copy(self.hir) {
                        return inner.as_ref().clone();
                    }
                    return Ty::View(inner.clone());
                }
                "ref_count" if args.is_empty() => return Ty::Int(IntTy::U64),
                _ => {}
            }
        }
        if let Ty::Weak(ref inner) = smart_inner {
            match method {
                "clone" if args.is_empty() => {
                    let out = smart_inner.clone();
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                "upgrade" if args.is_empty() => {
                    let out = Ty::Option(Box::new(Ty::Shared(inner.clone())));
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                "strong_count" | "weak_count" if args.is_empty() => return Ty::Int(IntTy::U64),
                _ => {}
            }
        }
        if let Ty::DynTrait(tid) | Ty::BoxDyn(tid) = resolved {
            let is_box = matches!(resolved, Ty::BoxDyn(_));
            let ret = self.check_dyn_trait_method(base, tid, is_box, method, args, call_span);
            self.reject_t10_in_restricted_fn(&ret, call_span);
            return ret;
        }
        if let Ty::Iter(ref elem) = resolved {
            if let Some(res) = self.check_iter_method(elem, method, args, expected, call_span) {
                return res;
            }
        }
        if method == "iter" && args.is_empty() {
            let inner = match &resolved {
                Ty::View(t) | Ty::MutView(t) => t.as_ref(),
                other => other,
            };
            if let Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) = inner {
                return Ty::Iter(elem.clone());
            }
        }

        if let Ty::GpuResource(kind) = resolved {
            return self.check_gpu_method(kind, method, type_args, args, call_span);
        }

        if let Ty::ComptimeProj = resolved {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::ComptimeProj;
        }
        if resolved == Ty::ComptimeVariant && type_args.is_empty() {
            if let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind {
                if let Some(target) = self.reflected_types.get(lid).cloned() {
                    if method == "matches" && args.len() == 1 && args[0].mode == ArgMode::Normal {
                        let val = &args[0].value;
                        self.borrowed_place_exprs.insert(val.id);
                        let ty = self.check_expr(val, Some(&target));
                        if !self.tctx.unify(&ty, &target) {
                            self.type_mismatch(val.span, &target, &ty);
                        }
                        return Ty::Bool;
                    }
                    if matches!(method, "make_unit" | "make_default") && args.is_empty() {
                        return Ty::Option(Box::new(target));
                    }
                }
            }
        }
        if resolved == Ty::ComptimeField && method == "make_default" {
            if !args.is_empty() || type_args.len() != 1 {
                self.diagnostics.push(
                    Diagnostic::error("`make_default` on a comptime field expects one type argument and no runtime arguments (e.g. `f.make_default.<T>()`)")
                        .with_code("E0309")
                        .with_primary(call_span, "expected `.make_default.<T>()`"),
                );
                return Ty::Error;
            }
            let target = self.lower_hir_type(&type_args[0]);
            return Ty::Option(Box::new(target));
        }
        if let Ty::ComptimeField | Ty::ComptimeVariant = resolved {
            if method == "has_attr" && args.len() == 1 {
                let at = self.check_expr(&args[0].value, Some(&Ty::Str));
                if !self.tctx.unify_coerce(&at, &Ty::Str) {
                    self.type_mismatch(args[0].span, &Ty::Str, &at);
                }
                return Ty::Bool;
            }
        }
        if method == "parse"
            && (matches!(resolved, Ty::Str | Ty::String)
                || matches!(&resolved, Ty::View(inner) | Ty::MutView(inner) if matches!(inner.as_ref(), Ty::Str | Ty::String)))
        {
                if !args.is_empty() || type_args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("`parse` expects one type argument and no runtime arguments (e.g. `s.parse.<i32>()`)")
                            .with_code("E0309")
                            .with_primary(call_span, "expected `.parse.<T>()`"),
                    );
                    return Ty::Result(Box::new(Ty::Error), Box::new(Ty::FmtError));
                }
                let out_ty = self.lower_hir_type(&type_args[0]);
                return Ty::Result(Box::new(out_ty), Box::new(Ty::FmtError));
        }
        if let Some(result) = self.collection_method(base, &resolved, method, args, call_span) {
            return result;
        }
        if let Some(result) = self.columns_or_table_conv_method(base, &resolved, method, args, call_span) {
            return result;
        }

        if let Ty::Array(elem, _) | Ty::Slice(elem) = &resolved {
            let writes = matches!(method, "fill" | "copy_from" | "swap" | "split_at_mut" | "as_mut_slice");
            if writes || matches!(method, "get" | "split_at" | "as_slice") {
                let arity = match method {
                    "as_slice" | "as_mut_slice" => 0,
                    "swap" => 2,
                    _ => 1,
                };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} argument(s)"))
                        .with_code("E0304").with_primary(call_span, "wrong number of arguments"));
                    return Ty::Error;
                }
                if writes {
                    if let Some(owner) = self.place_root_local(base).filter(|id|
                        !self.is_shared_view(base) && self.hir.local(*id).is_some_and(|l| l.is_mut)
                    ) {
                        self.mut_access_exprs.insert(base.id);
                        if method == "copy_from" && self.view_owners(&args[0].value).contains(&owner) {
                            self.diagnostics.push(Diagnostic::error("copy source overlaps destination")
                                .with_code("E0404").with_primary(call_span, "overlapping slice copy")
                                .with_help("use split_at_mut for disjoint views"));
                        }
                        self.invalidate_place_views(owner, base, None, call_span);
                    } else {
                        self.diagnostics.push(Diagnostic::error(format!("{method} requires mutable storage"))
                            .with_code("E0405").with_primary(base.span, "cannot borrow this buffer mutably")
                            .with_help("supply a mutable buffer or use a read-only operation"));
                    }
                }
                if matches!(method, "get" | "fill" | "copy_from" | "swap") {
                    let element = self.tctx.zonk(elem, true);
                    if !self.copy_proven(&element) {
                        self.diagnostics.push(Diagnostic::error(format!("{method} requires Copy elements"))
                            .with_code("E0401").with_primary(base.span, "cannot duplicate owned storage"));
                    }
                }
                let expected = match method {
                    "fill" => *elem.clone(),
                    "copy_from" => Ty::Slice(elem.clone()),
                    _ => Ty::Int(IntTy::Usize),
                };
                for arg in args {
                    let got = self.check_expr(&arg.value, Some(&expected));
                    if !self.tctx.unify_coerce(&got, &expected) {
                        self.type_mismatch(arg.span, &expected, &got);
                    }
                }
                return match method {
                    "get" => Ty::Option(elem.clone()),
                    "as_slice" | "as_mut_slice" => Ty::Slice(elem.clone()),
                    "split_at" | "split_at_mut" => Ty::Option(Box::new(Ty::Tuple(vec![Ty::Slice(elem.clone()); 2]))),
                    _ => Ty::Unit,
                };
            }
        }

        // Capability calls: `Clock.delta_secs()`, `Input.held(.Space)`, `Gpu.draw_instanced(...)`, etc.
        if let Ty::Capability(cap_name) = &resolved {
            return self.check_capability_call(cap_name, method, args, call_span);
        }

        // Static associated calls on TypeRef (`Arena.new(...)`, `table.<Particle>.with_capacity(...)`, `Tape.generate(...)`, `mat4.identity()`).
        if let Ty::TypeRef(inner) = resolved {
            if matches!(inner.as_ref(), Ty::Wrapping(_) | Ty::Saturating(_)) && method == "new" && args.len() == 1 {
                let is_wrap = matches!(inner.as_ref(), Ty::Wrapping(_));
                let exp_inner = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Wrapping(t) if is_wrap => Some(*t),
                    Ty::Saturating(t) if !is_wrap => Some(*t),
                    _ => None,
                }).or_else(|| match inner.as_ref() {
                    Ty::Wrapping(t) | Ty::Saturating(t) if !matches!(t.as_ref(), Ty::Error) => Some(*t.clone()),
                    _ => None,
                });
                let vt = self.check_expr(&args[0].value, exp_inner.as_ref());
                if let Some(ref ei) = exp_inner {
                    if !self.tctx.unify(&vt, ei) {
                        self.type_mismatch(args[0].span, ei, &vt);
                    }
                }
                let rv = self.tctx.zonk(&vt, true);
                if !matches!(rv, Ty::Int(_) | Ty::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`{}` requires an integer type, found `{}`",
                            if is_wrap { "Wrapping" } else { "Saturating" },
                            rv.display(self.hir)
                        ))
                        .with_code("E0304")
                        .with_primary(args[0].span, "expected an integer"),
                    );
                }
                return if is_wrap {
                    Ty::Wrapping(Box::new(rv))
                } else {
                    Ty::Saturating(Box::new(rv))
                };
            }
            if matches!(inner.as_ref(), Ty::Decimal) {
                match method {
                    "from_i64" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::I64)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::I64)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::I64), &g);
                        }
                        return Ty::Decimal;
                    }
                    "from_i128" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::I128)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::I128)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::I128), &g);
                        }
                        return Ty::Decimal;
                    }
                    "from_scaled" if args.len() == 2 => {
                        let g0 = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::I128)));
                        if !self.tctx.unify(&g0, &Ty::Int(IntTy::I128)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::I128), &g0);
                        }
                        let g1 = self.check_expr(&args[1].value, Some(&Ty::Int(IntTy::U32)));
                        if !self.tctx.unify(&g1, &Ty::Int(IntTy::U32)) {
                            self.type_mismatch(args[1].span, &Ty::Int(IntTy::U32), &g1);
                        }
                        return Ty::Option(Box::new(Ty::Decimal));
                    }
                    "from_str" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Str));
                        if !self.tctx.unify_coerce(&g, &Ty::Str) {
                            self.type_mismatch(args[0].span, &Ty::Str, &g);
                        }
                        return Ty::Option(Box::new(Ty::Decimal));
                    }
                    _ => {}
                }
            }
            if matches!(inner.as_ref(), Ty::BigInt) {
                match method {
                    "from_i64" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::I64)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::I64)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::I64), &g);
                        }
                        return Ty::BigInt;
                    }
                    "from_i128" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::I128)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::I128)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::I128), &g);
                        }
                        return Ty::BigInt;
                    }
                    "from_u128" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U128)));
                        if !self.tctx.unify(&g, &Ty::Int(IntTy::U128)) {
                            self.type_mismatch(args[0].span, &Ty::Int(IntTy::U128), &g);
                        }
                        return Ty::BigInt;
                    }
                    "from_str" if args.len() == 1 => {
                        let g = self.check_expr(&args[0].value, Some(&Ty::Str));
                        if !self.tctx.unify_coerce(&g, &Ty::Str) {
                            self.type_mismatch(args[0].span, &Ty::Str, &g);
                        }
                        return Ty::Option(Box::new(Ty::BigInt));
                    }
                    _ => {}
                }
            }
            if matches!(inner.as_ref(), Ty::Secret(_)) && args.len() == 1 {
                match method {
                    "new" => {
                        let vt = self.check_expr(&args[0].value, None);
                        let rv = self.tctx.zonk(&vt, true);
                        self.mark_moved_if_non_copy(&args[0].value, &rv);
                        return Ty::Secret(Box::new(rv));
                    }
                    "declassify_ct_bit" | "declassify_ciphertext" => {
                        let is_buf = method == "declassify_ciphertext";
                        let exp = if is_buf { Ty::Slice(Box::new(Ty::Int(IntTy::U8))) } else { Ty::Int(IntTy::U8) };
                        let vt = self.check_expr(&args[0].value, Some(&exp));
                        let ok = if is_buf { self.tctx.unify_coerce(&vt, &exp) } else { self.tctx.unify(&vt, &exp) };
                        if !ok { self.type_mismatch(args[0].span, &exp, &vt); }
                        return if is_buf { Ty::Unit } else { exp };
                    }
                    _ => {}
                }
            }
            if let Some(ret) = self.check_t12_static_method(&inner, method, args, expected, call_span) {
                return ret;
            }
            if let Some(ret) = self.check_builtin_enum_ctor(&inner, method, args, expected, call_span) {
                return ret;
            }
            if let Some((sym, recv_args)) = crate::ty::builtin_method_owner(&inner) {
                if let Some(&mid) = self
                    .hir
                    .builtin_inherent_methods
                    .get(&(sym, method.to_owned()))
                {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        if !sig.params.first().is_some_and(|p| p.0 == "self") {
                            self.record_call_edge(mid);
                            self.require_capabilities(&sig.needs, call_span);
                            let mut g_vars: Vec<Ty> = Vec::with_capacity(sig.num_generics);
                            for i in 0..sig.impl_generics_count {
                                g_vars.push(
                                    recv_args
                                        .get(i)
                                        .cloned()
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
                                );
                            }
                            for i in sig.impl_generics_count..sig.num_generics {
                                let m_idx = i - sig.impl_generics_count;
                                g_vars.push(
                                    type_args
                                        .get(m_idx)
                                        .map(|t| self.lower_hir_type(t))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
                                );
                            }
                            self.check_call_against_sig(method, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                }
            }
            match (*inner, method) {
                (Ty::SockAddr, "loopback") if args.len() == 1 => {
                    let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U32)));
                    if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U32)) {
                        self.type_mismatch(args[0].span, &Ty::Int(IntTy::U32), &got);
                    }
                    return Ty::SockAddr;
                }
                (Ty::SockAddr, "new") if args.len() == 2 => {
                    for a in args {
                        let got = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                        if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U32)) {
                            self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &got);
                        }
                    }
                    return Ty::SockAddr;
                }
                (Ty::Table(elem), "new" | "with_capacity") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                    }
                    if self.tctx.resolve(&elem) == Ty::Error {
                        if let Some(Ty::Table(exp_elem)) = expected.map(|t| self.tctx.resolve(t)) {
                            return Ty::Table(exp_elem);
                        }
                    }
                    return Ty::Table(elem);
                }
                (Ty::Columns(elem), "new" | "with_capacity") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                    }
                    if self.tctx.resolve(&elem) == Ty::Error {
                        if let Some(Ty::Columns(exp_elem)) = expected.map(|t| self.tctx.resolve(t)) {
                            return Ty::Columns(exp_elem);
                        }
                    }
                    return Ty::Columns(elem);
                }
                (Ty::Shared(_), "new") if args.len() == 1 => {
                    let val_ty = self.check_expr(&args[0].value, None);
                    let resolved_v = self.tctx.zonk(&val_ty, true);
                    if let Some(bad) = t10::contains_interior_mutability(self.hir, &resolved_v) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`Shared<T>` cannot contain interior mutability ({bad})"
                            ))
                            .with_code("E0330")
                            .with_primary(args[0].span, "cycles are prevented by forbidding interior mutability in Shared<T>"),
                        );
                    }
                    self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                    let out = Ty::Shared(Box::new(resolved_v));
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                (Ty::BoxDyn(raw_tid), "new") if args.len() == 1 => {
                    let box_inner_hint = (raw_tid == BOX_CONSTRUCTOR)
                        .then(|| match expected.map(|e| self.tctx.resolve(e)) {
                            Some(Ty::Box(exp_inner)) => Some(*exp_inner),
                            _ => None,
                        })
                        .flatten();
                    let val_ty = self.check_expr(&args[0].value, box_inner_hint.as_ref());
                    let resolved_v = self.tctx.zonk(&val_ty, true);
                    let target_tid = if raw_tid == BOX_CONSTRUCTOR {
                        match expected.map(|e| self.tctx.resolve(e)) {
                            Some(Ty::BoxDyn(tid)) => tid,
                            Some(Ty::Box(exp_inner)) => {
                                if !self.can_coerce_t10(&resolved_v, &exp_inner)
                                    && !self.tctx.unify_coerce(&resolved_v, &exp_inner)
                                {
                                    self.type_mismatch(args[0].span, &exp_inner, &resolved_v);
                                }
                                self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                                let out = Ty::Box(Box::new(self.tctx.zonk(&exp_inner, true)));
                                self.reject_t10_in_restricted_fn(&out, call_span);
                                return out;
                            }
                            _ => {
                                self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                                let out = Ty::Box(Box::new(resolved_v));
                                self.reject_t10_in_restricted_fn(&out, call_span);
                                return out;
                            }
                        }
                    } else {
                        raw_tid
                    };
                    if !t10::implements_trait_in_scope(
                        self.hir,
                        &resolved_v,
                        target_tid,
                        &self.active_type_param_bounds,
                    ) && resolved_v != Ty::Error
                    {
                        let tname = self.hir.traits.get(&target_tid).map_or("?", |t| t.name.as_str());
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "type `{}` does not implement trait `{tname}`",
                                resolved_v.display(self.hir)
                            ))
                            .with_code("E0311")
                            .with_primary(args[0].span, format!("expected an implementor of `{tname}`")),
                        );
                    }
                    if let Some(diag) = t10::check_object_safety(self.hir, target_tid, call_span) {
                        self.diagnostics.push(diag);
                    }
                    if resolved_v != Ty::Error {
                        if let Some(diag) = t10::check_trait_object_transfer(
                            self.hir,
                            &resolved_v,
                            target_tid,
                            &self.active_type_param_bounds,
                            call_span,
                        ) {
                            self.diagnostics.push(diag);
                        }
                    }
                    self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                    let out = Ty::BoxDyn(target_tid);
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                (Ty::Tape(_), "generate") => {
                    let i_ty = self.tctx.fresh(InferKind::General);
                    if let Some(len_arg) = args.first() {
                        let _ = self.check_expr(&len_arg.value, Some(&Ty::Int(IntTy::U32)));
                    }
                    if let Some(cb) = args.get(1) {
                        let exp_cb = Ty::Fn {
                            params: vec![(ParamMode::Read, Ty::Int(IntTy::U32))],
                            ret: Box::new(i_ty.clone()),
                            needs: Vec::new(),
                        };
                        let ct = self.check_expr(&cb.value, Some(&exp_cb));
                        let _ = self.tctx.unify(&ct, &exp_cb);
                    }
                    return Ty::Tape(Box::new(i_ty));
                }
                (Ty::Mat(n), "identity" | "from_cols") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Mat(n);
                }
                (Ty::Int(ity), "try_from") => {
                    if args.len() != 1 {
                        self.diagnostics.push(Diagnostic::error("try_from expects one integer argument")
                            .with_code("E0309").with_primary(call_span, "incorrect argument count"));
                    }
                    for a in args {
                        let got = self.check_expr(&a.value, None);
                        if !matches!(self.tctx.zonk(&got, true), Ty::Int(_) | Ty::Error) {
                            self.diagnostics.push(Diagnostic::error("try_from requires an integer")
                                .with_code("E0304").with_primary(a.span, "expected an integer"));
                        }
                    }
                    return Ty::Option(Box::new(Ty::Int(ity)));
                }
                (Ty::Int(ity), "from_le_bytes" | "from_be_bytes") => {
                    let bytes = (ity.bits(self.pointer_width) / 8) as usize;
                    let expected = Ty::Array(
                        Box::new(Ty::Int(IntTy::U8)),
                        Some(ConstLen::Value(bytes)),
                    );
                    if args.len() != 1 {
                        self.diagnostics.push(
                            Diagnostic::error(format!("{method} expects one [u8; {bytes}] argument"))
                                .with_code("E0309")
                                .with_primary(call_span, "incorrect argument count"),
                        );
                    }
                    for a in args {
                        let got = self.check_expr(&a.value, Some(&expected));
                        if !self.tctx.unify(&got, &expected) {
                            self.type_mismatch(a.span, &expected, &got);
                        }
                    }
                    return Ty::Int(ity);
                }
                (Ty::Float(fty), "from_bits") => {
                    let expected = match fty {
                        FloatTy::F16 | FloatTy::Bf16 => Ty::Int(IntTy::U16),
                        FloatTy::F32 => Ty::Int(IntTy::U32),
                        FloatTy::F64 => Ty::Int(IntTy::U64),
                    };
                    if args.len() != 1 {
                        self.diagnostics.push(
                            Diagnostic::error("from_bits expects one unsigned integer argument")
                                .with_code("E0309")
                                .with_primary(call_span, "incorrect argument count"),
                        );
                    }
                    for a in args {
                        let got = self.check_expr(&a.value, Some(&expected));
                        let resolved = self.tctx.zonk(&got, true);
                        if resolved != expected && !matches!(resolved, Ty::Error) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "expected `{}`, found `{}`",
                                    expected.display(self.hir),
                                    resolved.display(self.hir)
                                ))
                                .with_code("E0304")
                                .with_primary(a.span, "mismatched argument type"),
                            );
                        }
                    }
                    return Ty::Float(fty);
                }
                (Ty::TypeParam(tp_idx, tp_name), m) => {
                    if let Some((trait_id, mid)) =
                        self.resolve_type_param_trait_method(tp_idx, &tp_name, m, method_span, args)
                    {
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            self.record_call_edge(mid);
                            self.require_callee_caps(mid, &sig.needs, call_span);
                            let tp_ty = Ty::TypeParam(tp_idx, tp_name);
                            let sig = subst_trait_self_sig(&sig, trait_id, &tp_ty);
                            let g_vars: Vec<Ty> = (0..sig.num_generics)
                                .map(|i| {
                                    type_args
                                        .get(i)
                                        .map(|t| self.lower_hir_type(t))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                                })
                                .collect();
                            self.check_call_against_sig(m, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(m, &sig.generic_bounds, &g_vars, call_span);
                            self.call_trait_ids.insert(call_id, trait_id);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                    return Ty::Error;
                }
                (Ty::Named(def_id, explicit_args), m) => {
                    if m == "check" {
                        for a in args {
                            let _ = self.check_expr(&a.value, None);
                        }
                        return Ty::Result(
                            Box::new(Ty::Named(def_id, Vec::new())),
                            Box::new(Ty::CheckError),
                        );
                    }
                    // Enum tuple-variant constructor `Shape.Circle(2.0)`.
                    if let Some(edef) = self.hir.enums.get(&def_id).cloned() {
                        if let Some(v) = edef.variants.iter().find(|v| v.name == m) {
                            if let HirVariantKind::Tuple(ts) = &v.kind {
                                crate::checker::targets::check_def_guard(self, def_id, call_span);
                                let vars: Vec<_> = edef.generics.iter()
                                    .map(|_| self.tctx.fresh(InferKind::General)).collect();
                                self.check_variant_args(ts, &vars, args, call_span);
                                return Ty::Named(def_id, vars);
                            }
                        }
                    }
                    let resolved_mid = if let Some(&mid) =
                        self.hir.inherent_methods.get(&(def_id, m.to_owned()))
                    {
                        Some(mid)
                    } else if let Some(cands) =
                        self.hir.all_trait_impl_methods.get(&(def_id, m.to_owned()))
                    {
                        if cands.len() > 1 {
                            self.emit_ambiguous_trait_method(def_id, m, method_span, cands);
                            for a in args {
                                let _ = self.check_expr(&a.value, None);
                            }
                            return Ty::Error;
                        }
                        cands.first().map(|c| c.fn_id)
                    } else {
                        None
                    };
                    if let Some(mid) = resolved_mid {
                        crate::checker::targets::check_def_guard(self, mid, call_span);
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            self.record_call_edge(mid);
                            self.require_callee_caps(mid, &sig.needs, call_span);
                            let g_vars: Vec<Ty> = (0..sig.num_generics)
                                .map(|i| {
                                    explicit_args
                                        .get(i)
                                        .cloned()
                                        .or_else(|| type_args.get(i).map(|t| self.lower_hir_type(t)))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                                })
                                .collect();
                            self.check_call_against_sig(m, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(m, &sig.generic_bounds, &g_vars, call_span);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                    if m.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
                        if let Some(edef) = self.hir.enums.get(&def_id).cloned() {
                            self.emit_unknown_variant(&edef, m, "", method_span);
                            for a in args {
                                let _ = self.check_expr(&a.value, None);
                            }
                            return Ty::Error;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error(format!("no associated function `{m}` found"))
                            .with_code("E0310")
                            .with_primary(method_span, "unknown associated function"),
                    );
                    return Ty::Error;
                }
                (other, m) => {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    if !matches!(other, Ty::Error | Ty::Infer(_)) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "no associated function `{m}` found for type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0310")
                            .with_primary(method_span, "unknown associated function"),
                        );
                    }
                    return Ty::Error;
                }
            }
        }

        // Opaque `-> impl Trait` returns expose only their declared trait bounds (and supertraits),
        // regardless of whether the producer function has already been checked.
        if let Some(bounds) = self.opaque_exprs.get(&base.id).cloned() {
            let names = bounds.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>().join(" + ");
            if let Some((trait_id, mid)) = self.resolve_trait_method_on_bounds(
                &format!("opaque return type `impl {names}`"),
                &bounds,
                method,
                method_span,
                args,
            ) {
                return self.check_bounded_trait_method(
                    call_id, base, &resolved, trait_id, mid, method, type_args, args, call_span,
                );
            }
            return Ty::Error;
        }

        // Trait-bounded generic type parameter method calls (`src.next_byte()` where `S: ByteSource`).
        if let Ty::TypeParam(tp_idx, ref tp_name) = resolved {
            if method == "clone"
                && args.is_empty()
                && self
                    .current_fn_id
                    .and_then(|id| self.hir.fns.get(&id))
                    .is_some_and(|f| f.builtin_owner.is_some() || f.from_std)
            {
                return resolved;
            }
            if let Some((trait_id, mid)) =
                self.resolve_type_param_trait_method(tp_idx, tp_name, method, method_span, args)
            {
                return self.check_bounded_trait_method(
                    call_id, base, &resolved, trait_id, mid, method, type_args, args, call_span,
                );
            }
            return Ty::Error;
        }

        // User-defined inherent and trait methods on structs/enums (including views & generic containers!).
        let (recv_named, recv_view_mut) = match &resolved {
            Ty::Named(def_id, recv_args) => (Some((*def_id, recv_args.clone())), None),
            Ty::View(inner) => match self.tctx.resolve(inner) {
                Ty::Named(def_id, recv_args) => (Some((def_id, recv_args)), Some(false)),
                _ => (None, None),
            },
            Ty::MutView(inner) => match self.tctx.resolve(inner) {
                Ty::Named(def_id, recv_args) => (Some((def_id, recv_args)), Some(true)),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if let Some((def_id, recv_args)) = recv_named {
            let mut matched_trait_id = None;
            let resolved_mid = if let Some(&mid) =
                self.hir.inherent_methods.get(&(def_id, method.to_owned()))
            {
                Some(mid)
            } else if let Some((tid, mid)) = self.hir.traits.contains_key(&def_id).then(|| {
                let (tids, _) = crate::checker::traits::coherence::expand_trait_supertraits(self.hir, def_id);
                tids.into_iter().find_map(|tid| {
                    let tr = self.hir.traits.get(&tid)?;
                    let mid = tr.methods.iter().copied().find(|m| {
                        self.hir.fns.get(m).is_some_and(|f| f.name == method)
                    })?;
                    Some((tid, mid))
                })
            }).flatten() {
                matched_trait_id = Some(tid);
                Some(mid)
            } else if let Some(cands) =
                self.hir.all_trait_impl_methods.get(&(def_id, method.to_owned()))
            {
                if cands.len() > 1 {
                    let arg_tys: Vec<Ty> = args
                        .iter()
                        .map(|a| self.check_expr(&a.value, None))
                        .collect();
                    let same_trait = cands.iter().all(|c| c.trait_id == cands[0].trait_id);
                    let picked: Vec<_> = if same_trait {
                        cands
                            .iter()
                            .filter(|c| {
                                let Some(sig) = self.fn_sigs.get(&c.fn_id) else {
                                    return false;
                                };
                                let params: Vec<_> =
                                    sig.params.iter().skip(1).collect();
                                if params.len() != arg_tys.len() {
                                    return false;
                                }
                                let mut probe = self.tctx.clone();
                                let g_vars: Vec<Ty> = (0..sig.num_generics)
                                    .map(|i| {
                                        recv_args
                                            .get(i)
                                            .cloned()
                                            .unwrap_or_else(|| probe.fresh(InferKind::General))
                                    })
                                    .collect();
                                params.iter().zip(&arg_tys).all(|(p, at)| {
                                    let exp = subst_ty(&p.2, &g_vars);
                                    probe.unify_coerce(at, &exp)
                                })
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if picked.len() == 1 {
                        matched_trait_id = Some(picked[0].trait_id);
                        Some(picked[0].fn_id)
                    } else {
                        self.emit_ambiguous_trait_method(def_id, method, method_span, cands);
                        return Ty::Error;
                    }
                } else {
                    matched_trait_id = cands.first().map(|c| c.trait_id);
                    cands.first().map(|c| c.fn_id)
                }
            } else {
                None
            };
            if let Some(tid) = matched_trait_id {
                self.call_trait_ids.insert(call_id, tid);
            }
            if let Some(mid) = resolved_mid {
                crate::checker::targets::check_def_guard(self, mid, call_span);
                if let Some(ret) = self.check_resolved_inherent_method(
                    base,
                    &resolved,
                    recv_view_mut,
                    &recv_args,
                    method,
                    type_args,
                    args,
                    call_id,
                    call_span,
                    mid,
                ) {
                    return ret;
                }
            } else if !self.hir.traits.is_empty() {
                let mut found: Vec<(DefId, DefId, Vec<Ty>)> = Vec::new();
                let mut trait_ids: Vec<DefId> = self.hir.traits.keys().copied().collect();
                trait_ids.sort();
                let concrete_recv = match &resolved {
                    Ty::View(inner) | Ty::MutView(inner) => inner.as_ref().clone(),
                    other => other.clone(),
                };
                for tid in trait_ids {
                    if let Some((mid, impl_args)) =
                        crate::checker::traits::coherence::resolve_trait_method_impl(
                            self.hir,
                            &concrete_recv,
                            tid,
                            method,
                            &self.active_type_param_bounds,
                        )
                    {
                        found.push((tid, mid, impl_args));
                    }
                }
                if found.len() == 1 {
                    let (tid, mid, _impl_args) = found.pop().expect("len 1");
                    crate::checker::targets::check_def_guard(self, mid, call_span);
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        self.record_call_edge(mid);
                        self.require_callee_caps(mid, &sig.needs, call_span);
                        let mut sig = subst_trait_self_sig(&sig, tid, &concrete_recv);
                        if sig.params.first().is_some_and(|p| p.0 == "self") {
                            let self_mode = sig.params.remove(0).1;
                            if self_mode == ParamMode::Mut {
                                self.check_receiver_mut_exclusivity(base, args, call_span);
                                if let Some(root) = self.place_root_local(base) {
                                    self.invalidate_place_views(root, base, None, call_span);
                                }
                            }
                        }
                        let g_vars: Vec<Ty> = (0..sig.num_generics)
                            .map(|i| {
                                type_args
                                    .get(i)
                                    .map(|t| self.lower_hir_type(t))
                                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                            })
                            .collect();
                        self.check_call_against_sig(method, &sig, &g_vars, args, false, None, call_span);
                        self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
                        self.call_trait_ids.insert(call_id, tid);
                        if !g_vars.is_empty() {
                            self.generic_call(call_id, mid, call_span, g_vars.clone());
                        }
                        let ret = subst_ty(&sig.ret, &g_vars);
                        self.reject_t10_in_restricted_fn(&ret, call_span);
                        return ret;
                    }
                } else if found.len() > 1 {
                    let mut diag = Diagnostic::error(format!(
                        "ambiguous trait method `{method}` on type `{}`",
                        concrete_recv.display(self.hir)
                    ))
                    .with_code("E0317")
                    .with_primary(method_span, "multiple trait implementations apply");
                    for (tid, _, _) in found {
                        if let Some(tr) = self.hir.traits.get(&tid) {
                            diag = diag.with_secondary(
                                tr.span,
                                format!("candidate from trait `{}`", tr.name),
                            );
                        }
                    }
                    self.diagnostics.push(diag);
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Error;
                }
            }
        }

        // Embedded `std/` inherent methods attached to built-in types.
        if let Some((sym, recv_args)) = crate::ty::builtin_method_owner(&resolved) {
            if let Some(&mid) = self
                .hir
                .builtin_inherent_methods
                .get(&(sym, method.to_owned()))
            {
                let view_mut = match &resolved {
                    Ty::View(_) => Some(false),
                    Ty::MutView(_) => Some(true),
                    _ => None,
                };
                if let Some(ret) = self.check_resolved_inherent_method(
                    base,
                    &resolved,
                    view_mut,
                    &recv_args,
                    method,
                    type_args,
                    args,
                    call_id,
                    call_span,
                    mid,
                ) {
                    return ret;
                }
            }
        }

        // Built-in mutating methods invalidate borrowed views and require receiver exclusivity.
        if is_builtin_mutating_method(method) {
            self.check_receiver_mut_exclusivity(base, args, call_span);
            if let Some(root) = self.place_root_local(base) {
                self.invalidate_place_views(root, base, None, call_span);
            }
        }

        if matches!(resolved, Ty::Range(_)) && matches!(method, "step_by" | "rev") {
            let arity = usize::from(method == "step_by");
            if args.len() != arity {
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} arguments"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for arg in args {
                let ty = self.check_expr(&arg.value, None);
                if !matches!(self.tctx.zonk(&ty, true), Ty::Int(_) | Ty::Error) {
                    self.diagnostics.push(Diagnostic::error("step_by requires a positive integer")
                        .with_code("E0304").with_primary(arg.span, "expected integer"));
                }
            }
            return resolved;
        }

        // The method and free-function forms must agree on operand precision.
        let float_method = matches!(method, "pow" | "exp" | "log" | "log2" | "tan" | "sin" | "cos"
            | "asin" | "acos" | "atan" | "atan2" | "hypot" | "fract" | "sqrt"
            | "floor" | "ceil" | "round" | "round_i32" | "trunc_i32" | "ceil_i32" | "floor_i32"
            | "to_i32" | "to_i64" | "to_u32" | "to_u64");
        let float_receiver = matches!(resolved, Ty::Float(_) | Ty::Infer(crate::ty::InferVar { kind: InferKind::Float, .. }));
        let integer_receiver = matches!(resolved, Ty::Int(_) | Ty::Infer(crate::ty::InferVar { kind: InferKind::Int, .. }));
        let scalar_method = matches!(method, "abs" | "min" | "max" | "clamp" | "to_f16" | "to_bf16" | "to_f32" | "to_f64");
        if (float_method && float_receiver) || (scalar_method && (integer_receiver || float_receiver)) {
            let arity = match method {
                "pow" | "min" | "max" | "atan2" | "hypot" => 1,
                "clamp" => 2,
                _ => 0,
            };
            if !type_args.is_empty() {
                self.diagnostics.push(Diagnostic::error(format!("{method} takes no type arguments"))
                    .with_code("E0309").with_primary(call_span, "remove the type arguments"));
            } else if args.len() != arity {
                let noun = if arity == 1 { "argument" } else { "arguments" };
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} {noun}"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for a in args {
                let got = self.check_expr(&a.value, Some(&resolved));
                if !self.tctx.unify(&got, &resolved) {
                    self.type_mismatch(a.span, &resolved, &got);
                }
            }
            return match method {
                "round_i32" | "trunc_i32" | "ceil_i32" | "floor_i32" | "to_i32" => Ty::Int(IntTy::I32),
                "to_i64" => Ty::Int(IntTy::I64),
                "to_u32" => Ty::Int(IntTy::U32),
                "to_u64" => Ty::Int(IntTy::U64),
                "to_f16" => Ty::Float(FloatTy::F16),
                "to_bf16" => Ty::Float(FloatTy::Bf16),
                "to_f32" => Ty::Float(FloatTy::F32),
                "to_f64" => Ty::Float(FloatTy::F64),
                _ => resolved,
            };
        }

        if integer_receiver && method == "pow" {
            if args.len() != 1 {
                self.diagnostics.push(Diagnostic::error("pow expects 1 u32 exponent argument")
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for a in args {
                let got = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                if !self.tctx.unify(&got, &Ty::Int(IntTy::U32)) {
                    self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &got);
                }
            }
            return resolved;
        }

        if integer_receiver && matches!(method,
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem" | "checked_neg"
            | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg"
            | "wrapping_shl" | "wrapping_shr" | "rotate_left" | "rotate_right" | "saturating_add" | "saturating_sub" | "saturating_mul"
            | "swap_bytes" | "to_le_bytes" | "to_be_bytes")
        {
            let arity = usize::from(!matches!(method, "wrapping_neg" | "checked_neg" | "swap_bytes" | "to_le_bytes" | "to_be_bytes"));
            if args.len() != arity {
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} arguments"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            let operand = if matches!(method, "wrapping_shl" | "wrapping_shr" | "rotate_left" | "rotate_right") {
                Ty::Int(IntTy::U32)
            } else {
                resolved.clone()
            };
            for a in args {
                let got = self.check_expr(&a.value, Some(&operand));
                if !self.tctx.unify(&got, &operand) {
                    self.type_mismatch(a.span, &operand, &got);
                }
            }
            if matches!(method, "to_le_bytes" | "to_be_bytes") {
                let concrete = self.tctx.zonk(&resolved, true);
                let bytes = match concrete {
                    Ty::Int(ity) => (ity.bits(self.pointer_width) / 8) as usize,
                    _ => return Ty::Error,
                };
                return Ty::Array(Box::new(Ty::Int(IntTy::U8)), Some(ConstLen::Value(bytes)));
            }
            return if method.starts_with("checked_") { Ty::Option(Box::new(resolved)) } else { resolved };
        }

        if method == "sort_by" && matches!(resolved, Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_)) {
            if args.len() != 1 {
                self.diagnostics.push(
                    Diagnostic::error("sort_by expects 1 comparator closure argument")
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect argument count"),
                );
            }
            if let Some(root) = self.place_root_local(base) {
                if self.hir.local(root).is_some_and(|l| !l.is_mut) && !matches!(resolved, Ty::Slice(_)) {
                    self.diagnostics.push(
                        Diagnostic::error("sort_by requires a mutable array, slice, or Vec")
                            .with_code("E0405")
                            .with_primary(base.span, "declare the binding with `let mut`"),
                    );
                }
            }
            if self.is_shared_view(base) {
                self.diagnostics.push(
                    Diagnostic::error("cannot sort through a shared slice")
                        .with_code("E0405")
                        .with_primary(base.span, "read-only view"),
                );
            }
            let elem_ty = match &resolved {
                Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) => {
                    self.tctx.zonk(elem, true)
                }
                _ => unreachable!(),
            };
            if !matches!(elem_ty, Ty::Infer(_) | Ty::TypeParam(..)) && !elem_ty.is_copy(self.hir) {
                self.diagnostics.push(
                    Diagnostic::error("cannot sort non-Copy elements with `sort_by`")
                        .with_code("E0401")
                        .with_primary(
                            base.span,
                            "elements must be Copy to sort in place with `sort_by`",
                        ),
                );
            }
        }

        // Integer literals may still acquire a narrower source type from
        // later constraints. Resolve only the destination here.
        if integer_receiver {
            if let Some((dst, _)) = IntTy::conversion(method) {
                if !args.is_empty() || !type_args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`{method}()` takes no arguments"))
                            .with_code("E0309")
                            .with_primary(call_span, "expected no type or value arguments"),
                    );
                }
                return Ty::Int(dst);
            }
        }

        // Use the numeric default for lookup only. Later constraints can
        // still determine the source width, e.g. for count_ones().
        let resolved = if (integer_receiver || float_receiver) && matches!(resolved, Ty::Infer(_)) {
            self.tctx.zonk(&resolved, true)
        } else {
            resolved
        };
        if let Some(ret) = self.check_builtin_method(&resolved, method, args, call_span) {
            self.record_builtin_storage(base, &resolved, method, args, call_span);
            return ret;
        }

        // Callable struct field (`btn.on_click(arg)` where field has type `Fn`/`FnMut`/`FnOnce`).
        if let Ty::Named(sid, ref sargs) = resolved {
            let field_ty = self
                .hir
                .structs
                .get(&sid)
                .and_then(|s| s.fields.iter().find(|f| f.name == method))
                .map(|f| subst_ty(&resolve_hir_type(self.hir, &f.ty), sargs));
            if let Some(Ty::Closure { kind, params, ret, needs }) = field_ty {
                self.require_capabilities(&needs, call_span);
                if kind == crate::ty::ClosureKind::FnMut {
                    let mutable_recv = self
                        .place_root_local(base)
                        .and_then(|id| {
                            let root_is_mut_view = self
                                .local_types
                                .get(&id)
                                .is_some_and(|t| matches!(self.tctx.resolve(t), Ty::MutView(_)));
                            self.hir
                                .local(id)
                                .map(|l| l.is_mut || root_is_mut_view)
                        })
                        .unwrap_or(false)
                        && !self.is_shared_view(base);
                    if !mutable_recv {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot call `FnMut` field `{method}` on immutable binding"
                            ))
                            .with_code("E0405")
                            .with_primary(base.span, "declare the owning binding with `let mut`"),
                        );
                    }
                    self.mut_access_exprs.insert(base.id);
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    if let Some(root) = self.place_root_local(base) {
                        self.invalidate_place_views(root, base, None, call_span);
                    }
                }
                if args.len() != params.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "field closure `{method}` expects {} argument(s), got {}",
                            params.len(),
                            args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "argument count mismatch"),
                    );
                }
                for (a, (_, pty)) in args.iter().zip(params.iter()) {
                    let got = self.check_expr(&a.value, Some(pty));
                    if !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
                        self.type_mismatch(a.span, pty, &got);
                    }
                }
                return *ret;
            }
        }

        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        if !matches!(resolved, Ty::Error | Ty::Never) {
            let mut diag = Diagnostic::error(format!(
                "no method named `{method}` found for type `{}`",
                resolved.display(self.hir)
            ))
            .with_code("E0310")
            .with_primary(method_span, "unknown method");
            if matches!(method, "as_ptr" | "as_mut_ptr")
                && matches!(&resolved, Ty::VecList(_) | Ty::Slice(_) | Ty::Array(..))
            {
                diag = diag.with_help(
                    "pass the slice or `Vec` directly to `extern \"c\"` functions taking `Ptr<u8>` / `MutPtr<u8>` instead of raw pointers",
                );
            }
            self.diagnostics.push(diag);
        }
        Ty::Error
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_resolved_inherent_method(
        &mut self,
        base: &HirExpr,
        resolved: &Ty,
        recv_view_mut: Option<bool>,
        recv_args: &[Ty],
        method: &str,
        type_args: &[HirType],
        args: &[HirCallArg],
        call_id: HirId,
        call_span: Span,
        mid: DefId,
    ) -> Option<Ty> {
        let sig = self.fn_sigs.get(&mid).cloned()?;
        self.record_call_edge(mid);
        if sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut) {
            if recv_view_mut == Some(false) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot call `mut self` method `{method}` on a read-only `view`"
                    ))
                    .with_code("E0405")
                    .with_primary(call_span, "receiver is a read-only `view`")
                    .with_help("use `mut` instead of `view` for the receiver"),
                );
            }
            self.mut_access_exprs.insert(base.id);
            self.check_receiver_mut_exclusivity(base, args, call_span);
            if let Some(root) = self.place_root_local(base) {
                self.invalidate_place_views(root, base, None, call_span);
            }
        } else if sig.params.first().is_some_and(|p| p.1 == ParamMode::Take) {
            if recv_view_mut.is_some() {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot call `take self` method `{method}` on a borrowed view"
                    ))
                    .with_code("E0405")
                    .with_primary(call_span, "cannot move out of a borrowed view")
                    .with_help("pass an owned value or use a read/`mut` method"),
                );
            }
            self.mark_moved_if_non_copy(base, resolved);
        }
        self.require_capabilities(&sig.needs, call_span);
        let mut g_vars: Vec<Ty> = Vec::with_capacity(sig.num_generics);
        for i in 0..sig.impl_generics_count {
            g_vars.push(
                recv_args
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
            );
        }
        for i in sig.impl_generics_count..sig.num_generics {
            let m_idx = i - sig.impl_generics_count;
            g_vars.push(
                type_args
                    .get(m_idx)
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
            );
        }
        self.check_call_against_sig(method, &sig, &g_vars, args, true, Some(base), call_span);
        self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
        if !g_vars.is_empty() {
            self.generic_call(call_id, mid, call_span, g_vars.clone());
        }
        let ret = subst_ty(&sig.ret, &g_vars);
        self.reject_t10_in_restricted_fn(&ret, call_span);
        Some(ret)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_bounded_trait_method(
        &mut self,
        call_id: HirId,
        base: &HirExpr,
        resolved: &Ty,
        trait_id: DefId,
        mid: DefId,
        method: &str,
        type_args: &[HirType],
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        let Some(sig) = self.fn_sigs.get(&mid).cloned() else {
            return Ty::Error;
        };
        self.record_call_edge(mid);
        if sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut) {
            self.mut_access_exprs.insert(base.id);
            self.check_receiver_mut_exclusivity(base, args, call_span);
            if let Some(root) = self.place_root_local(base) {
                self.invalidate_place_views(root, base, None, call_span);
            }
        } else if sig.params.first().is_some_and(|p| p.1 == ParamMode::Take) {
            if self.non_copy_index_ids.contains(&base.id) && !resolved.is_copy(self.hir) {
                self.diagnostics.push(
                    Diagnostic::error("cannot copy non-Copy element out of collection")
                        .with_code("E0401")
                        .with_primary(base.span, "cannot pass non-Copy element by `take`"),
                );
            }
            self.mark_moved_if_non_copy(base, resolved);
        }
        self.require_capabilities(&sig.needs, call_span);
        let sig = subst_trait_self_sig(&sig, trait_id, resolved);
        let g_vars: Vec<Ty> = (0..sig.num_generics)
            .map(|i| {
                type_args
                    .get(i)
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
            })
            .collect();
        self.check_call_against_sig(method, &sig, &g_vars, args, true, Some(base), call_span);
        self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
        self.call_trait_ids.insert(call_id, trait_id);
        if !g_vars.is_empty() {
            self.generic_call(call_id, mid, call_span, g_vars.clone());
        }
        let ret = subst_ty(&sig.ret, &g_vars);
        self.reject_t10_in_restricted_fn(&ret, call_span);
        ret
    }
}
