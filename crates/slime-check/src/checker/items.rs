use super::*;


impl Checker<'_> {
    pub(crate) fn collect_fn_signature(&mut self, def_id: DefId, f: &HirFn) -> bool {
        // Generic helpers specialize at Slime call sites. A host importing a
        // symbol has no type arguments to supply, even for a phantom parameter.
        if f.attrs.export.is_some() {
            if let Some(param) = f.generics.first() {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot export generic function `{}` with a single ABI signature",
                        f.name
                    ))
                    .with_code("E0611")
                    .with_primary(param.span, "generic parameter on an exported function")
                    .with_help("move `@export` to a non-generic wrapper that calls this function with concrete types"),
                );
            }
        }
        let mut has_default = false;
        let mut params = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let ty = if let Some(t) = &p.ty {
                self.lower_hir_type(t)
            } else if p.is_self {
                if let Some(o) = f.owner {
                    self_type_for_def(self.hir, o)
                } else if let Some(imp) = self
                    .hir
                    .impls
                    .iter()
                    .find(|imp| imp.methods.contains(&f.def_id))
                {
                    resolve_hir_type(self.hir, &imp.target)
                } else if let Some(tid) = f.trait_id {
                    self_type_for_def(self.hir, tid)
                } else {
                    Ty::Error
                }
            } else {
                Ty::Error
            };
            if matches!(&ty, Ty::Range(elem) if !matches!(elem.as_ref(), Ty::Int(_) | Ty::TypeParam(..))) {
                self.diagnostics.push(Diagnostic::error("Range requires an integer element type")
                    .with_code("E0304").with_primary(p.span, "expected Range of integers"));
            }
            if let Ty::ColumnsView { elem, fields } = &ty {
                self.validate_columns_view_fields(elem, fields, p.span);
            }
            if p.default.is_some() {
                has_default = true;
            }
            self.local_types.insert(p.local, ty.clone());
            params.push((
                p.name.clone(),
                p.mode,
                ty,
                p.default.is_some(),
                p.refinement.clone(),
            ));
        }
        let ret = if f.opaque_ret_bounds.is_some() {
            self.tctx.fresh(InferKind::General)
        } else {
            f.ret
                .as_ref()
                .map(|t| self.lower_hir_type(t))
                .unwrap_or(Ty::Unit)
        };
        let generic_bounds = self.resolve_generic_bounds(f);
        let mut loan_diags = Vec::new();
        let return_loans = views::resolve_return_loans(self.hir, f, &ret, &mut loan_diags, true);
        for d in loan_diags {
            self.diagnostics.push(d);
        }
        self.fn_sigs.insert(
            def_id,
            std::sync::Arc::new(FnSigInfo {
                has_receiver: f.params.first().is_some_and(|p| p.is_self),
                params,
                ret,
                return_loans,
                needs: f.needs.clone(),
                num_generics: f.generics.len(),
                impl_generics_count: f.impl_generics_count,
                generic_bounds,
            }),
        );
        has_default
    }

    pub(crate) fn collect_signatures(&mut self) -> bool {
        let mut has_defaults = false;
        for (&def_id, f) in &self.hir.fns {
            if self.collect_fn_signature(def_id, f) {
                has_defaults = true;
            }
        }
        for (&def_id, c) in &self.hir.consts {
            self.const_types.insert(def_id, self.lower_hir_type(&c.ty));
        }
        has_defaults
    }

    fn once_storage_rejection(
        hir: &HirModule,
        ty: &Ty,
        visited: &mut Vec<(DefId, Vec<Ty>)>,
        depth: usize,
    ) -> Option<&'static str> {
        if depth > 64 {
            return Some("a recursively nested type");
        }
        let next = depth + 1;
        match ty {
            Ty::Unit | Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) | Ty::String
            | Ty::Decimal | Ty::BigInt | Ty::IoError | Ty::DbError | Ty::FmtError
            | Ty::CheckError | Ty::CapacityError | Ty::HistoryError | Ty::TapeError
            | Ty::TableStats | Ty::FsMeta | Ty::SockAddr | Ty::ConstVal(_)
            | Ty::Vec(..) | Ty::Mat(_) | Ty::Error | Ty::Never => None,
            Ty::Wrapping(t) | Ty::Saturating(t) | Ty::Option(t) | Ty::VecList(t)
            | Ty::Set(t) | Ty::Array(t, _) | Ty::Box(t) | Ty::Shared(t) | Ty::Weak(t)
            | Ty::Owned(t) => Self::once_storage_rejection(hir, t, visited, next),
            Ty::Result(a, b) | Ty::Map(a, b) => Self::once_storage_rejection(hir, a, visited, next)
                .or_else(|| Self::once_storage_rejection(hir, b, visited, next)),
            Ty::Tuple(ts) => ts.iter().find_map(|t| Self::once_storage_rejection(hir, t, visited, next)),
            Ty::Named(did, args) => {
                if let Some(r) = args.iter().find_map(|a| Self::once_storage_rejection(hir, a, visited, next)) {
                    return Some(r);
                }
                if visited.iter().any(|(d, a)| d == did && a == args) {
                    return None;
                }
                visited.push((*did, args.clone()));
                if let Some(s) = hir.structs.get(did) {
                    if s.attrs.is_linear {
                        return Some("a `@linear` resource");
                    }
                    for f in &s.fields {
                        let fty = crate::ty::subst_ty(&resolve_hir_type(hir, &f.ty), args);
                        if let Some(r) = Self::once_storage_rejection(hir, &fty, visited, next) {
                            return Some(r);
                        }
                    }
                } else if let Some(e) = hir.enums.get(did) {
                    if e.attrs.is_linear {
                        return Some("a `@linear` resource");
                    }
                    for v in &e.variants {
                        match &v.kind {
                            slime_hir::HirVariantKind::Unit => {}
                            slime_hir::HirVariantKind::Tuple(ts) => {
                                for t in ts {
                                    let pty = crate::ty::subst_ty(&resolve_hir_type(hir, t), args);
                                    if let Some(r) = Self::once_storage_rejection(hir, &pty, visited, next) {
                                        return Some(r);
                                    }
                                }
                            }
                            slime_hir::HirVariantKind::Struct(fs) => {
                                for f in fs {
                                    let pty = crate::ty::subst_ty(&resolve_hir_type(hir, &f.ty), args);
                                    if let Some(r) = Self::once_storage_rejection(hir, &pty, visited, next) {
                                        return Some(r);
                                    }
                                }
                            }
                        }
                    }
                }
                None
            }
            Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::StrSpan
            | Ty::ByteSpan | Ty::StrSpan64 | Ty::ColumnsView { .. } | Ty::Iter(_) => {
                Some("a borrowed view or slice")
            }
            Ty::Ptr(_) | Ty::MutPtr(_) => Some("a raw pointer"),
            Ty::Secret(_) => Some("a `Secret<T>` value"),
            Ty::DynTrait(_) | Ty::BoxDyn(_) => Some("a trait object"),
            Ty::Closure { .. } | Ty::Fn { .. } => Some("a closure or function value"),
            Ty::TypeParam(..) | Ty::Infer(_) | Ty::ComptimeProj | Ty::TypeRef(_) => {
                Some("a non-concrete type")
            }
            Ty::OnceLock(t) => {
                if let Some(r) = Self::once_storage_rejection(hir, t, visited, next) {
                    return Some(r);
                }
                let mut tv = HashSet::new();
                if t12::transfer_error(hir, t, t12::Boundary::Transfer, &mut tv, &mut |_, _| {}).is_some()
                    || t12::transfer_error(hir, t, t12::Boundary::Scoped, &mut tv, &mut |_, _| {}).is_some()
                {
                    return Some("a non-Send/Sync `OnceLock` payload");
                }
                None
            }
            Ty::AtomicU64 | Ty::AtomicBool | Ty::Chan(_) | Ty::Lock(_) => {
                Some("a concurrency primitive")
            }
            _ => Some("a non-static handle or resource"),
        }
    }

    pub(crate) fn check_all_items(&mut self, reused: &HashSet<DefId>) {
        // Keep HIR access independent of mutable checker state. A full
        // recheck must inspect every body, but need not clone their syntax.
        let hir = self.hir;
        cleanup::validate_drop_impls(hir, &mut self.diagnostics);
        targets::check_module_targets(self);
        self.shader_only = gpu_resources::validate(self.hir, &mut self.diagnostics);
        if !self.hir.consts.is_empty() {
            let consts: Vec<_> = self.hir.consts.values().cloned().collect();
            for c in &consts {
                let prev_when = std::mem::replace(
                    &mut self.active_when_cond,
                    hir.def(c.def_id)
                        .and_then(|d| d.attrs.when_cond.clone())
                        .unwrap_or(slime_syntax::targets::TargetCond::Bool(true)),
                );
                let expected = self.const_types.get(&c.def_id).cloned().unwrap_or(Ty::Error);
                if c.is_once {
                    if c.value.is_none() {
                        self.diagnostics.push(
                            Diagnostic::error(format!("`@once const {}` requires an initializer", c.name))
                                .with_code("E0321")
                                .with_primary(c.span, "provide an initializer expression"),
                        );
                    }
                    let mut seen = Vec::new();
                    if let Some(reason) = Self::once_storage_rejection(hir, &expected, &mut seen, 0) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@once const {}` cannot store {reason}",
                                c.name
                            ))
                            .with_code("E0330")
                            .with_primary(c.ty.span, "type is not allowed in `@once` storage"),
                        );
                    }
                }
                if let Some(ref val) = c.value {
                    let prev_caps = std::mem::take(&mut self.active_caps);
                    let prev_ret = self.cur_ret_ty.take();
                    let got = self.check_expr(val, Some(&expected));
                    if !self.tctx.unify_coerce(&got, &expected) {
                        self.type_mismatch(val.span, &expected, &got);
                    }
                    self.cur_ret_ty = prev_ret;
                    self.active_caps = prev_caps;
                }
                self.active_when_cond = prev_when;
            }
        }

        self.check_function_value_bounds();
        let mut fn_ids: Vec<DefId> = self.hir.fns.keys().copied().collect();
        fn_ids.sort();
        for def_id in fn_ids {
            if reused.contains(&def_id) {
                continue;
            }
            if let Some(f) = hir.fns.get(&def_id) {
                if self.hir.def(def_id).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                    self.check_extern_def(def_id, f.span);
                    self.check_native_memory_signature(f);
                    continue;
                }
                let prev_when = std::mem::replace(
                    &mut self.active_when_cond,
                    f.attrs
                        .when_cond
                        .clone()
                        .unwrap_or(slime_syntax::targets::TargetCond::Bool(true)),
                );
                self.check_fn(f);
                self.active_when_cond = prev_when;
            }
        }

        for t in &self.hir.tests {
            if reused.contains(&t.def_id) {
                continue;
            }
            let prev_when = std::mem::replace(
                &mut self.active_when_cond,
                t.when_cond
                    .clone()
                    .unwrap_or(slime_syntax::targets::TargetCond::Bool(true)),
            );
            self.check_test_item(t);
            self.active_when_cond = prev_when;
        }
    }

    // HIR ranges include untyped nodes such as blocks, statements and
    // argument wrappers. Reserve conservatively to avoid repeatedly moving
    // the type table while checking a large body.
    pub(crate) fn reserve_body_types(&mut self, nodes: &std::ops::Range<u32>) {
        self.expr_types.reserve(nodes.len() / 2);
    }

    pub(crate) fn check_test_item(&mut self, t: &slime_hir::HirTest) {
        self.reserve_body_types(&t.node_ids);
        self.in_test = true;
        self.in_entry_point = true;
        self.current_fn_id = None;
        self.transfer_owner = Some((t.def_id, t.node_ids.start, t.span.start));
        self.current_test_callees.clear();
        self.in_scope_locals.clear();
        self.cur_ret_ty = None;
        self.current_fn_params.clear();
        self.active_type_param_bounds.clear();
        self.active_caps = t.needs.iter().cloned().collect();
        self.active_caps.insert("Console".to_owned());
        self.check_entry_point_caps(&t.needs, t.span);
        if t.replay.is_some() && self.hir.capabilities.contains_key("Clock") {
            self.diagnostics.push(
                Diagnostic::error("a replay fixture requires the built-in Clock capability")
                    .with_code("E0315")
                    .with_primary(t.span, "Clock is declared by this module"),
            );
        }
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
        self.sum_bindings.clear();
        self.opaque_locals.clear();
        for p in &t.params {
            let ty = self.lower_hir_type(&p.ty);
            let mut visited = HashSet::new();
            let _ = self.check_forall_param_ty(&ty, p.span, &mut visited);
            self.local_types.insert(p.local, ty);
            self.push_scope_local(p.local);
        }
        let _ = self.check_block(&t.body, None);
        self.check_function_value_bounds();
        if !self.closure_captures.is_empty() {
            self.check_closure_var_exclusivity(&t.body);
        }
        {
            let mut loan_diags = Vec::new();
            views::check_caller_loans(
                &self.tctx,
                self.hir,
                &[],
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_trait_ids,
                &self.mut_access_exprs,
                &self.move_access_exprs,
                &self.borrowed_views,
                &self.closure_captures,
                &t.body,
                &mut loan_diags,
            );
            for d in loan_diags {
                self.diagnostics.push(d);
            }
        }
        if self.module_has_linear {
            linear::check_test(
                self.hir,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_type_args,
                &self.tctx,
                self.pointer_width,
                t,
                &mut self.diagnostics,
            );
        }
        if !self.cleanup_index.is_empty() {
            let idx = self.cleanup_index.clone();
            cleanup::check_body_drop_rules(self, &idx, &t.body, &[], false);
        }
        let test_callees = std::mem::take(&mut self.current_test_callees);
        if !test_callees.is_empty() {
            self.test_roots.push((t.name.clone(), test_callees));
        }
        self.in_test = false;
        self.in_entry_point = false;
        self.in_scope_locals.clear();
        self.active_caps.clear();
        self.saw_yield = false;
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
        self.sum_bindings.clear();
    }

    pub(crate) fn check_fn(&mut self, f: &HirFn) {
        let Some(ref body) = f.body else {
            return;
        };
        self.reserve_body_types(&f.node_ids);
        let sig = self.fn_sigs.get(&f.def_id).cloned();
        let ret_ty = sig.as_ref().map(|s| s.ret.clone()).unwrap_or(Ty::Unit);

        if f.attrs.is_step {
            for cap in &f.needs {
                if matches!(cap.as_str(), "Gpu" | "Window" | "Fs" | "Net" | "Audio") {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`@step` function `{}` cannot require capability `{cap}`",
                            f.name
                        ))
                        .with_code("E0315")
                        .with_primary(f.span, "presentation/IO capabilities are forbidden in `@step`")
                        .with_help("move rendering, window, audio, and file I/O outside `@step`"),
                    );
                }
            }
        }

        for p in &f.params {
            if let Some(ref pred) = p.refinement {
                let pty = self.local_types.get(&p.local).cloned().unwrap_or(Ty::Error);
                self.check_refinement_pred(pred, &pty);
            }
        }

        self.cur_ret_ty = Some(ret_ty.clone());
        self.current_fn_params = f.params.iter().map(|p| p.local).collect();
        self.active_type_param_bounds.clear();
        self.active_const_params.clear();
        if let Some(ref s) = sig {
            for (gp, bounds) in f.generics.iter().zip(s.generic_bounds.iter()) {
                self.active_type_param_bounds
                    .insert(gp.index, bounds.iter().map(|b| (b.id, b.name.clone(), b.span)).collect());
                if gp.is_const {
                    self.active_const_params.insert(gp.index);
                }
            }
        }
        self.in_test = false;
        self.in_entry_point = f.name == "main" && f.owner.is_none() && f.trait_id.is_none();
        if self.in_entry_point && f.attrs.gpu_stage.is_none() && !f.params.is_empty() {
            let valid_c_main = sig.as_ref().is_some_and(|s| {
                s.params.len() == 2
                    && s.params[0].2 == Ty::Int(IntTy::I32)
                    && s.params[1].2 == Ty::Int(IntTy::Usize)
                    && s.ret == Ty::Int(IntTy::I32)
            });
            if !valid_c_main {
                self.diagnostics.push(
                    Diagnostic::error("invalid `main` signature")
                        .with_code("E0301")
                        .with_primary(
                            f.span,
                            "expected `fn main()`, `fn main() -> T`, or `fn main(argc: i32, argv: usize) -> i32`",
                        )
                        .with_help(
                            "add `-> i32` and return an exit code (e.g. `0`), or remove the parameters",
                        ),
                );
            }
        }
        self.current_fn_id = Some(f.def_id);
        self.transfer_owner = Some((f.def_id, f.node_ids.start, f.span.start));
        self.in_scope_locals.clear();
        for p in &f.params {
            self.push_scope_local(p.local);
        }
        self.in_step = f.attrs.is_step;
        self.current_gpu_stage = f.attrs.gpu_stage;
        self.cur_is_no_alloc = f.attrs.is_no_alloc;
        self.cur_fn_has_on_cancel = f.attrs.is_on_cancel;
        for p in &f.params {
            if let Some(pty) = p.ty.as_ref() {
                let lowered = self.lower_hir_type(pty);
                self.reject_t10_in_restricted_fn(&lowered, p.span);
                self.check_ptr_ty_trusted(&lowered, p.span);
            }
        }
        if let Some(rty) = f.ret.as_ref() {
            let lowered = self.lower_hir_type(rty);
            self.reject_t10_in_restricted_fn(&lowered, rty.span);
            self.check_ptr_ty_trusted(&lowered, rty.span);
        }
        self.active_caps = f.needs.iter().cloned().collect();
        let is_boundary = f.vis.is_pub() || f.attrs.export.is_some() || self.in_entry_point || self.in_step || self.current_gpu_stage.is_some();
        if !is_boundary {
            if let Some(inf) = self.inferred_caps.get(&f.def_id) {
                self.active_caps.extend(inf.iter().cloned());
            }
        }
        if self.in_entry_point {
            self.check_entry_point_caps(&f.needs, f.span);
        }
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
        self.sum_bindings.clear();
        self.opaque_locals.clear();

        let saved_moved = self.moved_locals.clone();
        let saved_views = self.borrowed_views.clone();
        for (idx, p) in f.params.iter().enumerate() {
            if let Some(default) = &p.default {
                let mut free = Vec::new();
                collect_expr_free_locals(default, &HashSet::new(), &mut free);
                for (lid, def_span) in free {
                    if f.params[idx..].iter().any(|later| later.local == lid) {
                        let name = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "default argument for `{}` cannot reference `{name}` before it is evaluated",
                                p.name
                            ))
                            .with_code("E0301")
                            .with_primary(def_span, "parameter is not yet available in this default"),
                        );
                    }
                }
                let ty = self.local_types.get(&p.local).cloned().unwrap_or(Ty::Error);
                let actual = self.check_expr(default, Some(&ty));
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(lid),
                } = &default.kind
                {
                    if segments.len() == 1
                        && f.params[..idx].iter().any(|prev| prev.local == *lid)
                        && !matches!(self.tctx.resolve(&ty), Ty::Slice(_) | Ty::Str)
                        && !self.copy_proven(&self.tctx.zonk(&actual, true))
                    {
                        let name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "default argument for `{}` cannot move earlier parameter `{name}`",
                                p.name
                            ))
                            .with_code("E0407")
                            .with_primary(default.span, "cannot move earlier non-Copy parameter in default"),
                        );
                    }
                }
                for prev in &f.params[..idx] {
                    if !saved_moved.contains_key(&prev.local) {
                        if let Some(&moved_at) = self.moved_locals.get(&prev.local) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "default argument for `{}` cannot move earlier parameter `{}`",
                                    p.name, prev.name
                                ))
                                .with_code("E0407")
                                .with_primary(moved_at, "parameter moved inside default expression"),
                            );
                        }
                    }
                }
                if !self.tctx.unify_coerce(&actual, &ty) {
                    self.type_mismatch(default.span, &ty, &actual);
                }
            }
        }
        self.moved_locals = saved_moved;
        self.borrowed_views = saved_views;
        self.saw_yield = false;
        let body_ty = self.check_block(body, Some(&ret_ty));
        let is_gen_unit = self.saw_yield
            && matches!(self.tctx.resolve(&ret_ty), Ty::Iter(_))
            && matches!(self.tctx.resolve(&body_ty), Ty::Unit);
        if self.saw_yield && !f.generics.is_empty() {
            self.diagnostics.push(
                Diagnostic::error("generic `yield` generator functions (proposed) are not yet supported")
                    .with_code("E0510")
                    .with_primary(f.span, "remove generic parameters from `yield` generator"),
            );
        }
        if ret_ty != Ty::Unit
            && !is_gen_unit
            && !self.can_coerce_t10(&body_ty, &ret_ty)
            && !self.tctx.unify_coerce(&body_ty, &ret_ty)
        {
            let tail_span = body.tail.as_ref().map(|t| t.span).unwrap_or(body.span);
            self.type_mismatch(tail_span, &ret_ty, &body_ty);
        }
        if let Some(bounds) = &f.opaque_ret_bounds {
            let concrete_ret = self.tctx.zonk(&ret_ty, true);
            if !matches!(concrete_ret, Ty::Error | Ty::Never | Ty::Infer(_)) {
                self.opaque_returns.insert(f.def_id, concrete_ret.clone());
                for (tid_opt, bname, bspan) in bounds {
                    if !crate::checker::traits::coherence::type_satisfies_bound(
                        self.hir,
                        &concrete_ret,
                        *tid_opt,
                        bname,
                        &self.active_type_param_bounds,
                    ) {
                        let ret_disp = concrete_ret.display(self.hir);
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "opaque return type `{ret_disp}` does not satisfy trait bound `{bname}`"
                            ))
                            .with_code("E0318")
                            .with_primary(*bspan, format!("`{ret_disp}` does not implement `{bname}`"))
                            .with_help(format!("implement `impl {bname} for {ret_disp} {{ ... }}`")),
                        );
                    }
                }
            }
        }
        self.check_function_value_bounds();
        if let Some(ref tail) = body.tail {
            self.record_move(tail, &ret_ty);
            self.check_escaping_return(tail, &body_ty);
        }
        if !self.closure_captures.is_empty() {
            self.check_closure_var_exclusivity(body);
        }
        {
            let mut loan_diags = Vec::new();
            views::check_caller_loans(
                &self.tctx,
                self.hir,
                &f.params,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_trait_ids,
                &self.mut_access_exprs,
                &self.move_access_exprs,
                &self.borrowed_views,
                &self.closure_captures,
                body,
                &mut loan_diags,
            );
            for d in loan_diags {
                self.diagnostics.push(d);
            }
        }
        if f.attrs.is_lanes {
            let is_lane_ty = |t: &Ty| {
                matches!(
                    t,
                    Ty::Bool
                        | Ty::Int(
                            IntTy::I8
                                | IntTy::U8
                                | IntTy::I16
                                | IntTy::U16
                                | IntTy::I32
                                | IntTy::U32
                                | IntTy::I64
                                | IntTy::U64
                        )
                        | Ty::Float(FloatTy::F32 | FloatTy::F64)
                        | Ty::Error
                )
            };
            for p in &f.params {
                if let Some(pty) = self.local_types.get(&p.local) {
                    let resolved = self.tctx.zonk(pty, true);
                    if !is_lane_ty(&resolved) {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "`@lanes` parameter must resolve to a scalar primitive type",
                            )
                            .with_code("E0216")
                            .with_primary(p.span, format!("found `{resolved:?}`")),
                        );
                    }
                }
            }
            if let Some(ret) = self.cur_ret_ty.as_ref() {
                let resolved = self.tctx.zonk(ret, true);
                if !is_lane_ty(&resolved) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "`@lanes` return type must resolve to a scalar primitive type",
                        )
                        .with_code("E0216")
                        .with_primary(f.span, format!("found `{resolved:?}`")),
                    );
                }
            }
            if let Some(caps) = self.inferred_caps.get(&f.def_id).filter(|c| !c.is_empty()) {
                let list = caps.iter().cloned().collect::<Vec<_>>().join(", ");
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`@lanes` function `{}` must be pure (uses {list})",
                        f.name
                    ))
                    .with_code("E0216")
                    .with_primary(f.span, "remove capability effects from `@lanes` function"),
                );
            }
        }

        if self.module_has_linear {
            linear::check_fn(
                self.hir,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_type_args,
                &self.tctx,
                self.pointer_width,
                f,
                &mut self.diagnostics,
            );
        }

        if !self.cleanup_index.is_empty() {
            let idx = self.cleanup_index.clone();
            let extra: Vec<_> = f
                .params
                .iter()
                .filter(|p| p.mode == ParamMode::Take)
                .map(|p| (p.local, p.span))
                .collect();
            cleanup::check_body_drop_rules(self, &idx, body, &extra, true);
        }

        self.cur_ret_ty = None;
        self.current_fn_params.clear();
        self.active_type_param_bounds.clear();
        self.in_entry_point = false;
        self.current_fn_id = None;
        self.in_scope_locals.clear();
        self.in_step = false;
        self.current_gpu_stage = None;
        self.cur_is_no_alloc = false;
        self.active_caps.clear();
        self.saw_yield = false;
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
        self.sum_bindings.clear();
    }

    pub(crate) fn check_block(&mut self, block: &HirBlock, expected: Option<&Ty>) -> Ty {
        let saved_scope = self.in_scope_locals.len();
        for stmt in &block.stmts {
            self.check_stmt(stmt);
        }
        let ty = if let Some(ref tail) = block.tail {
            let ty = self.check_expr(tail, expected);
            // A unit block drops its tail even without a terminating semicolon.
            if matches!(expected, Some(Ty::Unit)) {
                self.warn_discarded_send(tail);
            }
            ty
        } else if matches!(block.stmts.last().map(|s| &s.kind), Some(HirStmtKind::Expr { expr, .. })
            if self.expr_types.get(&expr.id) == Some(&Ty::Never)) {
            Ty::Never
        } else {
            Ty::Unit
        };
        self.in_scope_locals.truncate(saved_scope);
        ty
    }

    pub(crate) fn check_stmt(&mut self, stmt: &HirStmt) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern, ty, init, is_mut, from_sources, else_branch
            } => {
                if let Some(t) = ty {
                    targets::check_hir_type_guards(self, t);
                }
                let ann_ty = ty.as_ref().map(|t| self.lower_hir_type(t));
                let inspect_pattern = else_branch.is_some()
                    && !matches!(pattern.kind, HirPatternKind::Binding { subpattern: None, .. });
                if inspect_pattern {
                    self.borrowed_place_exprs.insert(init.id);
                }
                let init_ty = self.check_expr(init, ann_ty.as_ref());
                let final_ty = if let Some(ref ann) = ann_ty {
                    if let Some(bounds) = self.opaque_exprs.get(&init.id) {
                        let resolved_ann = self.tctx.resolve(ann);
                        if !matches!(resolved_ann, Ty::Error | Ty::Infer(_)) {
                            let names = bounds
                                .iter()
                                .map(|(_, n, _)| n.as_str())
                                .collect::<Vec<_>>()
                                .join(" + ");
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot assign opaque return type `impl {names}` to concrete type `{}`",
                                    resolved_ann.display(self.hir)
                                ))
                                .with_code("E0301")
                                .with_primary(init.span, "concrete type behind `impl Trait` is hidden from callers"),
                            );
                        }
                    } else if matches!(init.kind, HirExprKind::FormatString { .. })
                        && self.tctx.resolve(ann) == Ty::Str
                    {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "format string produces an owned `String`, not borrowed `str`",
                            )
                            .with_code("E0301")
                            .with_primary(init.span, "expected `str`, found `String`")
                            .with_help("use `String` or `@no_alloc` `fmt_into(mut buf, \"...\")`"),
                        );
                    } else if !self.can_coerce_t10(&init_ty, ann)
                        && !self.tctx.unify_coerce(&init_ty, ann)
                    {
                        self.type_mismatch(init.span, ann, &init_ty);
                    }
                    self.reject_t10_in_restricted_fn(ann, init.span);
                    self.check_ptr_ty_trusted(ann, init.span);
                    self.validate_collection_keys_in_ty(ann, ty.as_ref().map_or(init.span, |t| t.span));
                    ann.clone()
                } else {
                    self.reject_t10_in_restricted_fn(&init_ty, init.span);
                    init_ty
                };
                // A local `mut [T]` range borrows the backing elements directly.
                // Keep the loan on the initializer, and type the binding like
                // the mutable slice produced by as_mut_slice().
                let final_ty = match (&init.kind, final_ty) {
                    (HirExprKind::Index { base, index }, Ty::MutView(inner))
                        if matches!(index.kind, HirExprKind::Range { .. }) && matches!(*inner, Ty::Slice(_)) =>
                    {
                        if !*is_mut {
                            self.diagnostics.push(Diagnostic::error("exclusive slice requires a mutable binding")
                                .with_code("E0405").with_primary(pattern.span, "use `let mut` for an exclusive range"));
                        }
                        if let Some(root) = self.place_root_local(base).filter(|id|
                            !self.is_shared_view(base) && self.hir.local(*id).is_some_and(|l| l.is_mut)
                            && !matches!(self.local_types.get(id), Some(Ty::View(_)))
                        ) {
                            self.mut_access_exprs.insert(base.id);
                            self.invalidate_place_views(root, base, None, init.span);
                        } else {
                            self.diagnostics.push(Diagnostic::error("exclusive range requires mutable backing storage")
                                .with_code("E0405").with_primary(base.span, "cannot borrow this buffer mutably"));
                        }
                        self.expr_types.insert(init.id, Ty::MutView(inner.clone()));
                        *inner
                    }
                    (_, ty) => ty,
                };
                if matches!(
                    self.tctx.resolve(&final_ty),
                    Ty::ComptimeField | Ty::ComptimeVariant
                ) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "comptime reflection descriptor cannot be bound or escape its `comptime for` loop",
                        )
                        .with_code("E0313")
                        .with_primary(init.span, "project a property (`.name`, `.ty`, `.index`) or field (`val.(f)`) instead"),
                    );
                }
                if let Some(fallback) = else_branch {
                    // The initializer ran on both paths. Outside a loop a
                    // diverging mismatch cannot carry moves past the let.
                    // In loops break/continue can still carry them to an
                    // exit or the next iteration, as in a one-armed if.
                    let success_moves = self.loops.is_empty().then(|| self.moved_locals.clone());
                    let outer = std::mem::replace(&mut self.conditional_writes, true);
                    let result = self.check_block(fallback, None);
                    self.conditional_writes = outer;
                    if self.tctx.resolve(&result) == Ty::Never {
                        if let Some(moves) = success_moves {
                            self.moved_locals = moves;
                        }
                    } else {
                        self.diagnostics.push(Diagnostic::error("the else block must exit on pattern mismatch")
                            .with_code("E0314").with_primary(fallback.span, "bindings would be uninitialized")
                            .with_help("return, break, continue, or use match to produce a value"));
                    }
                }
                // Moving a non-Copy local into a new `let` binding marks the source moved.
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(src_id),
                } = &init.kind
                {
                    if segments.len() == 1
                        && !matches!(final_ty, Ty::Slice(_) | Ty::Str | Ty::Fn { .. })
                        && !self.copy_proven(&self.tctx.zonk(&final_ty, true)) {
                        self.record_move(init, &final_ty);
                        self.moved_locals.insert(*src_id, init.span);
                    }
                } else if !inspect_pattern || !self.non_copy_index_ids.contains(&init.id) {
                    self.record_move(init, &final_ty);
                }
                self.bind_pattern(pattern, &final_ty);
                if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
                    if let Some(bounds) = self.opaque_exprs.get(&init.id).cloned() {
                        self.opaque_locals.insert(*local, bounds);
                    }
                }
                if else_branch.is_none()
                    && !matches!(pattern.kind, HirPatternKind::Binding { subpattern: None, .. } | HirPatternKind::Wildcard)
                    && !crate::exhaust::is_irrefutable(self.hir, &self.tctx.zonk(&final_ty, true),
                        pattern, self.pointer_width, &|t| self.lower_hir_type(t))
                {
                    self.invalid_pattern(pattern.span, "refutable binding requires if let, let else or match");
                }
                if matches!(self.tctx.resolve(&final_ty), Ty::Slice(_))
                    && !exclusive_slice_init(self.hir, &self.expr_types, init) {
                    collect_pat_locals(pattern, &mut self.shared_slices);
                }
                // Track borrowed slice/view bindings back to their owner for refill/escape safety
                // (empty owners list marks proven static UTF-8 literals so `let s = text(); s` can return).
                let resolved_final = self.tctx.resolve(&final_ty);
                let bad_dyn_collection = match &resolved_final {
                    Ty::VecList(e) | Ty::Set(e) | Ty::Table(e) | Ty::Columns(e) => {
                        t10::contains_dyn_trait(self.hir, e)
                    }
                    Ty::Map(k, v) => {
                        t10::contains_dyn_trait(self.hir, k) || t10::contains_dyn_trait(self.hir, v)
                    }
                    _ => false,
                };
                if bad_dyn_collection {
                    self.diagnostics.push(
                        Diagnostic::error("borrowed `dyn Trait` cannot be stored in an owned collection")
                            .with_code("E0401")
                            .with_primary(pattern.span, "use `Box<dyn Trait>` for owned collections"),
                    );
                }
                let view_ty = self.tctx.zonk(&resolved_final, false);
                if views::contains_return_view_in(self.hir, &view_ty) {
                    let owners = match &pattern.kind {
                        HirPatternKind::Binding { local, .. } => self.binding_sources(*local, init),
                        _ => self.view_sources(init),
                    };
                    if !owners.is_empty() || self.is_static_view_expr(init) {
                        let col_fields = self.expr_projected_fields(init);
                        self.record_borrowed_view_pattern(pattern, &owners, col_fields.as_deref());
                        let can_snapshot = resolved_final == Ty::Str && !self.cur_is_no_alloc
                            && !is_mut && ty.is_none() && from_sources.is_empty() && else_branch.is_none();
                        if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
                            if let Some(view) = self.borrowed_views.get_mut(local) {
                                view.string_init = can_snapshot.then_some(init.span);
                            }
                        }
                    }
                    let alias_places = self.view_alias_places(init);
                    if !alias_places.is_empty() {
                        self.record_pattern_view_aliases(pattern, &alias_places, false);
                    }
                }
                if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
                    if matches!(view_ty, Ty::Named(..) | Ty::Array(..)) {
                        self.bind_view_fields(*local, &view_ty, init);
                    }
                    if self.view_loops.active && self.borrowed_views.contains_key(local) {
                        self.view_loops.record(*local, &[], init, &self.local_types);
                    }
                }
                self.record_escaping_closure_let(pattern, init);
                self.record_closure_captures_let(pattern, init);
                if self.temp_row_view_ids.contains(&init.id) {
                    // Edition 0.4 row borrows are expression-scoped. Edition
                    // 0.5 can retain them when a local owner can be tracked.
                    let edition = self.hir.source_editions.get(&init.span.file).copied().unwrap_or(self.edition);
                    let backed_by_local = edition == Edition::V05 && !is_mut && !self.view_sources(init).is_empty();
                    if !backed_by_local {
                        self.diagnostics.push(
                            Diagnostic::error("borrowed view of non-Copy Vec element cannot outlive the expression")
                                .with_code("E0409")
                                .with_primary(init.span, "view derived from temporary row borrow")
                                .with_help("use `v[i].field.as_str()` inline (e.g. in `==`, `println`, or a function call)"),
                        );
                    }
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                if let Some(root) = self.place_root_local(target) {
                    let root_ty = self
                        .local_types
                        .get(&root)
                        .map(|t| self.tctx.resolve(t));
                    let is_through_view = !self.is_bare_local(target);
                    if let Some(info) = self.hir.local(root) {
                        if is_through_view && matches!(root_ty, Some(Ty::View(_))) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot write through read-only view `{}`",
                                    info.name
                                ))
                                .with_code("E0405")
                                .with_primary(target.span, "read-only `view` cannot be mutated")
                                .with_help(format!("use `mut {}` instead of `view`", info.name)),
                            );
                        } else if match &target.kind {
                            HirExprKind::Field { base, .. } if *op == AssignOp::Assign => self.is_shared_view(base),
                            _ => (is_through_view || *op != AssignOp::Assign) && self.is_shared_view(target),
                        } {
                            self.diagnostics.push(Diagnostic::error("cannot write through a shared slice")
                                .with_code("E0405").with_primary(target.span, "read-only view")
                                .with_help("use split_at_mut to obtain disjoint mutable views"));
                        } else if !info.is_mut
                            && !matches!(root_ty, Some(Ty::MutView(_)))
                        {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot mutate immutable binding `{}`",
                                    info.name
                                ))
                                .with_code("E0405")
                                .with_primary(target.span, "binding was not declared `mut`")
                                .with_help(format!("declare `let mut {}` or `mut {}: ...`", info.name, info.name)),
                            );
                        }
                    }
                    // Direct reassignment restores a previously moved local.
                    if *op == AssignOp::Assign && self.is_bare_local(target) {
                        self.moved_locals.remove(&root);
                    }
                    // Replacing a shared header leaves its backing storage intact.
                    if is_through_view || !self.is_shared_binding(root) {
                        self.invalidate_place_views(root, target, None, target.span);
                    } else {
                        self.check_captured_write(&PlacePath::local(root), target.span);
                    }
                }
                self.borrowed_place_exprs.insert(target.id);
                self.mut_access_exprs.insert(target.id);
                // Assigning to a view slot does not read its old view. The RHS
                // still sees the old loan, including any invalidation.
                let rebind = self.place_root_local(target).filter(|id| {
                    *op == AssignOp::Assign
                        && self.is_bare_local(target)
                        && (self.is_shared_binding(*id)
                            || self.local_types.get(id).is_some_and(|t| {
                                let resolved = self.tctx.resolve(t);
                                views::contains_return_view_in(self.hir, &resolved)
                            }))
                });
                let projected = if *op == AssignOp::Assign {
                    view_fields::field_path(target).filter(|(id, path)| {
                        self.borrowed_views.get(id).is_some_and(|v| v.fields.iter().any(|f| f.suffix(path).is_some()))
                    })
                } else { None };
                let slot = rebind.or_else(|| projected.as_ref().map(|(id, _)| *id));
                if slot.is_some() {
                    self.view_access = Some(view_fields::Access::Write);
                }
                let raw_t_ty = self.check_expr(target, None);
                // Reject assigning to duplicate swizzle lanes (`p.xx = ...`).
                if let HirExprKind::Field {
                    base,
                    field,
                    field_span,
                } = &target.kind
                {
                    if has_duplicate_chars(field) && is_swizzle_name(field)
                        && self.expr_types.get(&base.id).is_some_and(|ty| matches!(self.tctx.resolve(ty), Ty::Vec(_, _)))
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot assign to swizzle `.{field}` with duplicate components"
                            ))
                            .with_code("E0306")
                            .with_primary(*field_span, "duplicate swizzle lane"),
                        );
                    }
                }
                let t_ty = match self.tctx.resolve(&raw_t_ty) {
                    Ty::MutView(inner) => *inner,
                    other => other,
                };
                let is_shift = matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign);
                let v_ty = self.check_binary_rhs(op_to_bin(*op), &t_ty, value);
                if matches!(t_ty, Ty::Slice(_))
                    && rebind.is_some_and(|id| !self.is_shared_binding(id) && self.borrowed_views.contains_key(&id))
                    && (self.is_shared_view(value)
                        || self.place_root_local(value).is_some_and(|id| self.hir.local(id).is_some_and(|l| !l.is_mut)))
                {
                    self.diagnostics.push(Diagnostic::error("cannot replace an exclusive slice with shared storage")
                        .with_code("E0405").with_primary(value.span, "read-only slice"));
                }
                if *op == AssignOp::Assign {
                    self.record_move(value, &t_ty);
                }
                if is_shift || matches!(op, AssignOp::AddAssign | AssignOp::SubAssign | AssignOp::MulAssign | AssignOp::DivAssign | AssignOp::RemAssign) {
                    let res = self.check_binary_types(op_to_bin(*op), &t_ty, &v_ty, stmt.span);
                    if !self.tctx.unify(&t_ty, &res) {
                        self.type_mismatch(value.span, &t_ty, &v_ty);
                    }
                } else if !self.tctx.unify_coerce(&v_ty, &t_ty) {
                    self.type_mismatch(value.span, &t_ty, &v_ty);
                } else if let Some((id, path)) = projected {
                    self.view_loops.record(id, &path, value, &self.local_types);
                    self.rebind_view_fields(id, &path, value);
                } else if let Some(id) = rebind {
                    if self.temp_row_view_ids.contains(&value.id) {
                        self.diagnostics.push(
                            Diagnostic::error("borrowed view of non-Copy Vec element cannot outlive the expression")
                                .with_code("E0409")
                                .with_primary(value.span, "view derived from temporary row borrow"),
                        );
                    }
                    self.view_loops.record(id, &[], value, &self.local_types);
                    let sources = self.binding_sources(id, value);
                    if !sources.is_empty() || self.is_static_view_expr(value) {
                        let aliases = self.view_alias_places(value);
                        let prior = self.borrowed_views.get(&id).cloned().unwrap_or_default();
                        let mut next = BorrowedViewInfo {
                            sources,
                            view_aliases: aliases,
                            ..BorrowedViewInfo::default()
                        };
                        if !prior.fields.is_empty() {
                            let mut info = prior;
                            for field in &mut info.fields {
                                field.sources = next.sources.clone();
                                field.invalidated_at = None;
                            }
                            info.sources = next.sources.clone();
                            info.view_aliases = next.view_aliases.clone();
                            info.invalidated_at = None;
                            next = info;
                            next.refresh_sources();
                        }
                        let view = self.borrowed_views.entry(id).or_default();
                        self.view_branches.changing(id, view);
                        if self.conditional_writes {
                            loan_flow::Join::join(view, &next);
                        } else {
                            *view = next;
                        }
                    }
                } else if *op == AssignOp::Assign && !self.is_bare_local(target) {
                    self.record_stored_view_into(target, value, stmt.span);
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.check_expr(expr, None);
                self.warn_discarded_send(expr);
            }
            HirStmtKind::Defer { body } | HirStmtKind::ErrDefer { body } => {
                let is_err = matches!(&stmt.kind, HirStmtKind::ErrDefer { .. });
                if is_err && !self.in_test {
                    let ok = matches!(
                        self.cur_ret_ty.as_ref().map(|r| self.tctx.resolve(r)),
                        Some(Ty::Result(..) | Ty::Option(_) | Ty::Error)
                    );
                    if !ok {
                        self.diagnostics.push(
                            Diagnostic::error("`errdefer` requires enclosing function returning `Result` or `Option` (or a `test` block)")
                                .with_code("E0313")
                                .with_primary(stmt.span, "this function cannot exit with an error"),
                        );
                    }
                }
                let saved_moved = self.moved_locals.clone();
                let saved_views = is_err.then(|| self.borrowed_views.clone());
                self.defer_scopes.push(self.loops.len());
                let _ = self.check_expr(body, None);
                let _ = self.defer_scopes.pop();
                let mut partial_diags = Vec::new();
                super::cleanup::check_cleanup_partial_moves(self, body, &mut partial_diags);
                self.diagnostics.extend(partial_diags);
                // Cleanup moves of `@linear` handles run at exit and are verified
                // path-sensitively by `linear.rs`; non-linear moves stay marked moved
                // in both `defer` and `errdefer` to prevent double-move (L05 #332).
                self.moved_locals.retain(|lid, _| {
                    saved_moved.contains_key(lid)
                        || !self.local_types.get(lid).is_some_and(|t| t.is_linear(self.hir))
                });
                if let Some(prev) = saved_views {
                    self.borrowed_views = prev;
                }
                self.warn_discarded_send(body);
            }
            HirStmtKind::WorkgroupVar { local, name: _, ty } => {
                if self.current_gpu_stage != Some(slime_hir::GpuStage::Compute) {
                    self.diagnostics.push(
                        Diagnostic::error("`@workgroup_var` is only legal inside `@gpu(compute)` functions")
                            .with_code("E0331")
                            .with_primary(stmt.span, "expected `@gpu(compute)` entry point"),
                    );
                }
                let lowered = self.lower_hir_type(ty);
                if matches!(
                    self.tctx.resolve(&lowered),
                    Ty::Slice(_) | Ty::Table(_) | Ty::Columns(_) | Ty::GpuResource(_)
                ) {
                    self.diagnostics.push(
                        Diagnostic::error("`@workgroup_var` requires a fixed-size or scalar/vector/struct type")
                            .with_code("E0331")
                            .with_primary(ty.span, "unsized or host type is not allowed in workgroup memory"),
                    );
                }
                self.local_types.insert(*local, lowered);
            }
            HirStmtKind::Item => {}
        }
    }

}
