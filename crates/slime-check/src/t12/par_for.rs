use super::*;

impl Checker<'_> {
    /// Checks a contextual `par for x in iter { body }` deterministic binary-tree reduction.
    pub(in crate::checker) fn check_par_for(&mut self, for_expr: &HirExpr, call_span: Span) -> Ty {
        self.reject_tasks_with_gpu_state(call_span);
        let HirExprKind::For { binders, iter, body, .. } = &for_expr.kind else {
            self.diagnostics.push(
                Diagnostic::error("`par` must be followed by a `for` loop")
                    .with_code("E0424")
                    .with_primary(call_span, "expected `par for x in slice { ... }`"),
            );
            return Ty::Error;
        };
        let elem_ty = if matches!(&iter.kind, HirExprKind::Range { start: Some(_), end: Some(_), .. }) {
            let HirExprKind::Range { start: Some(s), end: Some(e), .. } = &iter.kind else {
                unreachable!()
            };
            let sr = self.check_expr(s, None);
            let er = self.check_expr(e, None);
            let st = self.tctx.zonk(&sr, true);
            let et = self.tctx.zonk(&er, true);
            if matches!(st, Ty::Int(_)) { st } else { et }
        } else {
            let raw_iter_ty = self.check_expr(iter, None);
            let iter_ty = self.tctx.zonk(&raw_iter_ty, true);
            match iter_ty {
                Ty::Array(e, _) | Ty::Slice(e) | Ty::VecList(e) => *e,
                Ty::ColumnsView { elem, .. } => *elem,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`par for` requires a range, slice, array, Vec, or columns view, found `{}`",
                            iter_ty.display(self.hir)
                        ))
                        .with_code("E0301")
                        .with_primary(iter.span, "expected parallelizable sequence"),
                    );
                    Ty::Error
                }
            }
        };
        let mut bound = HashSet::new();
        let mut idx_local = None;
        let is_range = matches!(&iter.kind, HirExprKind::Range { start: Some(_), end: Some(_), .. });
        for (i, (_, pat)) in binders.iter().enumerate() {
            let pty = if binders.len() == 2 && i == 0 {
                Ty::Int(IntTy::Usize)
            } else {
                elem_ty.clone()
            };
            if (is_range && binders.len() == 1 && i == 0) || (binders.len() == 2 && i == 0) {
                if let slime_hir::HirPatternKind::Binding { local, .. } = &pat.kind {
                    idx_local = Some(*local);
                }
            }
            self.bind_pattern(pat, &pty);
            collect_pat_locals(pat, &mut bound);
        }
        let body_expr = HirExpr {
            id: for_expr.id,
            kind: HirExprKind::Block(body.clone()),
            span: body.span,
        };
        let mut muts = Vec::new();
        collect_expr_mut_free_locals(&body_expr, &bound, &mut muts);
        let mut disjoint_writes: Vec<(LocalId, Span)> = Vec::new();
        if !muts.is_empty() {
            let mut analysis = ParDisjointAnalysis {
                idx_local,
                targets: Vec::new(),
                invalid: None,
            };
            if idx_local.is_some() {
                analysis.visit_block(body, &bound, false);
                analysis.verify_uses_in_block(body, &bound, false);
            }
            if let Some((lid, sp, reason)) = analysis.invalid {
                let lname = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`par for` body cannot mutate outer local `{lname}` ({reason})"
                    ))
                    .with_code("E0421")
                    .with_primary(sp, "return the element contribution from the body or write strictly to `out[i]` using the loop index"),
                );
            } else if analysis.targets.is_empty() {
                let (lid, sp) = muts[0];
                let lname = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`par for` body cannot mutate outer local `{lname}`"
                    ))
                    .with_code("E0421")
                    .with_primary(sp, "return the element contribution from the body for deterministic reduction"),
                );
            } else {
                // Verify each mutated target is a supported sequence whose element type is Send/Sync.
                for &(lid, sp) in &analysis.targets {
                    let lname = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                    let Some(raw_ty) = self.local_types.get(&lid).map(|t| self.tctx.zonk(t, true)) else {
                        continue;
                    };
                    let elem = match &raw_ty {
                        Ty::VecList(e) | Ty::Slice(e) | Ty::Array(e, _) => Some(e.as_ref()),
                        Ty::MutView(inner) => match inner.as_ref() {
                            Ty::Slice(e) | Ty::VecList(e) | Ty::Array(e, _) => Some(e.as_ref()),
                            _ => None,
                        },
                        _ => None,
                    };
                    let Some(elem_ty) = elem else {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`par for` body cannot mutate outer local `{lname}` (disjoint writes require a Vec, slice, or array)"
                            ))
                            .with_code("E0421")
                            .with_primary(sp, "expected indexable mutable buffer"),
                        );
                        continue;
                    };
                    let why = self
                        .hir
                        .linear_handle_reason(elem_ty)
                        .or_else(|| self.check_boundary(elem_ty, Boundary::Scoped, sp))
                        .or_else(|| {
                            (!elem_ty.is_copy(self.hir)).then(|| {
                                format!(
                                    "disjoint `par for` writes require `@copy` elements without owned handles, found `{}`",
                                    elem_ty.display(self.hir)
                                )
                            })
                        });
                    if let Some(why) = why {
                        self.diagnostics.push(
                            Diagnostic::error(format!("`par for` cannot write `{lname}` ({why})"))
                                .with_code("E0422")
                                .with_primary(sp, "element type is not safe to share across worker threads"),
                        );
                    }
                    disjoint_writes.push((lid, sp));
                }
            }
        }
        let mut free = Vec::new();
        collect_expr_free_locals(&body_expr, &bound, &mut free);
        let mut iter_free = Vec::new();
        if !is_range {
            collect_expr_free_locals(iter, &HashSet::new(), &mut iter_free);
        }
        let write_ids: HashSet<LocalId> = disjoint_writes.iter().map(|(id, _)| *id).collect();
        let report_alias = |diags: &mut slime_diagnostics::DiagnosticBag, hir: &HirModule, w_id: LocalId, w_sp: Span, o_id: LocalId| {
            let wname = hir.local(w_id).map_or("?", |l| l.name.as_str());
            let oname = hir.local(o_id).map_or("?", |l| l.name.as_str());
            diags.push(
                Diagnostic::error(format!(
                    "`par for` disjoint write to `{wname}` may alias `{oname}`"
                ))
                .with_code("E0421")
                .with_primary(w_sp, "prove written and captured buffers do not overlap"),
            );
        };
        // Reject any aliasing between a disjoint write target and any other captured local
        // or (for sequence loops) the iterated source itself.
        for &(w_id, w_sp) in &disjoint_writes {
            let w_sources = self.borrowed_views.get(&w_id).map(|i| i.sources.as_slice()).unwrap_or(&[]);
            for &(o_id, _) in &iter_free {
                let o_sources = self.borrowed_views.get(&o_id).map(|i| i.sources.as_slice()).unwrap_or(&[]);
                let aliases = o_id == w_id
                    || w_sources.iter().any(|s| s.root == o_id)
                    || o_sources.iter().any(|s| s.root == w_id)
                    || w_sources.iter().any(|ws| o_sources.iter().any(|os| ws.overlaps(os)));
                if aliases {
                    report_alias(&mut self.diagnostics, self.hir, w_id, w_sp, o_id);
                }
            }
            for &(o_id, _) in &free {
                if o_id == w_id {
                    continue;
                }
                let o_sources = self.borrowed_views.get(&o_id).map(|i| i.sources.as_slice()).unwrap_or(&[]);
                let aliases = w_sources.iter().any(|s| s.root == o_id)
                    || o_sources.iter().any(|s| s.root == w_id)
                    || w_sources.iter().any(|ws| o_sources.iter().any(|os| ws.overlaps(os)));
                if aliases {
                    report_alias(&mut self.diagnostics, self.hir, w_id, w_sp, o_id);
                }
            }
        }
        for (lid, sp) in free {
            if write_ids.contains(&lid) {
                continue;
            }
            if let Some(ty) = self.local_types.get(&lid).map(|t| self.tctx.zonk(t, true)) {
                let why = self
                    .hir
                    .linear_handle_reason(&ty)
                    .or_else(|| self.check_boundary(&ty, Boundary::Scoped, sp));
                if let Some(why) = why {
                    let lname = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!("`par for` cannot capture `{lname}` ({why})"))
                            .with_code("E0422")
                            .with_primary(sp, "not safe to share across worker threads"),
                    );
                }
            }
        }
        let saved_caps = std::mem::take(&mut self.active_caps);
        let res_ty = self.check_block(body, None);
        self.active_caps = saved_caps;
        let z = self.tctx.zonk(&res_ty, true);
        if !disjoint_writes.is_empty() && z != Ty::Unit && z != Ty::Error {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`par for` with disjoint writes must return `()`, found `{}`",
                    z.display(self.hir)
                ))
                .with_code("E0301")
                .with_primary(body.span, "separate disjoint writes from reduction values"),
            );
        } else if z != Ty::Unit && !matches!(z, Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Error) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`par for` reduction currently requires numeric or `bool` result, found `{}`",
                    z.display(self.hir)
                ))
                .with_code("E0301")
                .with_primary(body.span, "expected numeric reduction value"),
            );
        }
        z
    }
}

