use super::*;


impl Checker<'_> {
    pub(crate) fn check_for(
        &mut self,
        label: Option<&str>,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        for_span: Span,
    ) -> Ty {
        let allow_gen = matches!(iter.kind, HirExprKind::Call { .. }).then_some(iter.id);
        let prev_allow_gen = self.allow_generator_call_id;
        self.allow_generator_call_id = allow_gen;
        let iter_ty = self.check_expr(iter, None);
        self.allow_generator_call_id = prev_allow_gen;
        let iter_res = match self.tctx.resolve(&iter_ty) {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let mut pushed_mut_iter = false;

        let iter_place = match &iter.kind {
            HirExprKind::MethodCall { base, method, args, .. }
                if method == "iter"
                    && args.is_empty()
                    && matches!(iter_res, Ty::Iter(_)) =>
            {
                base.as_ref()
            }
            _ => iter,
        };
        if matches!(iter_res, Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String | Ty::Iter(_)) {
            if let Some((mutable, _)) = binders.first() {
                if *mutable && (binders.len() > 1 || matches!(iter_res, Ty::String | Ty::Set(_) | Ty::Iter(_))) {
                    self.diagnostics.push(Diagnostic::error("cannot mutate a collection key, index or UTF-8 byte")
                        .with_code("E0405").with_primary(for_span, "read-only binding"));
                }
            }
            if binders.iter().any(|(m, _)| *m) && !self.place_root_local(iter_place)
                .is_some_and(|id| self.hir.local(id).is_some_and(|l| l.is_mut)) {
                self.diagnostics.push(Diagnostic::error("mutable iteration requires a mutable collection")
                    .with_code("E0405").with_primary(iter.span, "read-only collection"));
            }
            if let Some(place) = self.extract_place_path(iter_place) {
                self.active_mut_iters.push(ActiveMutIter { place, binder: "collection".into(), for_span });
                pushed_mut_iter = true;
            }
        }
        let saved_scope = self.in_scope_locals.len();
        match (&iter_res, binders.len()) {
            (Ty::Table(elem), 2) => {
                self.bind_pattern(&binders[0].1, &Ty::Id(elem.clone()));
                self.bind_pattern(&binders[1].1, elem);
                if binders[1].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[1].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Table(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
                if binders[0].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[0].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Columns(elem), 2) => {
                self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                self.bind_pattern(&binders[1].1, elem);
                if binders[1].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[1].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Columns(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
                if binders[0].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[0].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Iter(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
            }
            (Ty::Iter(elem), n) => {
                if let Ty::Tuple(ts) = self.tctx.resolve(elem) {
                    if ts.len() == n {
                        for ((_, pat), t) in binders.iter().zip(ts.iter()) {
                            self.bind_pattern(pat, t);
                        }
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error(format!("expected {} tuple binding(s), got {n}", ts.len()))
                                .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
                        );
                    }
                } else if n == 2 {
                    self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                    self.bind_pattern(&binders[1].1, elem);
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("expected one iterator element binding")
                            .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
                    );
                }
            }
            (Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem), n) => {
                if n > 1 {
                    if let Ty::Tuple(ts) = self.tctx.resolve(elem) {
                        for ((_, pat), t) in binders.iter().zip(ts.iter()) {
                            self.bind_pattern(pat, t);
                        }
                    } else if n == 2 {
                        self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                        self.bind_pattern(&binders[1].1, elem);
                    } else {
                        self.diagnostics.push(Diagnostic::error("expected one value or an index and value")
                            .with_code("E0322").with_primary(for_span, "invalid loop bindings"));
                    }
                } else if let Some((_, pat)) = binders.first() {
                    self.bind_pattern(pat, elem);
                }
            }
            (Ty::Str | Ty::String, 1) if !binders[0].0 => {
                self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::U8));
            }
            (Ty::Range(elem) | Ty::Option(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
            }
            (Ty::Set(k), 1) => self.bind_pattern(&binders[0].1, k),
            (Ty::Set(_), _) => self.diagnostics.push(
                Diagnostic::error("expected one set key")
                    .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
            ),
            (Ty::Map(k, v), 2) => {
                self.bind_pattern(&binders[0].1, k);
                self.bind_pattern(&binders[1].1, v);
            }
            (Ty::Map(k, v), 1)
                if matches!(&binders[0].1.kind, HirPatternKind::Tuple(ps) if ps.len() == 2) =>
            {
                if let HirPatternKind::Tuple(ps) = &binders[0].1.kind {
                    self.bind_pattern(&ps[0], k);
                    self.bind_pattern(&ps[1], v);
                }
            }
            (Ty::Named(did, sargs), n) => {
                if let Some((elem, borrows_self)) = self.user_iter_next_elem(*did, sargs) {
                    if !borrows_self {
                        self.mark_moved_if_non_copy(iter, &iter_res);
                    }
                    let elem_res = self.tctx.resolve(&elem);
                    if n == 1 {
                        self.bind_pattern(&binders[0].1, &elem);
                    } else if let Ty::Tuple(ts) = &elem_res {
                        if ts.len() == n {
                            for ((_, pat), t) in binders.iter().zip(ts.iter()) {
                                self.bind_pattern(pat, t);
                            }
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!("expected {} tuple binding(s), got {n}", ts.len()))
                                    .with_code("E0322")
                                    .with_primary(for_span, "invalid loop bindings"),
                            );
                        }
                    } else if n == 2 {
                        self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                        self.bind_pattern(&binders[1].1, &elem);
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("expected one iterator element binding")
                                .with_code("E0322")
                                .with_primary(for_span, "invalid loop bindings"),
                        );
                    }
                    if borrows_self {
                        if let Some(place) = self.extract_place_path(iter_place) {
                            let binder = binders
                                .last()
                                .and_then(|(_, p)| pattern_name(p))
                                .unwrap_or("item")
                                .to_owned();
                            self.active_mut_iters.push(ActiveMutIter {
                                place: place.clone(),
                                binder,
                                for_span,
                            });
                            pushed_mut_iter = true;
                            for (_, pat) in binders {
                                self.record_borrowed_view_pattern(pat, std::slice::from_ref(&place), None);
                            }
                        }
                    }
                } else if !matches!(iter_res, Ty::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "cannot iterate over value of type `{}`",
                            iter_res.display(self.hir)
                        ))
                        .with_code("E0322")
                        .with_primary(iter.span, "type does not implement `Iterator` (`fn next(mut self) -> Option<T>`)"),
                    );
                    let err = Ty::Error;
                    for (_, pat) in binders {
                        self.bind_pattern(pat, &err);
                    }
                }
            }
            (Ty::Error | Ty::Infer(_), _) => {
                let err = if matches!(iter_res, Ty::Error) {
                    Ty::Error
                } else {
                    self.tctx.fresh(InferKind::General)
                };
                for (_, pat) in binders {
                    self.bind_pattern(pat, &err);
                }
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot iterate over value of type `{}`",
                        iter_res.display(self.hir)
                    ))
                    .with_code("E0322")
                    .with_primary(iter.span, "expected a range, collection, slice, or iterator"),
                );
                for (_, pat) in binders {
                    self.bind_pattern(pat, &Ty::Error);
                }
            }
        }

        // A loop binding copies a view descriptor from the iterable. Keep
        // every possible element owner, just as for a dynamic index.
        let iter_sources = self.view_sources(iter_place);
        if !iter_sources.is_empty() || self.is_static_view_expr(iter_place) {
            for (_, pat) in binders {
                self.record_borrowed_view_pattern(pat, &iter_sources, None);
            }
        }
        let mut iter_aliases = views::storage_place_paths(
            self.hir,
            iter_place,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in &mut iter_aliases {
            place.projs.push(PlaceProj::Index(None));
        }
        if !iter_aliases.is_empty() {
            for (_, pat) in binders {
                self.record_pattern_view_aliases(pat, &iter_aliases, true);
            }
        }
        self.loops.push(LoopEntry::new(label.map(str::to_owned), None, saved_scope));
        let _ = self.check_block(body, Some(&Ty::Unit));
        self.finish_loop();
        self.in_scope_locals.truncate(saved_scope);
        if pushed_mut_iter {
            let _ = self.active_mut_iters.pop();
        }
        Ty::Unit
    }

    fn user_iter_next_elem(&self, did: DefId, sargs: &[Ty]) -> Option<(Ty, bool)> {
        let mid = self
            .hir
            .all_trait_impl_methods
            .get(&(did, "next".to_owned()))
            .and_then(|cands| {
                cands
                    .iter()
                    .find(|c| {
                        self.hir
                            .traits
                            .get(&c.trait_id)
                            .is_some_and(|t| matches!(t.name.as_str(), "Iterator" | "LendingIterator"))
                    })
                    .map(|c| c.fn_id)
            })
            .or_else(|| self.hir.inherent_methods.get(&(did, "next".to_owned())).copied())?;
        let hfn = self.hir.fns.get(&mid)?;
        if hfn.params.len() != 1 || !hfn.params[0].is_self {
            return None;
        }
        let sig = self.fn_sigs.get(&mid)?;
        let ret = subst_ty(&sig.ret, sargs);
        let Ty::Option(elem) = self.tctx.resolve(&ret) else {
            return None;
        };
        let borrows_self = sig.return_loans.shared_mask & 1 != 0
            || sig.return_loans.mut_mask & 1 != 0
            || views::contains_return_view_in(self.hir, &elem);
        Some((*elem, borrows_self))
    }

    pub(crate) fn check_mut_iter_structural_op(&mut self, base: &HirExpr, method: &str, method_span: Span) {
        let is_structural = matches!(
            method,
            "remove"
                | "swap_remove"
                | "insert"
                | "try_insert"
                | "clear"
                | "reserve"
                | "retain_mut"
                | "retain_id_mut"
                | "push"
                | "push_str"
                | "push_scalar"
                | "pop"
                | "next"
        );
        if !is_structural {
            return;
        }
        let Some(place) = self.extract_place_path(base) else {
            return;
        };
        if let Some(iter) = self
            .active_mut_iters
            .iter()
            .find(|it| it.place.overlaps(&place))
        {
            let name = place.display(self.hir);
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "Cannot call `{method}` on `{name}` during mutable iteration."
                ))
                .with_code("E0403")
                .with_primary(
                    method_span,
                    format!("table is exclusively borrowed by loop iterator `{}`", iter.binder),
                )
                .with_secondary(iter.for_span, "mutable iteration started here")
                .with_help(format!(
                    "use `{name}.retain_mut(|mut {}| ...)` to filter in place, or collect IDs into a buffer and remove them after the loop.",
                    iter.binder
                )),
            );
        }
    }

}

