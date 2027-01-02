//! Call, method, builtin and argument-exclusivity checks.
use super::*;

mod builtins;
mod exclusivity;
mod methods;
mod methods_dispatch;

/// Gradient type of one `grad(...)` parameter, mirroring MIR `TangentMap::value_tangent_type`.
/// A gradient keeps its input's type, with non-differentiable struct fields zeroed. Only a
/// parameter tuple may mix both kinds; its gradient keeps just the differentiable elements.
fn grad_param_tangent_ty(hir: &HirModule, ty: &Ty) -> Result<Option<Ty>, String> {
    let Ty::Tuple(elems) = ty else {
        return Ok(grad_carries_tangent(hir, ty, &mut HashSet::new())?.then(|| ty.clone()));
    };
    let mut tangents = Vec::new();
    for e in elems {
        if grad_carries_tangent(hir, e, &mut HashSet::new())? {
            tangents.push(e.clone());
        }
    }
    Ok(match tangents.len() {
        0 => None,
        1 => tangents.pop(),
        _ => Some(Ty::Tuple(tangents)),
    })
}

/// Whether a value nested inside a `grad(...)` parameter carries a gradient. Every other
/// value must have a zero the gradient can hold in its place.
fn grad_carries_tangent(
    hir: &HirModule,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> Result<bool, String> {
    match ty {
        Ty::Float(FloatTy::F32 | FloatTy::F64) | Ty::Vec(VecElem::F32, 2..=4) | Ty::Mat(4) => Ok(true),
        Ty::Unit
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Vec(VecElem::I32 | VecElem::U32, _) => Ok(false),
        Ty::Wrapping(inner) | Ty::Saturating(inner) => grad_carries_tangent(hir, inner, visiting),
        Ty::Array(elem, _) => grad_carries_tangent(hir, elem, visiting),
        Ty::Tuple(elems) => {
            let mut carrying = 0;
            for e in elems {
                carrying += usize::from(grad_carries_tangent(hir, e, visiting)?);
            }
            if carrying == 0 || carrying == elems.len() {
                Ok(carrying > 0)
            } else {
                Err("a nested tuple inside a `grad(...)` parameter must be entirely differentiable or entirely non-differentiable".into())
            }
        }
        Ty::Named(did, args) => {
            let Some(def) = hir.structs.get(did) else {
                return Err("enum values are not supported by `grad(...)`".into());
            };
            if !visiting.insert(*did) {
                return Err(format!("recursive struct `{}` is not supported by `grad(...)`", def.name));
            }
            let mut any = false;
            for field in &def.fields {
                let fty = subst_ty(&resolve_hir_type(hir, &field.ty), args);
                any |= grad_carries_tangent(hir, &fty, visiting)
                    .map_err(|e| format!("field `{}.{}`: {e}", def.name, field.name))?;
            }
            visiting.remove(did);
            Ok(any)
        }
        _ => Err("parameter type is not supported by `grad(...)`".into()),
    }
}

pub(crate) fn is_builtin_mutating_method(method: &str) -> bool {
    slime_diagnostics::builtins::is_mutating_builtin_method(method)
}


impl Checker<'_> {
    fn check_grad_call(
        &mut self,
        inner_type_args: &[HirType],
        grad_args: &[HirCallArg],
        outer_type_args: &[HirType],
        args: &[HirCallArg],
        grad_span: Span,
        call_span: Span,
    ) -> Ty {
        let check_outer_args = |this: &mut Self| {
            for arg in args {
                let _ = this.check_expr(&arg.value, None);
            }
        };
        if !inner_type_args.is_empty() || !outer_type_args.is_empty() {
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error("`grad(f)(args...)` does not accept explicit type arguments")
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(grad_span, "remove type arguments"),
            );
            return Ty::Error;
        }
        let [target_arg] = grad_args else {
            for arg in grad_args {
                let _ = self.check_expr(&arg.value, None);
            }
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`grad` expects exactly 1 function argument, found {}",
                    grad_args.len()
                ))
                .with_code("E_AD_UNSUPPORTED_OP")
                .with_primary(grad_span, "pass one function to differentiate"),
            );
            return Ty::Error;
        };
        if target_arg.label.is_some() {
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error("`grad` does not accept named arguments")
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(target_arg.span, "remove argument label"),
            );
            return Ty::Error;
        }
        let HirExprKind::Path {
            res: Resolution::Def(target_did),
            segments,
        } = &target_arg.value.kind
        else {
            let _ = self.check_expr(&target_arg.value, None);
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error("`grad(...)` requires a direct function name")
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(target_arg.span, "expected a direct function identifier"),
            );
            return Ty::Error;
        };
        let target_did = *target_did;
        targets::check_def_guard(self, target_did, target_arg.span);
        let Some(hfn) = self.hir.fns.get(&target_did) else {
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error("`grad(...)` target is not a Slime function")
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(target_arg.span, "expected a function defined with `fn`"),
            );
            return Ty::Error;
        };
        let Some(sig) = self.fn_sigs.get(&target_did).cloned() else {
            check_outer_args(self);
            return Ty::Error;
        };
        let bad_reason = if hfn.body.is_none() {
            Some("cannot differentiate a function without a body")
        } else if hfn.attrs.gpu_stage.is_some() || hfn.attrs.is_cpu_gpu {
            Some("cannot differentiate a `@gpu` or `@cpu_gpu` function via `grad(...)`")
        } else if hfn.owner.is_some() || hfn.trait_id.is_some() {
            Some("cannot differentiate a method via `grad(...)`; pass a free function")
        } else if sig.num_generics > 0 {
            Some("generic functions are not yet supported by `grad(...)`")
        } else {
            None
        };
        if let Some(reason) = bad_reason {
            check_outer_args(self);
            self.diagnostics.push(
                Diagnostic::error(reason)
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(target_arg.span, "unsupported `grad` target"),
            );
            return Ty::Error;
        }
        let fn_name = match segments.as_slice() {
            [name] => std::borrow::Cow::Borrowed(name.as_str()),
            _ => std::borrow::Cow::Owned(segments.join(".")),
        };
        self.record_call_edge(target_did, call_span);
        self.require_callee_caps(target_did, &sig.needs, call_span);
        self.check_call_against_sig(&fn_name, &sig, &[], args, false, None, call_span);

        let ret_ty = self.tctx.zonk(&sig.ret, true);
        if !matches!(ret_ty, Ty::Float(FloatTy::F32 | FloatTy::F64)) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`grad(...)` requires a scalar `f32` or `f64` return type, found `{}`",
                    ret_ty.display(self.hir)
                ))
                .with_code("E_AD_UNSUPPORTED_TYPE")
                .with_primary(grad_span, "non-scalar return type"),
            );
            return Ty::Error;
        }
        let mut active_tys = Vec::new();
        for (pname, mode, pty, _, _) in &sig.params {
            if *mode == ParamMode::Mut {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`grad(...)` does not support `mut` parameter `{pname}`"
                    ))
                    .with_code("E_AD_UNSUPPORTED_TYPE")
                    .with_primary(target_arg.span, "remove `mut` parameter"),
                );
                return Ty::Error;
            }
            let resolved = self.tctx.zonk(pty, true);
            match grad_param_tangent_ty(self.hir, &resolved) {
                Ok(Some(dt)) => active_tys.push(dt),
                Ok(None) => {}
                Err(msg) => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("{msg} (`{pname}: {}`)", resolved.display(self.hir)))
                            .with_code("E_AD_UNSUPPORTED_TYPE")
                            .with_primary(target_arg.span, "unsupported parameter type for `grad`"),
                    );
                    return Ty::Error;
                }
            }
        }
        let grad_ret = match active_tys.len() {
            0 => Ty::Unit,
            1 => active_tys.pop().expect("len 1"),
            _ => Ty::Tuple(active_tys),
        };
        Ty::Tuple(vec![ret_ty, grad_ret])
    }

    pub(crate) fn check_call(
        &mut self,
        call_id: HirId,
        callee: &HirExpr,
        type_args: &[HirType],
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        // Allow calling non-consuming `Fn`/`FnMut` closures stored inside a `Vec`/`Array`/`Slice`
        // (`listeners[i](x)`) without copying the closure out of the collection.
        if matches!(callee.kind, HirExprKind::Index { .. }) {
            self.borrowed_place_exprs.insert(callee.id);
        }
        // Check Law of Exclusivity across all call arguments!
        self.check_exclusivity_in_args(args);

        if let HirExprKind::Call {
            callee: inner_callee,
            type_args: inner_type_args,
            args: grad_args,
        } = &callee.kind
        {
            if matches!(
                &inner_callee.kind,
                HirExprKind::Path {
                    res: Resolution::Builtin(BuiltinSym::FnGrad),
                    ..
                }
            ) {
                return self.check_grad_call(
                    inner_type_args,
                    grad_args,
                    type_args,
                    args,
                    callee.span,
                    call_span,
                );
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &callee.kind
        {
            if crate::checker::iteration::hir_fn_has_yield(self.hir, *did)
                && self.allow_generator_call_id != Some(call_id)
            {
                self.diagnostics.push(
                    Diagnostic::error("`yield` generator functions (proposed) must be consumed directly in a `for` loop")
                        .with_code("E0510")
                        .with_primary(call_span, "storing or chaining a `yield` generator is not yet supported"),
                );
            }
        }

        // Built-in free functions & constructors.
        if let HirExprKind::Path {
            res: Resolution::Builtin(sym),
            ..
        } = &callee.kind
        {
            if matches!(sym, BuiltinSym::Dpdx | BuiltinSym::Dpdy | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma) {
                return self.check_gpu_builtin(*sym, type_args, args, call_span);
            }
            match sym {
                BuiltinSym::FnSwap | BuiltinSym::FnReplace => {
                    return self.check_exchange(*sym, args, type_args, call_span);
                }
                BuiltinSym::FnEmbed => return self.check_embed_call(args, call_span),
                BuiltinSym::FnSqlCheck => return self.check_sql_check_call(type_args, args, call_span),
                BuiltinSym::FnTasks => return self.check_tasks_call(args),
                BuiltinSym::FnRace => return self.check_race_call(args, expected, call_span),
                BuiltinSym::FnSelect => return self.check_select_call(args, expected, call_span),
                BuiltinSym::FnSpawn => {
                    let allowed = self.in_tasks_scope || self.tasks_allowed_spawns.contains(&call_id);
                    if !allowed {
                        let msg = if self.in_bounded_tasks_scope {
                            "place `spawn { ... }` directly in `tasks(max: N) { ... }` or directly inside its `for` loop"
                        } else {
                            "wrap in `tasks { spawn { ... } }`, or use `tasks(max: N) { for ... { spawn { ... } } }`"
                        };
                        self.diagnostics.push(
                            Diagnostic::error("`spawn { ... }` is only allowed inside a `tasks { ... }` scope (or bounded `tasks(max: N) { for ... { spawn { ... } } }`)")
                                .with_code("E0424")
                                .with_primary(call_span, msg),
                        );
                    }
                    if let Some(a0) = args.first() {
                        let prev = self.in_tasks_scope;
                        let prev_bounded = self.in_bounded_tasks_scope;
                        let prev_allowed = std::mem::take(&mut self.tasks_allowed_spawns);
                        let deferred = if allowed {
                            self.capture_task_inputs(&a0.value)
                        } else {
                            Vec::new()
                        };
                        self.in_tasks_scope = false;
                        self.in_bounded_tasks_scope = false;
                        let outer_body = self.task_body;
                        if let HirExprKind::Closure { body, .. } = &a0.value.kind {
                            self.task_body = Some(body.id);
                        }
                        let _ = self.check_expr(&a0.value, None);
                        self.task_captures.extend(deferred);
                        self.task_body = outer_body;
                        self.in_tasks_scope = prev;
                        self.in_bounded_tasks_scope = prev_bounded;
                        self.tasks_allowed_spawns = prev_allowed;
                    }
                    return Ty::Unit;
                }
                BuiltinSym::FnParFor => {
                    if let Some(a0) = args.first() {
                        return self.check_par_for(&a0.value, call_span);
                    }
                    return Ty::Error;
                }
                BuiltinSym::FnGrad => {
                    for arg in args {
                        let _ = self.check_expr(&arg.value, None);
                    }
                    self.diagnostics.push(
                        Diagnostic::error("`grad(f)` must be called immediately with arguments: `grad(f)(args...)`")
                            .with_code("E_AD_UNSUPPORTED_OP")
                            .with_primary(call_span, "missing argument list `(args...)`"),
                    );
                    return Ty::Error;
                }
                _ => {}
            }
            if let Some(ret) = self.check_builtin_call(*sym, args, expected, call_span) {
                return ret;
            }
        }

        // Direct user function call (allows capability checking, named args, defaults, refinements, and mut-mode checks!).
        if let HirExprKind::Path {
            res: Resolution::Def(def_id),
            segments,
        } = &callee.kind
        {
            targets::check_def_guard(self, *def_id, call_span);
            self.check_extern_def(*def_id, call_span);
            if let Some(sig) = self.fn_sigs.get(def_id).cloned() {
                self.record_call_edge(*def_id, call_span);
                let instantiated = self
                    .hir
                    .fns
                    .get(def_id)
                    .map(|hfn| effects::providers::instantiate_effect_params(self, hfn, args));
                match instantiated {
                    Some((caps, true)) => self.require_call_caps(&caps, call_span, Some(*def_id)),
                    _ => self.require_callee_caps(*def_id, &sig.needs, call_span),
                }
                let g_vars: Vec<Ty> = (0..sig.num_generics)
                    .map(|i| {
                        type_args
                            .get(i)
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                    })
                    .collect();
                let fn_name = match segments.as_slice() {
                    [name] => std::borrow::Cow::Borrowed(name.as_str()),
                    _ => std::borrow::Cow::Owned(segments.join(".")),
                };
                if self.is_trusted
                    && self.hir.def(*def_id).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn)
                {
                    self.check_extern_call_against_sig(call_id, &fn_name, &sig, args, call_span);
                } else {
                    self.check_call_against_sig(&fn_name, &sig, &g_vars, args, false, None, call_span);
                }
                // Record after argument checking so nested calls retain
                // the exact diagnostic order of a clean check.
                if let Some(index) = &mut self.calls {
                    let canonical = self.hir.def(*def_id).expect("resolved function");
                    index.sites.entry(*def_id).or_default().push(call_span, &fn_name, &canonical.name);
                }
                self.verify_trait_bounds(&fn_name, &sig.generic_bounds, &g_vars, call_span);
                let ret = subst_ty(&sig.ret, &g_vars);
                self.reject_t10_in_restricted_fn(&ret, call_span);
                if !g_vars.is_empty() {
                    self.generic_path(call_id, *def_id, call_span, g_vars, segments);
                }
                if let Some(bounds) = self.hir.fns.get(def_id).and_then(|f| f.opaque_ret_bounds.as_ref()) {
                    self.opaque_exprs.insert(call_id, bounds.clone());
                }
                return ret;
            }
        }

        let callee_ty = self.check_expr(callee, None);
        let resolved_callee = self.tctx.resolve(&callee_ty);
        match resolved_callee {
            Ty::Fn {
                params,
                ret,
                needs,
            } => {
                self.require_capabilities(&needs, call_span);
                if params.len() != args.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "function value expects {} arguments, received {}", params.len(), args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect number of arguments"),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    if arg.label.is_some() {
                        self.diagnostics.push(
                            Diagnostic::error("function-value calls do not accept named argument labels")
                                .with_code("E0309")
                                .with_primary(arg.span, "unexpected argument label"),
                        );
                    }
                    if let Some((pmode, pty)) = params.get(i) {
                        self.check_call_argument(arg, args, *pmode, pty, None);
                    } else {
                        self.check_expr(&arg.value, None);
                    }
                }
                self.record_closure_call_storage(callee, args, call_span);
                *ret
            }
            Ty::Closure { kind, ref params, ref ret, ref needs } => {
                self.check_closure_call_target(callee, kind, params, ret, needs, false, false, args, call_span)
            }
            Ty::View(ref inner) | Ty::MutView(ref inner) => {
                let is_ro = matches!(resolved_callee, Ty::View(_));
                match inner.as_ref() {
                    Ty::Closure { kind, params, ret, needs } => {
                        self.check_closure_call_target(callee, *kind, params, ret, needs, true, is_ro, args, call_span)
                    }
                    Ty::Box(boxed) => match boxed.as_ref() {
                        Ty::Closure { kind, params, ret, needs } => {
                            self.check_closure_call_target(callee, *kind, params, ret, needs, true, is_ro, args, call_span)
                        }
                        _ => self.emit_not_callable(callee, &resolved_callee, type_args, args),
                    },
                    _ => self.emit_not_callable(callee, &resolved_callee, type_args, args),
                }
            }
            Ty::Box(ref boxed) => match boxed.as_ref() {
                Ty::Closure { kind, params, ret, needs } => {
                    self.check_closure_call_target(callee, *kind, params, ret, needs, false, false, args, call_span)
                }
                _ => self.emit_not_callable(callee, &resolved_callee, type_args, args),
            },
            Ty::TypeParam(idx, _) => {
                let bound = self
                    .current_fn_id
                    .and_then(|id| self.hir.fns.get(&id))
                    .and_then(|hfn| hfn.generics.get(idx as usize))
                    .and_then(|gp| {
                        gp.fn_bounds.iter().find_map(|(bname, sig)| {
                            let kind = match bname.as_str() {
                                "Fn" => crate::ty::ClosureKind::Fn,
                                "FnMut" => crate::ty::ClosureKind::FnMut,
                                "FnOnce" => crate::ty::ClosureKind::FnOnce,
                                _ => return None,
                            };
                            Some((kind, sig.clone()))
                        })
                    });
                if let Some((kind, sig_hir)) = bound {
                    let sig_ty = self.lower_hir_type(&sig_hir);
                    if let Ty::Fn { params, ret, needs } = sig_ty {
                        self.check_closure_call_target(callee, kind, &params, &ret, &needs, false, false, args, call_span)
                    } else {
                        self.emit_not_callable(callee, &resolved_callee, type_args, args)
                    }
                } else {
                    self.emit_not_callable(callee, &resolved_callee, type_args, args)
                }
            }
            Ty::Error => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Ty::Error
            }
            other => self.emit_not_callable(callee, &other, type_args, args),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_closure_call_target(
        &mut self,
        callee: &HirExpr,
        kind: crate::ty::ClosureKind,
        params: &[(ParamMode, Ty)],
        ret: &Ty,
        needs: &[String],
        through_view: bool,
        is_ro_view: bool,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        self.require_capabilities(needs, call_span);
        if kind == crate::ty::ClosureKind::FnMut {
            let mutable_ok = !is_ro_view
                && self
                    .place_root_local(callee)
                    .and_then(|id| {
                        let root_is_mut_view = self
                            .local_types
                            .get(&id)
                            .is_some_and(|t| matches!(self.tctx.resolve(t), Ty::MutView(_)));
                        self.hir.local(id).map(|l| l.is_mut || root_is_mut_view)
                    })
                    .unwrap_or(false)
                && !self.is_shared_view(callee);
            if !mutable_ok {
                self.diagnostics.push(
                    Diagnostic::error("cannot call `FnMut` closure on immutable binding or read-only view")
                        .with_code("E0405")
                        .with_primary(callee.span, "declare the binding with `let mut`"),
                );
            }
        } else if kind == crate::ty::ClosureKind::FnOnce {
            if through_view {
                self.diagnostics.push(
                    Diagnostic::error("cannot call `FnOnce` closure through a borrowed view")
                        .with_code("E0405")
                        .with_primary(callee.span, "`FnOnce` consumes the closure value"),
                );
            } else {
                let ty = self
                    .expr_types
                    .get(&callee.id)
                    .cloned()
                    .unwrap_or(Ty::Error);
                self.mark_moved_if_non_copy(callee, &ty);
            }
        }
        if args.len() != params.len() {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "closure expects {} argument(s), received {}",
                    params.len(),
                    args.len()
                ))
                .with_code("E0309")
                .with_primary(call_span, "incorrect number of arguments"),
            );
        }
        for (i, arg) in args.iter().enumerate() {
            let exp_p = params.get(i).map(|(_, t)| t);
            let got = self.check_expr(&arg.value, exp_p);
            if let Some((_, pty)) = params.get(i) {
                if !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
                    self.type_mismatch(arg.span, pty, &got);
                }
            }
        }
        self.record_closure_call_storage(callee, args, call_span);
        ret.clone()
    }

    fn emit_not_callable(
        &mut self,
        callee: &HirExpr,
        other: &Ty,
        type_args: &[HirType],
        args: &[HirCallArg],
    ) -> Ty {
        let i32_cast = args.len() == 1
            && type_args.is_empty()
            && matches!(
                &callee.kind,
                HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::I32), .. }
            );
        let mut diag = Diagnostic::error(format!(
            "cannot call value of type `{}`",
            other.display(self.hir)
        ))
        .with_code("E0308")
        .with_primary(callee.span, "not callable");
        for a in args {
            let arg = self.check_expr(&a.value, None);
            if i32_cast
                && matches!(
                    self.tctx.resolve(&arg),
                    Ty::Float(_)
                        | Ty::Infer(crate::ty::InferVar { kind: InferKind::Float, .. })
                )
            {
                diag = diag.with_help(
                    "convert a float to `i32` with `x.trunc_i32()` to truncate toward zero",
                );
            }
        }
        self.diagnostics.push(diag);
        Ty::Error
    }

    pub(crate) fn check_call_argument(
        &mut self,
        arg: &HirCallArg,
        args: &[HirCallArg],
        pmode: ParamMode,
        pty: &Ty,
        parameter: Option<(&str, &str)>,
    ) {
        if pmode != ParamMode::Take && arg.mode != ArgMode::Take {
            self.borrowed_place_exprs.insert(arg.value.id);
        }
        if pmode == ParamMode::Mut || arg.mode == ArgMode::Mut {
            self.mut_access_exprs.insert(arg.value.id);
        }
        let got = self.check_expr(&arg.value, Some(pty));

        // A fresh generic parameter does not yet carry the argument's
        // shape. Apply the same alias checks before unification either way.
        let slice = match self.tctx.resolve(pty) {
            Ty::Slice(_) => true,
            Ty::Infer(_) => matches!(self.tctx.resolve(&got), Ty::Slice(_)),
            _ => false,
        };
        if slice {
            let computed = matches!(arg.value.kind, HirExprKind::If { .. } | HirExprKind::Block(_));
            if pmode == ParamMode::Mut && computed {
                self.diagnostics.push(Diagnostic::error("a conditional slice is a shared view")
                    .with_code("E0405").with_primary(arg.span, "cannot borrow this result mutably"));
            } else if pmode == ParamMode::Read && (computed || self.is_shared_view(&arg.value)) {
                for other in args.iter().filter(|a| a.mode == ArgMode::Mut) {
                    if let Some(place) = self.extract_place_path(&other.value) {
                        if self.view_overlaps(&arg.value, &place) {
                            self.diagnostics.push(Diagnostic::error("shared slice overlaps a mutable argument")
                                .with_code("E0404").with_primary(arg.span, "slice may reference this storage")
                                .with_secondary(other.span, "exclusive access here"));
                        }
                    }
                }
            }
        }
        if pmode == ParamMode::Mut {
            if arg.mode != ArgMode::Mut {
                let message = match parameter {
                    Some((fn_name, pname)) => format!(
                        "parameter `{pname}` of `{fn_name}` is `mut`; write `mut` at the call site"
                    ),
                    None => "mutable parameter requires `mut` at call site".to_owned(),
                };
                self.diagnostics.push(
                    Diagnostic::error(message)
                        .with_code("E0406")
                        .with_primary(arg.span, "missing `mut` at call site"),
                );
            }
            // A call loan takes its mutability from the parameter mode.
            // An inferred range local remains shared even with let mut.
            let borrowed = match &arg.value.kind {
                HirExprKind::Index { base, index } if matches!(index.kind, HirExprKind::Range { .. })
                    && slice => base.as_ref(),
                HirExprKind::MethodCall { base, method, .. } if method == "project"
                    && matches!(self.tctx.resolve(pty), Ty::ColumnsView { .. }) => base.as_ref(),
                _ => &arg.value,
            };
            if let Some(root) = self.place_root_local(borrowed) {
                let root_ty = self
                    .local_types
                    .get(&root)
                    .map(|t| self.tctx.resolve(t));
                if let Some(linfo) = self.hir.local(root) {
                    let is_read_view = matches!(root_ty, Some(Ty::View(_)));
                    let is_mut_view = matches!(root_ty, Some(Ty::MutView(_)));
                    if is_read_view || self.is_shared_view(borrowed) || (!linfo.is_mut && !is_mut_view) {
                        let msg = if is_read_view {
                            format!("cannot pass read-only view `{}` as `mut`", linfo.name)
                        } else {
                            format!("cannot pass immutable binding `{}` as `mut`", linfo.name)
                        };
                        let mut diag = Diagnostic::error(msg)
                            .with_code("E0405")
                            .with_primary(arg.span, "binding is not mutable");
                        if !is_read_view && !linfo.is_mut && !is_mut_view {
                            diag = diag.with_help(format!(
                                "bind a mutable copy (e.g. `let mut {0}_mut = {0}`) or declare `{0}` as `mut`",
                                linfo.name
                            ));
                        }
                        self.diagnostics.push(diag);
                    }
                }
                let proj = self.expr_projected_fields(&arg.value);
                self.invalidate_place_views(root, borrowed, proj.as_deref(), arg.span);
            } else if borrowed.id != arg.value.id {
                self.diagnostics.push(Diagnostic::error("mutable range requires writable backing storage")
                    .with_code("E0405").with_primary(arg.span, "expected a mutable array or slice"));
            }
        }
        if arg.mode == ArgMode::Take || pmode == ParamMode::Take {
            self.mark_moved_if_non_copy(&arg.value, &got);
        }
        // Read-mode aggregate parameters already borrow their storage.
        // Forward an existing view of the exact aggregate to that loan.
        // This is not a conversion to an owned value or a mutable reference.
        if pmode == ParamMode::Read && arg.mode == ArgMode::Normal {
            if let Ty::View(inner) | Ty::MutView(inner) = self.tctx.resolve(&got) {
                let target = self.tctx.resolve(pty);
                if target.read_by_reference(self.hir) && self.tctx.resolve(&inner) == target {
                    return;
                }
            }
        }
        let box_auto_deref = pmode != ParamMode::Take
            && matches!(self.tctx.resolve(&got), Ty::Box(_))
            && !matches!(self.tctx.resolve(pty), Ty::Box(_));
        if !box_auto_deref && !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
            self.type_mismatch(arg.span, pty, &got);
        } else if box_auto_deref {
            if let Ty::Box(inner) = self.tctx.resolve(&got) {
                if !self.tctx.unify_coerce(&inner, pty) {
                    self.type_mismatch(arg.span, pty, &got);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_call_against_sig(
        &mut self,
        fn_name: &str,
        sig: &FnSigInfo,
        g_vars: &[Ty],
        args: &[HirCallArg],
        skip_self: bool,
        receiver: Option<&HirExpr>,
        call_span: Span,
    ) {
        let params = if skip_self && !sig.params.is_empty() {
            &sig.params[1..]
        } else {
            &sig.params[..]
        };

        let mut pos_idx = 0usize;
        let mut satisfied = vec![false; params.len()];
        for arg in args {
            let slot = if let Some(ref label) = arg.label {
                params.iter().position(|(n, _, _, _, _)| n == label)
            } else {
                let s = pos_idx;
                pos_idx += 1;
                Some(s)
            };
            let Some(idx) = slot.filter(|&i| i < params.len()) else {
                let _ = self.check_expr(&arg.value, None);
                self.diagnostics.push(
                    Diagnostic::error(format!("unexpected argument passed to `{fn_name}`"))
                        .with_code("E0309")
                        .with_primary(arg.span, "no matching parameter"),
                );
                continue;
            };
            if satisfied[idx] {
                self.diagnostics.push(
                    Diagnostic::error(format!("parameter `{}` of `{fn_name}` was supplied more than once", params[idx].0))
                        .with_code("E0309")
                        .with_primary(arg.span, "duplicate call argument"),
                );
            }
            satisfied[idx] = true;
            let (ref pname, pmode, ref raw_pty, _, ref pref) = params[idx];
            let resolved_g_vars: Vec<Ty> = g_vars.iter().map(|v| self.tctx.resolve(v)).collect();
            let mut pty = subst_ty(raw_pty, &resolved_g_vars);
            // When a parameter length is a symbolic const expression (`[T; N + 1]`),
            // solve any single-variable linear constraint from the concrete argument length
            // so `same_len([1, 2, 3], [4, 5, 6])` infers `N = 2` before unifying.
            if !g_vars.is_empty() && matches!(self.tctx.resolve(&pty), Ty::Array(_, Some(ConstLen::Expr(_)))) {
                let probe = self.check_expr(&arg.value, None);
                if let (Ty::Array(_, Some(ConstLen::Expr(expr))), Ty::Array(_, Some(ConstLen::Value(n)))) =
                    (self.tctx.resolve(&pty), self.tctx.resolve(&probe))
                {
                    if let Some((param_idx, solved)) = slime_hir::solve_linear_const(&expr, n) {
                        if let Some(var) = g_vars.get(param_idx as usize) {
                            let _ = self.tctx.unify(var, &Ty::ConstVal(solved));
                        }
                    }
                }
                let resolved_g_vars: Vec<Ty> = g_vars.iter().map(|v| self.tctx.resolve(v)).collect();
                pty = subst_ty(raw_pty, &resolved_g_vars);
            }
            self.check_call_argument(arg, args, pmode, &pty, Some((fn_name, pname)));
            if let Some(pred) = pref {
                self.check_literal_refinement(pred, &arg.value, pname);
            }
        }
        for (i, (pname, _, _, has_default, _)) in params.iter().enumerate() {
            if !satisfied[i] && !*has_default {
                self.diagnostics.push(missing_argument(fn_name, pname, call_span));
            }
        }
        let effects = views::signature_storage_effects(
            self.hir,
            sig,
            skip_self,
            receiver,
            args,
            &self.expr_types,
        );
        for effect in effects {
            let dest = match effect.target {
                views::StorageValueRef::Receiver => receiver,
                views::StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
            };
            let Some(dest) = dest else { continue };
            for source in effect.sources {
                let src = match source {
                    views::StorageValueRef::Receiver => receiver,
                    views::StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
                };
                if let Some(src) = src {
                    self.record_stored_view_into(dest, src, call_span);
                }
            }
        }
    }

    pub(crate) fn check_exchange(
        &mut self,
        sym: BuiltinSym,
        args: &[HirCallArg],
        type_args: &[HirType],
        span: Span,
    ) -> Ty {
        let replace = sym == BuiltinSym::FnReplace;
        let usage = if replace { "replace(mut place, take value)" } else { "swap(mut left, mut right)" };
        if args.len() != 2 || !type_args.is_empty() || args.iter().any(|a| a.label.is_some()) {
            self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                .with_code("E0309").with_primary(span, "use two positional arguments"));
            return Ty::Error;
        }
        let mut ty = self.tctx.fresh(InferKind::General);
        for (index, arg) in args.iter().enumerate() {
            let mode = if replace && index == 1 { ParamMode::Take } else { ParamMode::Mut };
            if mode == ParamMode::Mut {
                // Dynamic collection access has its own removal/swap APIs.
                // Only stable addresses are valid across evaluation of the RHS.
                let stable = self.extract_place_path(&arg.value).is_some_and(|p|
                    p.projs.iter().all(|projection| matches!(projection, PlaceProj::Field(_))));
                if !stable {
                    self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                        .with_code("E0405").with_primary(arg.span, "use a mutable variable or field"));
                }
            } else if arg.mode != ArgMode::Take {
                self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                    .with_code("E0406").with_primary(arg.span, "write `take` before the replacement"));
            }
            let prior = self.diagnostics.len();
            self.check_call_argument(arg, args, mode, &ty, None);
            if let Some(actual) = self.expr_types.get(&arg.value.id).cloned() {
                if index == 0 {
                    ty = self.tctx.resolve(&actual);
                } else if self.diagnostics.len() == prior && !self.tctx.unify(&ty, &actual) {
                    // Ordinary calls permit coercions. An exchange requires identical storage.
                    self.type_mismatch(arg.span, &ty, &actual);
                }
            }
        }
        if replace { ty } else { Ty::Unit }
    }

}

#[cfg(test)]
mod tests;
