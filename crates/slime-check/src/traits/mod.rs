use super::*;

pub(crate) mod coherence;

#[derive(Clone)]
pub(crate) struct ResolvedBound {
    pub(crate) id: Option<DefId>,
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) args: Vec<Ty>,
}

pub(super) struct DeferredBound {
    callee: String,
    bounds: Vec<ResolvedBound>,
    input: Ty,
    span: Span,
}

pub(crate) fn subst_trait_self_sig(sig: &FnSigInfo, trait_id: DefId, replacement: &Ty) -> FnSigInfo {
    let mut out = sig.clone();
    for p in &mut out.params {
        p.2 = subst_trait_self_ty(&p.2, trait_id, replacement);
    }
    out.ret = subst_trait_self_ty(&out.ret, trait_id, replacement);
    out
}

pub(crate) fn subst_trait_self_ty(ty: &Ty, trait_id: DefId, replacement: &Ty) -> Ty {
    match ty {
        Ty::Named(id, _) if *id == trait_id => replacement.clone(),
        Ty::Named(id, args) => Ty::Named(
            *id,
            args.iter()
                .map(|a| subst_trait_self_ty(a, trait_id, replacement))
                .collect(),
        ),
        Ty::Option(inner) => Ty::Option(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Result(ok, err) => Ty::Result(
            Box::new(subst_trait_self_ty(ok, trait_id, replacement)),
            Box::new(subst_trait_self_ty(err, trait_id, replacement)),
        ),
        Ty::VecList(inner) => Ty::VecList(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Table(inner) => Ty::Table(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Columns(inner) => Ty::Columns(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: Box::new(subst_trait_self_ty(elem, trait_id, replacement)),
            fields: fields.clone(),
        },
        Ty::Id(inner) => Ty::Id(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Array(inner, len) => Ty::Array(
            Box::new(subst_trait_self_ty(inner, trait_id, replacement)),
            len.clone(),
        ),
        Ty::Slice(inner) => Ty::Slice(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Tuple(elems) => Ty::Tuple(
            elems
                .iter()
                .map(|e| subst_trait_self_ty(e, trait_id, replacement))
                .collect(),
        ),
        Ty::Map(k, v) => Ty::Map(
            Box::new(subst_trait_self_ty(k, trait_id, replacement)),
            Box::new(subst_trait_self_ty(v, trait_id, replacement)),
        ),
        Ty::MapEntry(k, v) => Ty::MapEntry(
            Box::new(subst_trait_self_ty(k, trait_id, replacement)),
            Box::new(subst_trait_self_ty(v, trait_id, replacement)),
        ),
        Ty::Owned(v) => Ty::Owned(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Shared(v) => Ty::Shared(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Weak(v) => Ty::Weak(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Box(v) => Ty::Box(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Ptr(v) => Ty::Ptr(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::MutPtr(v) => Ty::MutPtr(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Secret(v) => Ty::Secret(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Wrapping(v) => Ty::Wrapping(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Saturating(v) => Ty::Saturating(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Chan(v) => Ty::Chan(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Lock(v) => Ty::Lock(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::OnceLock(v) => Ty::OnceLock(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Iter(v) => Ty::Iter(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Closure { kind, params, ret, needs } => Ty::Closure {
            kind: *kind,
            params: params
                .iter()
                .map(|(m, t)| (*m, subst_trait_self_ty(t, trait_id, replacement)))
                .collect(),
            ret: Box::new(subst_trait_self_ty(ret, trait_id, replacement)),
            needs: needs.clone(),
        },
        Ty::Set(inner) => Ty::Set(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params
                .iter()
                .map(|(m, t)| (*m, subst_trait_self_ty(t, trait_id, replacement)))
                .collect(),
            ret: Box::new(subst_trait_self_ty(ret, trait_id, replacement)),
            needs: needs.clone(),
        },
        Ty::TypeRef(inner) => Ty::TypeRef(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        other => other.clone(),
    }
}


impl Checker<'_> {
    pub(crate) fn emit_ambiguous_trait_method(
        &mut self,
        target_def: DefId,
        method: &str,
        method_span: Span,
        cands: &[slime_hir::TraitMethodCandidate],
    ) {
        let target_name = self
            .hir
            .def(target_def)
            .map(|d| d.name.as_str())
            .unwrap_or("?");
        let mut diag = Diagnostic::error(format!(
            "ambiguous method `{method}` on type `{target_name}`: multiple trait implementations apply"
        ))
        .with_code("E0317")
        .with_primary(method_span, "ambiguous method call");
        for cand in cands {
            let tname = self
                .hir
                .def(cand.trait_id)
                .map(|d| d.name.as_str())
                .unwrap_or("?");
            diag = diag.with_secondary(
                cand.span,
                format!("candidate implementation from trait `{tname}`"),
            );
        }
        diag = diag.with_help(format!(
            "disambiguate by adding an inherent method on `{target_name}` or using a trait-bounded helper function"
        ));
        self.diagnostics.push(diag);
    }

    pub(crate) fn copy_proven(&self, ty: &Ty) -> bool {
        match ty {
            // Built-in Ord currently admits only integer and boolean keys.
            Ty::TypeParam(index, _) => self.active_type_param_bounds.get(index).is_some_and(|bounds| {
                bounds.iter().any(|(id, name, _)| id.is_none() && matches!(name.as_str(), "Copy" | "Ord"))
            }),
            _ => ty.is_copy(self.hir),
        }
    }

    pub(crate) fn expand_trait_bounds(
        &self,
        bounds: &[(Option<DefId>, String, Span)],
    ) -> Vec<(Option<DefId>, String, Span)> {
        let mut out = bounds.to_vec();
        let mut seen: HashSet<DefId> = bounds.iter().filter_map(|(id, _, _)| *id).collect();
        let mut cursor = 0usize;
        while cursor < out.len() {
            let (tid_opt, _, bound_span) = out[cursor].clone();
            cursor += 1;
            let Some(tid) = tid_opt else { continue };
            let Some(tr) = self.hir.traits.get(&tid) else {
                continue;
            };
            for &sid in &tr.supertrait_ids {
                if seen.insert(sid) {
                    let sname = self.hir.traits.get(&sid).map_or("?", |t| t.name.as_str());
                    out.push((Some(sid), sname.to_owned(), bound_span));
                }
            }
            for super_name in &tr.supertraits {
                if let Some(&sid) = self
                    .hir
                    .symbols
                    .get(super_name)
                    .filter(|id| self.hir.traits.contains_key(id))
                {
                    if seen.insert(sid) {
                        out.push((Some(sid), super_name.clone(), bound_span));
                    }
                }
            }
        }
        out
    }

    pub(crate) fn resolve_trait_method_on_bounds(
        &mut self,
        subject: &str,
        raw_bounds: &[(Option<DefId>, String, Span)],
        method: &str,
        method_span: Span,
        args: &[HirCallArg],
    ) -> Option<(DefId, DefId)> {
        let bounds = self.expand_trait_bounds(raw_bounds);
        let mut matches: Vec<(DefId, String, DefId, Span)> = Vec::new();
        for (tid_opt, tname, _) in &bounds {
            if let Some(tid) = tid_opt {
                if let Some(tr) = self.hir.traits.get(tid) {
                    for &mid in &tr.methods {
                        if let Some(mfn) = self.hir.fns.get(&mid) {
                            if mfn.name == method && !matches.iter().any(|m| m.0 == *tid && m.2 == mid) {
                                matches.push((*tid, tname.clone(), mid, mfn.span));
                            }
                        }
                    }
                }
            }
        }
        if matches.len() > 1 {
            let mut diag = Diagnostic::error(format!(
                "ambiguous method `{method}` on {subject}"
            ))
            .with_code("E0317")
            .with_primary(method_span, "multiple trait bounds provide this method");
            for (_, tname, _, sp) in &matches {
                diag = diag.with_secondary(*sp, format!("candidate from trait `{tname}`"));
            }
            diag = diag.with_help(
                "separate the conflicting trait bounds or introduce a delegating helper",
            );
            self.diagnostics.push(diag);
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return None;
        }
        if let Some(&(tid, _, mid, _)) = matches.first() {
            return Some((tid, mid));
        }
        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        self.diagnostics.push(
            Diagnostic::error(format!("no method `{method}` found for {subject}"))
                .with_code("E0310")
                .with_primary(method_span, "method not found in trait bounds"),
        );
        None
    }

    pub(crate) fn resolve_type_param_trait_method(
        &mut self,
        tp_idx: u32,
        tp_name: &str,
        method: &str,
        method_span: Span,
        args: &[HirCallArg],
    ) -> Option<(DefId, DefId)> {
        let raw_bounds = self
            .active_type_param_bounds
            .get(&tp_idx)
            .cloned()
            .unwrap_or_default();
        self.resolve_trait_method_on_bounds(
            &format!("bounded type parameter `{tp_name}`"),
            &raw_bounds,
            method,
            method_span,
            args,
        )
    }

    // Aliases may get their type from the body's final expression. Check them
    // before leaving the caller's scope so its own trait bounds still apply.
    pub(crate) fn check_function_value_bounds(&mut self) {
        for (id, callee, span, name) in std::mem::take(&mut self.bounded_function_values) {
            let bounds = self.fn_sigs[&callee].generic_bounds.clone();
            let args = self.call_type_args[&id].clone();
            self.verify_trait_bounds(&name, &bounds, &args, span);
        }
        self.finish_deferred_bounds();
    }

    // A later use of a generic argument can resolve its nested type variables.
    // Finish in the caller's body while its own active bounds are still in scope.
    pub(super) fn finish_deferred_bounds(&mut self) {
        for mut pending in std::mem::take(&mut self.deferred_bounds) {
            let input = self.tctx.zonk(&pending.input, false);
            for bound in &mut pending.bounds {
                self.infer_bound_args(&input, bound);
            }
            for arg in pending.bounds.iter_mut().flat_map(|b| &mut b.args) {
                *arg = self.tctx.zonk(arg, true);
            }
            let concrete = self.tctx.zonk(&pending.input, true);
            self.verify_resolved_bounds(&pending.callee, &pending.bounds, concrete, pending.span);
        }
    }

    fn infer_bound_args(&mut self, input: &Ty, bound: &mut ResolvedBound) {
        if coherence::pending_input(input) || !bound.args.iter().any(coherence::pending_input) {
            return;
        }
        let Some(id) = bound.id else { return };
        let known = match input {
            Ty::TypeParam(index, _) => self.current_fn_id
                .and_then(|id| self.fn_sigs.get(&id))
                .and_then(|sig| sig.generic_bounds.get(*index as usize))
                .and_then(|bounds| bounds.iter().find(|b| b.id == Some(id)))
                .map(|b| b.args.clone()),
            _ => coherence::unique_trait_args(self.hir, input, id, &self.active_type_param_bounds),
        };
        if let Some(known) = known.filter(|a| a.len() == bound.args.len()) {
            for (arg, ty) in bound.args.iter_mut().zip(known) {
                self.tctx.unify(arg, &ty);
                *arg = self.tctx.zonk(arg, false);
            }
        }
    }

    pub(crate) fn verify_trait_bounds(
        &mut self,
        callee_name: &str,
        generic_bounds: &[Vec<ResolvedBound>],
        g_vars: &[Ty],
        call_span: Span,
    ) {
        for (i, bounds) in generic_bounds.iter().enumerate() {
            let Some(raw_ty) = g_vars.get(i) else {
                continue;
            };
            if bounds.is_empty() {
                continue;
            }
            let input = self.tctx.zonk(raw_ty, false);
            let mut applied;
            let bounds = if bounds.iter().any(|b| !b.args.is_empty()) {
                applied = bounds.clone();
                for arg in applied.iter_mut().flat_map(|b| &mut b.args) {
                    *arg = self.tctx.zonk(&subst_ty(arg, g_vars), false);
                }
                for bound in &mut applied {
                    self.infer_bound_args(&input, bound);
                }
                &applied
            } else {
                bounds
            };
            if coherence::pending_input(&input)
                || bounds.iter().flat_map(|b| &b.args).any(coherence::pending_input)
            {
                self.deferred_bounds.push(DeferredBound {
                    callee: callee_name.to_owned(),
                    bounds: bounds.clone(),
                    input,
                    span: call_span,
                });
            } else {
                self.verify_resolved_bounds(callee_name, bounds, input, call_span);
            }
        }
    }

    fn verify_resolved_bounds(
        &mut self,
        callee_name: &str,
        bounds: &[ResolvedBound],
        concrete: Ty,
        call_span: Span,
    ) {
        if matches!(concrete, Ty::Error | Ty::Never | Ty::Infer(_)) {
            return;
        }
        for ResolvedBound { id: tid_opt, name: trait_name, span: bound_span, args } in bounds {
            let builtin_ord = tid_opt.is_none() && trait_name == "Ord";
            let builtin_copy = tid_opt.is_none() && trait_name == "Copy";
            if tid_opt.is_none() && !builtin_ord && !builtin_copy && trait_name != "Clone" {
                continue;
            }
            let satisfied = match &concrete {
                _ if builtin_copy => self.copy_proven(&concrete),
                Ty::TypeParam(index, _) if !args.is_empty() => self.current_fn_id
                    .and_then(|id| self.fn_sigs.get(&id))
                    .and_then(|sig| sig.generic_bounds.get(*index as usize))
                    .is_some_and(|bounds| bounds.iter().any(|b| b.id == *tid_opt && b.args == *args)),
                _ if !args.is_empty() => tid_opt.is_some_and(|id| {
                    coherence::find_matching_impl(
                        self.hir, &concrete, id, args, &self.active_type_param_bounds,
                    ).is_some()
                }),
                _ => coherence::type_satisfies_bound(
                    self.hir,
                    &concrete,
                    *tid_opt,
                    trait_name,
                    &self.active_type_param_bounds,
                ),
            };
            if !satisfied {
                let ty_disp = concrete.display(self.hir);
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "type `{ty_disp}` does not satisfy trait bound `{trait_name}` required by `{callee_name}`"
                    ))
                    .with_code("E0318")
                    .with_primary(call_span, format!("`{ty_disp}` does not implement `{trait_name}`"))
                    .with_secondary(*bound_span, format!("bound `{trait_name}` required here"))
                    .with_help(if builtin_ord {
                        "use an integer or bool key with a total order, or propagate the Ord bound".to_owned()
                    } else if builtin_copy {
                        "use a Copy value or propagate the Copy bound".to_owned()
                    } else {
                        format!("implement `impl {trait_name} for {ty_disp} {{ ... }}`")
                    }),
                );
            }
        }
    }

}

#[cfg(test)]
mod tests;