fn is_local_path(e: &HirExpr) -> Option<LocalId> {
    match &e.kind {
        HirExprKind::Path {
            res: slime_hir::Resolution::Local(lid),
            ..
        } => Some(*lid),
        _ => None,
    }
}

struct ParDisjointAnalysis {
    idx_local: Option<LocalId>,
    targets: Vec<(LocalId, Span)>,
    invalid: Option<(LocalId, Span, &'static str)>,
}

impl ParDisjointAnalysis {
    fn reject(&mut self, lid: LocalId, span: Span, reason: &'static str) {
        if self.invalid.is_none() {
            self.invalid = Some((lid, span, reason));
        }
    }

    fn is_disjoint_index(&self, e: &HirExpr, idx_shadowed: bool, bound: &HashSet<LocalId>) -> Option<(LocalId, Span)> {
        let idx_id = self.idx_local?;
        if idx_shadowed {
            return None;
        }
        let HirExprKind::Index { base, index } = &e.kind else {
            return None;
        };
        let base_id = is_local_path(base)?;
        if bound.contains(&base_id) {
            return None;
        }
        if is_local_path(index) == Some(idx_id) {
            Some((base_id, base.span))
        } else {
            None
        }
    }

    fn visit_block(&mut self, block: &HirBlock, bound: &HashSet<LocalId>, mut idx_shadowed: bool) {
        let mut nb = bound.clone();
        for stmt in &block.stmts {
            if self.invalid.is_some() {
                return;
            }
            match &stmt.kind {
                HirStmtKind::Let { pattern, init, else_branch, .. } => {
                    self.visit_expr(init, &nb, idx_shadowed);
                    if let Some(eb) = else_branch {
                        self.visit_block(eb, &nb, idx_shadowed);
                    }
                    let mut newly = HashSet::new();
                    collect_pat_locals(pattern, &mut newly);
                    if self.idx_local.is_some_and(|id| newly.contains(&id)) {
                        idx_shadowed = true;
                    }
                    nb.extend(newly);
                }
                HirStmtKind::Assign { target, value, .. } => {
                    if let Some((base_id, sp)) = self.is_disjoint_index(target, idx_shadowed, &nb) {
                        if !self.targets.iter().any(|(id, _)| *id == base_id) {
                            self.targets.push((base_id, sp));
                        }
                        self.visit_expr(value, &nb, idx_shadowed);
                    } else {
                        if let Some((lid, sp)) = place_root_in_expr(target) {
                            if self.idx_local == Some(lid) && !idx_shadowed {
                                self.reject(lid, sp, "loop index cannot be mutated");
                            } else if !nb.contains(&lid) {
                                self.reject(lid, sp, "only direct writes `out[i] = ...` keyed by the loop index are proved disjoint");
                            }
                        }
                        self.visit_expr(target, &nb, idx_shadowed);
                        self.visit_expr(value, &nb, idx_shadowed);
                    }
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.visit_expr(expr, &nb, idx_shadowed),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.visit_expr(tail, &nb, idx_shadowed);
        }
    }

    fn visit_expr(&mut self, expr: &HirExpr, bound: &HashSet<LocalId>, idx_shadowed: bool) {
        if self.invalid.is_some() {
            return;
        }
        match &expr.kind {
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Yield(e)
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. } => self.visit_expr(e, bound, idx_shadowed),
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                self.visit_expr(lhs, bound, idx_shadowed);
                self.visit_expr(rhs, bound, idx_shadowed);
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start { self.visit_expr(s, bound, idx_shadowed); }
                if let Some(e) = end { self.visit_expr(e, bound, idx_shadowed); }
            }
            HirExprKind::Call { callee, args, .. } => {
                self.visit_expr(callee, bound, idx_shadowed);
                for a in args {
                    if a.mode == slime_syntax::ast::ArgMode::Mut {
                        if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                            if !bound.contains(&lid) {
                                self.reject(lid, sp, "mutable call arguments cannot be proved disjoint");
                            }
                        }
                    }
                    self.visit_expr(&a.value, bound, idx_shadowed);
                }
            }
            HirExprKind::MethodCall { base, method, args, .. } => {
                if is_builtin_mutating_method(method) {
                    if let Some((lid, sp)) = place_root_in_expr(base) {
                        if !bound.contains(&lid) {
                            self.reject(lid, sp, "mutating method calls cannot be proved disjoint");
                        }
                    }
                }
                self.visit_expr(base, bound, idx_shadowed);
                for a in args {
                    if a.mode == slime_syntax::ast::ArgMode::Mut {
                        if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                            if !bound.contains(&lid) {
                                self.reject(lid, sp, "mutable call arguments cannot be proved disjoint");
                            }
                        }
                    }
                    self.visit_expr(&a.value, bound, idx_shadowed);
                }
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es { self.visit_expr(e, bound, idx_shadowed); }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields { self.visit_expr(e, bound, idx_shadowed); }
                if let Some(r) = rest { self.visit_expr(r, bound, idx_shadowed); }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.visit_expr(k, bound, idx_shadowed);
                    self.visit_expr(v, bound, idx_shadowed);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.visit_expr(inner, bound, idx_shadowed);
                    }
                }
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.visit_block(b, bound, idx_shadowed),
            HirExprKind::If { cond, then_branch, else_branch } => {
                self.visit_expr(cond, bound, idx_shadowed);
                self.visit_block(then_branch, bound, idx_shadowed);
                if let Some(eb) = else_branch { self.visit_expr(eb, bound, idx_shadowed); }
            }
            HirExprKind::While { cond, body, .. } => {
                self.visit_expr(cond, bound, idx_shadowed);
                self.visit_block(body, bound, idx_shadowed);
            }
            HirExprKind::For { binders, iter, body, .. } => {
                self.visit_expr(iter, bound, idx_shadowed);
                let mut nb = bound.clone();
                let mut sh = idx_shadowed;
                for (_, p) in binders {
                    let mut newly = HashSet::new();
                    collect_pat_locals(p, &mut newly);
                    if self.idx_local.is_some_and(|id| newly.contains(&id)) {
                        sh = true;
                    }
                    nb.extend(newly);
                }
                self.visit_block(body, &nb, sh);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.visit_expr(scrutinee, bound, idx_shadowed);
                for arm in arms {
                    let mut nb = bound.clone();
                    let mut newly = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut newly);
                    let sh = idx_shadowed || self.idx_local.is_some_and(|id| newly.contains(&id));
                    nb.extend(newly);
                    if let Some(g) = &arm.guard { self.visit_expr(g, &nb, sh); }
                    self.visit_expr(&arm.body, &nb, sh);
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.visit_expr(cond, bound, idx_shadowed);
                if let Some(m) = message { self.visit_expr(m, bound, idx_shadowed); }
            }
            HirExprKind::Closure { body, .. } => self.visit_expr(body, bound, true),
            HirExprKind::Provide { providers, body } => {
                for p in providers { self.visit_expr(p, bound, idx_shadowed); }
                self.visit_block(body, bound, idx_shadowed);
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args { self.visit_expr(&a.value, bound, idx_shadowed); }
            }
            HirExprKind::ComptimeFor { binder, body, .. } => {
                let mut nb = bound.clone();
                nb.insert(*binder);
                self.visit_block(body, &nb, idx_shadowed || self.idx_local == Some(*binder));
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.visit_block(then_branch, bound, idx_shadowed);
                if let Some(other) = else_branch {
                    self.visit_expr(other, bound, idx_shadowed);
                }
            }
            _ => {}
        }
    }

    fn verify_uses_in_block(&mut self, block: &HirBlock, bound: &HashSet<LocalId>, mut idx_shadowed: bool) {
        if self.targets.is_empty() || self.invalid.is_some() {
            return;
        }
        let mut nb = bound.clone();
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let { pattern, init, else_branch, .. } => {
                    self.verify_uses_in_expr(init, &nb, idx_shadowed);
                    if let Some(eb) = else_branch {
                        self.verify_uses_in_block(eb, &nb, idx_shadowed);
                    }
                    let mut newly = HashSet::new();
                    collect_pat_locals(pattern, &mut newly);
                    if self.idx_local.is_some_and(|id| newly.contains(&id)) {
                        idx_shadowed = true;
                    }
                    nb.extend(newly);
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.verify_uses_in_expr(target, &nb, idx_shadowed);
                    self.verify_uses_in_expr(value, &nb, idx_shadowed);
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.verify_uses_in_expr(expr, &nb, idx_shadowed),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.verify_uses_in_expr(tail, &nb, idx_shadowed);
        }
    }

    fn verify_uses_in_expr(&mut self, expr: &HirExpr, bound: &HashSet<LocalId>, idx_shadowed: bool) {
        if self.invalid.is_some() {
            return;
        }
        if let HirExprKind::Index { base, index } = &expr.kind {
            if let Some(lid) = is_local_path(base) {
                if !bound.contains(&lid) && self.targets.iter().any(|(t, _)| *t == lid) {
                    if self.is_disjoint_index(expr, idx_shadowed, bound).is_none() {
                        self.reject(lid, expr.span, "all accesses to a written buffer must use the unshadowed loop index");
                    }
                    self.verify_uses_in_expr(index, bound, idx_shadowed);
                    return;
                }
            }
        }
        if let Some(lid) = is_local_path(expr) {
            if !bound.contains(&lid) && self.targets.iter().any(|(t, _)| *t == lid) {
                self.reject(lid, expr.span, "written buffer cannot escape or be accessed except as `out[i]`");
                return;
            }
        }
        match &expr.kind {
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Yield(e)
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. } => self.verify_uses_in_expr(e, bound, idx_shadowed),
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                self.verify_uses_in_expr(lhs, bound, idx_shadowed);
                self.verify_uses_in_expr(rhs, bound, idx_shadowed);
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start { self.verify_uses_in_expr(s, bound, idx_shadowed); }
                if let Some(e) = end { self.verify_uses_in_expr(e, bound, idx_shadowed); }
            }
            HirExprKind::Call { callee, args, .. } => {
                self.verify_uses_in_expr(callee, bound, idx_shadowed);
                for a in args { self.verify_uses_in_expr(&a.value, bound, idx_shadowed); }
            }
            HirExprKind::MethodCall { base, args, .. } => {
                self.verify_uses_in_expr(base, bound, idx_shadowed);
                for a in args { self.verify_uses_in_expr(&a.value, bound, idx_shadowed); }
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es { self.verify_uses_in_expr(e, bound, idx_shadowed); }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields { self.verify_uses_in_expr(e, bound, idx_shadowed); }
                if let Some(r) = rest { self.verify_uses_in_expr(r, bound, idx_shadowed); }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.verify_uses_in_expr(k, bound, idx_shadowed);
                    self.verify_uses_in_expr(v, bound, idx_shadowed);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.verify_uses_in_expr(inner, bound, idx_shadowed);
                    }
                }
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.verify_uses_in_block(b, bound, idx_shadowed),
            HirExprKind::If { cond, then_branch, else_branch } => {
                self.verify_uses_in_expr(cond, bound, idx_shadowed);
                self.verify_uses_in_block(then_branch, bound, idx_shadowed);
                if let Some(eb) = else_branch { self.verify_uses_in_expr(eb, bound, idx_shadowed); }
            }
            HirExprKind::While { cond, body, .. } => {
                self.verify_uses_in_expr(cond, bound, idx_shadowed);
                self.verify_uses_in_block(body, bound, idx_shadowed);
            }
            HirExprKind::For { binders, iter, body, .. } => {
                self.verify_uses_in_expr(iter, bound, idx_shadowed);
                let mut nb = bound.clone();
                let mut sh = idx_shadowed;
                for (_, p) in binders {
                    let mut newly = HashSet::new();
                    collect_pat_locals(p, &mut newly);
                    if self.idx_local.is_some_and(|id| newly.contains(&id)) {
                        sh = true;
                    }
                    nb.extend(newly);
                }
                self.verify_uses_in_block(body, &nb, sh);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.verify_uses_in_expr(scrutinee, bound, idx_shadowed);
                for arm in arms {
                    let mut nb = bound.clone();
                    let mut newly = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut newly);
                    let sh = idx_shadowed || self.idx_local.is_some_and(|id| newly.contains(&id));
                    nb.extend(newly);
                    if let Some(g) = &arm.guard { self.verify_uses_in_expr(g, &nb, sh); }
                    self.verify_uses_in_expr(&arm.body, &nb, sh);
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.verify_uses_in_expr(cond, bound, idx_shadowed);
                if let Some(m) = message { self.verify_uses_in_expr(m, bound, idx_shadowed); }
            }
            HirExprKind::Closure { body, .. } => self.verify_uses_in_expr(body, bound, true),
            HirExprKind::Provide { providers, body } => {
                for p in providers { self.verify_uses_in_expr(p, bound, idx_shadowed); }
                self.verify_uses_in_block(body, bound, idx_shadowed);
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args { self.verify_uses_in_expr(&a.value, bound, idx_shadowed); }
            }
            HirExprKind::ComptimeFor { binder, body, .. } => {
                let mut nb = bound.clone();
                nb.insert(*binder);
                self.verify_uses_in_block(body, &nb, idx_shadowed || self.idx_local == Some(*binder));
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.verify_uses_in_block(then_branch, bound, idx_shadowed);
                if let Some(other) = else_branch {
                    self.verify_uses_in_expr(other, bound, idx_shadowed);
                }
            }
            _ => {}
        }
    }
}