pub(crate) fn hir_fn_has_yield(hir: &HirModule, did: DefId) -> bool {
    hir.fns
        .get(&did)
        .and_then(|f| f.body.as_ref())
        .is_some_and(block_has_yield)
}

fn block_has_yield(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, else_branch, .. } => {
            expr_has_yield(init) || else_branch.as_deref().is_some_and(block_has_yield)
        }
        HirStmtKind::Assign { value, .. } => expr_has_yield(value),
        HirStmtKind::Expr { expr, .. } => expr_has_yield(expr),
        HirStmtKind::Defer { body, .. } | HirStmtKind::ErrDefer { body, .. } => expr_has_yield(body),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(expr_has_yield)
}

fn expr_has_yield(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Yield(_) => true,
        HirExprKind::Block(b)
        | HirExprKind::Loop { body: b, .. }
        | HirExprKind::ComptimeFor { body: b, .. }
        | HirExprKind::Provide { body: b, .. } => block_has_yield(b),
        HirExprKind::If { cond, then_branch, else_branch } => {
            expr_has_yield(cond)
                || block_has_yield(then_branch)
                || else_branch.as_deref().is_some_and(expr_has_yield)
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            block_has_yield(then_branch)
                || else_branch.as_deref().is_some_and(expr_has_yield)
        }
        HirExprKind::While { cond, body, .. } => expr_has_yield(cond) || block_has_yield(body),
        HirExprKind::For { iter, body, .. } => expr_has_yield(iter) || block_has_yield(body),
        HirExprKind::Match { scrutinee, arms } => {
            expr_has_yield(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_has_yield) || expr_has_yield(&a.body)
                })
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            expr_has_yield(lhs) || expr_has_yield(rhs)
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. } => expr_has_yield(e),
        HirExprKind::Call { callee, args, .. } => {
            expr_has_yield(callee) || args.iter().any(|a| expr_has_yield(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_has_yield(base) || args.iter().any(|a| expr_has_yield(&a.value))
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_has_yield),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_has_yield(e))
                || rest.as_deref().is_some_and(expr_has_yield)
        }
        HirExprKind::MapLit(ps) => ps.iter().any(|(k, v)| expr_has_yield(k) || expr_has_yield(v)),
        HirExprKind::ArrayRepeat { value, count, .. } => {
            expr_has_yield(value) || expr_has_yield(count)
        }
        HirExprKind::Assert { cond, message } => {
            expr_has_yield(cond) || message.as_deref().is_some_and(expr_has_yield)
        }
        HirExprKind::Closure { .. }
        | HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::EnumShorthand { .. }
        | HirExprKind::Range { .. }
        | HirExprKind::FormatString { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => false,
    }
}

#[cfg(test)]
mod tests;
