//! Inherent and bounded trait method dispatch checking.
use super::*;

impl Checker<'_> {
    // Built-ins have no nominal DefId to index in all_trait_impl_methods.
    // Require a uniquely matching impl using the full concrete receiver.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_direct_builtin_trait(
        &mut self,
        base: &HirExpr,
        resolved: &Ty,
        method: &str,
        method_span: Span,
        type_args: &[HirType],
        args: &[HirCallArg],
        call_id: HirId,
        call_span: Span,
    ) -> Option<Ty> {
        let (receiver, view) = match resolved {
            Ty::View(t) => (t.as_ref(), Some(false)),
            Ty::MutView(t) => (t.as_ref(), Some(true)),
            _ => (resolved, None),
        };
        let mut candidates = Vec::new();
        for (&tid, definition) in &self.hir.traits {
            // A bare receiver is insufficient to choose trait arguments.
            if !definition.generics.is_empty()
                || !definition.methods.iter().any(|id| {
                    self.hir.fns.get(id).is_some_and(|f| f.name == method)
                })
            {
                continue;
            }
            let Some((implementation, impl_args)) =
                crate::checker::traits::coherence::find_matching_impl(
                    self.hir, receiver, tid, &[], &self.active_type_param_bounds,
                )
            else {
                continue;
            };
            if let Some(&mid) = implementation.methods.iter().find(|id| {
                self.hir.fns.get(id).is_some_and(|f| {
                    f.name == method && f.params.first().is_some_and(|p| p.name == "self")
                })
            }) {
                candidates.push((tid, mid, impl_args));
            }
        }
        if candidates.len() > 1 {
            let mut diag = Diagnostic::error(format!(
                "ambiguous trait method `{method}` on type `{}`", receiver.display(self.hir)
            ))
            .with_code("E0317")
            .with_primary(method_span, "multiple trait implementations apply");
            candidates.sort_by_key(|c| c.0);
            for (tid, _, _) in candidates {
                let tr = &self.hir.traits[&tid];
                diag = diag.with_secondary(tr.span, format!("candidate from trait `{}`", tr.name));
            }
            self.diagnostics.push(diag);
            for arg in args {
                self.check_expr(&arg.value, None);
            }
            return Some(Ty::Error);
        }
        let (tid, mid, impl_args) = candidates.pop()?;
        crate::checker::targets::check_def_guard(self, mid, call_span);
        let sig = self.fn_sigs.get(&mid)?;
        let arity = sig.num_generics.saturating_sub(sig.impl_generics_count);
        if type_args.len() > arity {
            self.diagnostics.push(
                Diagnostic::error(format!("method `{method}` accepts at most {arity} type arguments"))
                    .with_code("E0309")
                    .with_primary(method_span, "unexpected type arguments"),
            );
            return Some(Ty::Error);
        }
        if sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut)
            && view.is_none()
            && self.place_root_local(base).is_some_and(|root| {
                self.hir.local(root).is_some_and(|l| !l.is_mut)
                    && !matches!(self.local_types.get(&root), Some(Ty::MutView(_)))
            })
        {
            self.diagnostics.push(
                Diagnostic::error(format!("method `{method}` requires a mutable receiver"))
                    .with_code("E0405")
                    .with_primary(base.span, "cannot mutate a read-only value"),
            );
            return Some(Ty::Error);
        }
        self.call_trait_ids.insert(call_id, tid);
        self.check_resolved_inherent_method(
            base, resolved, view, &impl_args, method, type_args, args, call_id, call_span, mid,
        )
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
        self.record_call_edge(mid, call_span);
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
        let target = sig.params.first().and_then(|(name, _, ty, _, _)| {
            (name == "self" && matches!(ty, Ty::Named(_, args) if !args.is_empty())).then_some(ty)
        });
        if let Some(target) = target {
            // Pair<Y, X> and Cell<Option<X>> bind impl variables by matching
            // the receiver, never by assuming its argument order or depth.
            g_vars.extend((0..sig.impl_generics_count).map(|_| self.tctx.fresh(InferKind::General)));
            let expected = subst_ty(target, &g_vars);
            let receiver = match resolved {
                Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                other => other,
            };
            if !self.tctx.unify(&expected, receiver) {
                self.type_mismatch(base.span, &expected, receiver);
            }
            for var in &mut g_vars {
                *var = self.tctx.resolve(var);
            }
        } else {
            for i in 0..sig.impl_generics_count {
                g_vars.push(
                    recv_args
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
                );
            }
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
    pub(super) fn check_bounded_trait_method(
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
        self.record_call_edge(mid, call_span);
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
        self.finish_bound_call(
            call_id, Some(base), resolved, trait_id, mid, method, type_args, args, call_span, &sig,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_bound_call(
        &mut self,
        call_id: HirId,
        base: Option<&HirExpr>,
        resolved: &Ty,
        trait_id: DefId,
        mid: DefId,
        method: &str,
        type_args: &[HirType],
        args: &[HirCallArg],
        call_span: Span,
        sig: &FnSigInfo,
    ) -> Ty {
        // Trait arguments belong to the receiver bound. Explicit arguments
        // on the call instantiate only the method's own type parameters.
        let bound_args = match resolved {
            Ty::TypeParam(index, _) => self.current_fn_id
                .and_then(|id| self.hir.fns.get(&id))
                .and_then(|f| f.generics.iter().find(|p| p.index == *index))
                .and_then(|p| p.bound_ids.iter().position(|id| *id == Some(trait_id))
                    .and_then(|i| p.bound_args.get(i))),
            _ => None,
        };
        let g_vars: Vec<Ty> = (0..sig.num_generics)
            .map(|i| {
                let arg = if i < sig.impl_generics_count {
                    bound_args.and_then(|args| args.get(i))
                } else {
                    type_args.get(i - sig.impl_generics_count)
                };
                arg
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
            })
            .collect();
        // Self is a caller type and can have the same index as the
        // callee's first generic argument. Substitute both in a single
        // pass, reserving the last position for Self in this call only.
        let self_slot = Ty::TypeParam(sig.num_generics as u32, "Self".into());
        let instantiated = subst_trait_self_sig(sig, trait_id, &self_slot);
        let mut substitutions = g_vars.clone();
        substitutions.push(resolved.clone());
        self.check_call_against_sig(
            method, &instantiated, &substitutions, args, base.is_some(), base, call_span,
        );
        self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
        self.call_trait_ids.insert(call_id, trait_id);
        if !g_vars.is_empty() {
            self.generic_call(call_id, mid, call_span, g_vars);
        }
        let ret = subst_ty(&instantiated.ret, &substitutions);
        self.reject_t10_in_restricted_fn(&ret, call_span);
        ret
    }
}
