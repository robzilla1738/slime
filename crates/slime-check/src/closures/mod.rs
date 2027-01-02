use super::*;

pub(crate) fn collect_pat_locals(pat: &HirPattern, out: &mut HashSet<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            out.insert(*local);
            if let Some(inner) = subpattern {
                collect_pat_locals(inner, out);
            }
        }
        HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) | HirPatternKind::Tuple(ps) | HirPatternKind::TupleStruct { fields: ps, .. } => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(lid) = f.shorthand_local {
                    out.insert(lid);
                }
                if let Some(ref p) = f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            HirEnumPatPayload::Unit => {}
            HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        out.insert(lid);
                    }
                    if let Some(ref p) = f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        _ => {}
    }
}

pub(crate) fn collect_block_free_locals(
    block: &HirBlock,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    let mut local_bound = bound.clone();
    for s in &block.stmts {
        match &s.kind {
            HirStmtKind::Let { pattern, init, else_branch, .. } => {
                collect_expr_free_locals(init, &local_bound, out);
                if let Some(block) = else_branch { collect_block_free_locals(block, &local_bound, out); }
                collect_pat_locals(pattern, &mut local_bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_expr_free_locals(target, &local_bound, out);
                collect_expr_free_locals(value, &local_bound, out);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_expr_free_locals(expr, &local_bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(ref t) = block.tail {
        collect_expr_free_locals(t, &local_bound, out);
    }
}

pub(crate) fn collect_expr_free_locals(
    expr: &HirExpr,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if !bound.contains(lid) {
                out.push((*lid, expr.span));
            }
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_expr_free_locals(e, bound, out),
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_free_locals(s, bound, out);
            }
            if let Some(e) = end {
                collect_expr_free_locals(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_expr_free_locals(value, bound, out);
            collect_expr_free_locals(count, bound, out);
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for arg in args {
                collect_expr_free_locals(&arg.value, bound, out);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_expr_free_locals(k, bound, out);
                collect_expr_free_locals(v, bound, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_free_locals(p, bound, out);
            }
            collect_block_free_locals(body, bound, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_expr_free_locals(inner, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut nb = bound.clone();
            nb.insert(*binder);
            collect_block_free_locals(body, &nb, out);
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            collect_block_free_locals(then_branch, bound, out);
            if let Some(other) = else_branch {
                collect_expr_free_locals(other, bound, out);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_free_locals(lhs, bound, out);
            collect_expr_free_locals(rhs, bound, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_expr_free_locals(callee, bound, out);
            for a in args {
                collect_expr_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_expr_free_locals(base, bound, out);
            for a in args {
                collect_expr_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_free_locals(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_free_locals(e, bound, out);
            }
            if let Some(r) = rest {
                collect_expr_free_locals(r, bound, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => collect_block_free_locals(b, bound, out),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_free_locals(cond, bound, out);
            collect_block_free_locals(then_branch, bound, out);
            if let Some(eb) = else_branch {
                collect_expr_free_locals(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_expr_free_locals(cond, bound, out);
            collect_block_free_locals(body, bound, out);
        }
        HirExprKind::For {
            binders,
            iter,
            body,
            ..
        } => {
            collect_expr_free_locals(iter, bound, out);
            let mut nb = bound.clone();
            for (_, p) in binders {
                collect_pat_locals(p, &mut nb);
            }
            collect_block_free_locals(body, &nb, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_expr_free_locals(scrutinee, bound, out);
            for a in arms {
                let mut nb = bound.clone();
                collect_pat_locals(&a.pattern, &mut nb);
                if let Some(ref g) = a.guard {
                    collect_expr_free_locals(g, &nb, out);
                }
                collect_expr_free_locals(&a.body, &nb, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut nb = bound.clone();
            for (_, p, _) in params {
                collect_pat_locals(p, &mut nb);
            }
            collect_expr_free_locals(body, &nb, out);
        }
        HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => {
            collect_expr_free_locals(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_expr_free_locals(cond, bound, out);
            if let Some(m) = message {
                collect_expr_free_locals(m, bound, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn place_root_in_expr(e: &HirExpr) -> Option<(LocalId, Span)> {
    match &e.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => Some((*lid, e.span)),
        HirExprKind::Field { base, .. }
        | HirExprKind::FieldProject { base, .. }
        | HirExprKind::Index { base, .. } => {
            place_root_in_expr(base)
        }
        _ => None,
    }
}

pub(crate) fn collect_block_mut_free_locals(
    is_mut: &dyn Fn(&HirExpr) -> bool,
    block: &HirBlock,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    let mut b = bound.clone();
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                collect_expr_mut_free_locals(is_mut, init, &b, out);
                if let Some(eb) = else_branch {
                    collect_block_mut_free_locals(is_mut, eb, &b, out);
                }
                collect_pat_locals(pattern, &mut b);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some((lid, sp)) = place_root_in_expr(target) {
                    if !b.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                        out.push((lid, sp));
                    }
                }
                collect_expr_mut_free_locals(is_mut, target, &b, out);
                collect_expr_mut_free_locals(is_mut, value, &b, out);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_expr_mut_free_locals(is_mut, expr, &b, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_mut_free_locals(is_mut, tail, &b, out);
    }
}

pub(crate) fn collect_expr_mut_free_locals(
    is_mut: &dyn Fn(&HirExpr) -> bool,
    expr: &HirExpr,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    match &expr.kind {
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_expr_mut_free_locals(is_mut, e, bound, out),
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_mut_free_locals(is_mut, s, bound, out);
            }
            if let Some(e) = end {
                collect_expr_mut_free_locals(is_mut, e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_expr_mut_free_locals(is_mut, value, bound, out);
            collect_expr_mut_free_locals(is_mut, count, bound, out);
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for arg in args {
                collect_expr_mut_free_locals(is_mut, &arg.value, bound, out);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_expr_mut_free_locals(is_mut, k, bound, out);
                collect_expr_mut_free_locals(is_mut, v, bound, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_mut_free_locals(is_mut, p, bound, out);
            }
            collect_block_mut_free_locals(is_mut, body, bound, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_expr_mut_free_locals(is_mut, inner, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut nb = bound.clone();
            nb.insert(*binder);
            collect_block_mut_free_locals(is_mut, body, &nb, out);
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            collect_block_mut_free_locals(is_mut, then_branch, bound, out);
            if let Some(other) = else_branch {
                collect_expr_mut_free_locals(is_mut, other, bound, out);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_mut_free_locals(is_mut, lhs, bound, out);
            collect_expr_mut_free_locals(is_mut, rhs, bound, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_expr_mut_free_locals(is_mut, callee, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                        if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                            out.push((lid, sp));
                        }
                    }
                }
                collect_expr_mut_free_locals(is_mut, &a.value, bound, out);
            }
        }
        HirExprKind::MethodCall {
            base, method, args, ..
        } => {
            if is_mut(expr) || is_builtin_mutating_method(method) {
                if let Some((lid, sp)) = place_root_in_expr(base) {
                    if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                        out.push((lid, sp));
                    }
                }
            }
            collect_expr_mut_free_locals(is_mut, base, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                        if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                            out.push((lid, sp));
                        }
                    }
                }
                collect_expr_mut_free_locals(is_mut, &a.value, bound, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_mut_free_locals(is_mut, e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_mut_free_locals(is_mut, e, bound, out);
            }
            if let Some(r) = rest {
                collect_expr_mut_free_locals(is_mut, r, bound, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            collect_block_mut_free_locals(is_mut, b, bound, out)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_mut_free_locals(is_mut, cond, bound, out);
            collect_block_mut_free_locals(is_mut, then_branch, bound, out);
            if let Some(eb) = else_branch {
                collect_expr_mut_free_locals(is_mut, eb, bound, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_expr_mut_free_locals(is_mut, cond, bound, out);
            collect_block_mut_free_locals(is_mut, body, bound, out);
        }
        HirExprKind::For {
            binders,
            iter,
            body,
            ..
        } => {
            collect_expr_mut_free_locals(is_mut, iter, bound, out);
            let mut nb = bound.clone();
            for (_, p) in binders {
                collect_pat_locals(p, &mut nb);
            }
            collect_block_mut_free_locals(is_mut, body, &nb, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_expr_mut_free_locals(is_mut, scrutinee, bound, out);
            for a in arms {
                let mut nb = bound.clone();
                collect_pat_locals(&a.pattern, &mut nb);
                if let Some(ref g) = a.guard {
                    collect_expr_mut_free_locals(is_mut, g, &nb, out);
                }
                collect_expr_mut_free_locals(is_mut, &a.body, &nb, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut nb = bound.clone();
            for (_, p, _) in params {
                collect_pat_locals(p, &mut nb);
            }
            collect_expr_mut_free_locals(is_mut, body, &nb, out);
        }
        HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => {
            collect_expr_mut_free_locals(is_mut, e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_expr_mut_free_locals(is_mut, cond, bound, out);
            if let Some(m) = message {
                collect_expr_mut_free_locals(is_mut, m, bound, out);
            }
        }
        _ => {}
    }
}


impl Checker<'_> {
    pub(crate) fn is_mut_receiver(&self, expr: &HirExpr) -> bool {
        matches!(&expr.kind, HirExprKind::MethodCall { base, .. }
            if self.mut_access_exprs.contains(&base.id))
    }

    pub(crate) fn check_closure(
        &mut self,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ann: Option<&HirType>,
        body: &HirExpr,
        expected: Option<&Ty>,
        borrowed_caps: bool,
    ) -> Ty {
        let exp_closure_kind = expected.and_then(|e| match self.tctx.resolve(e) {
            Ty::Closure { kind, .. } => Some(kind),
            _ => None,
        });
        let exp_fn = expected.and_then(|e| match self.tctx.resolve(e) {
            Ty::Fn { params, ret, needs } => Some((params, *ret, needs)),
            Ty::Closure { params, ret, needs, .. } => Some((params, *ret, needs)),
            _ => None,
        });
        let saved_scope = self.in_scope_locals.len();
        let mut param_tys = Vec::new();
        for (i, (mode, pat, ann)) in params.iter().enumerate() {
            let pty = if let Some(t) = ann {
                self.lower_hir_type(t)
            } else if let Some((ref eps, _, _)) = exp_fn {
                eps.get(i)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
            } else {
                self.tctx.fresh(InferKind::General)
            };
            self.bind_pattern(pat, &pty);
            param_tys.push((*mode, pty));
        }
        let exp_ret = ret_ann
            .map(|r| self.lower_hir_type(r))
            .or_else(|| exp_fn.as_ref().map(|(_, r, _)| r.clone()));
        let ret_hint = exp_ret
            .clone()
            .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
        let outer_ret = self.cur_ret_ty.replace(ret_hint.clone());
        let outer_loops = std::mem::take(&mut self.loops);
        let outer_defers = std::mem::take(&mut self.defer_scopes);
        let outer_in_test = std::mem::replace(&mut self.in_test, false);
        let outer_task = self.task_body;
        self.task_body = outer_task.filter(|&id| id == body.id);
        self.closure_depth += 1;
        let body_ty = self.check_expr(body, exp_ret.as_ref());
        self.closure_depth -= 1;
        self.task_body = outer_task;
        self.in_test = outer_in_test;
        self.defer_scopes = outer_defers;
        self.loops = outer_loops;
        self.cur_ret_ty = outer_ret;
        self.in_scope_locals.truncate(saved_scope);
        let ret_ty = if let Some(ref er) = exp_ret {
            let _ = self.tctx.unify_coerce(&body_ty, er);
            er.clone()
        } else {
            let _ = self.tctx.unify_coerce(&body_ty, &ret_hint);
            ret_hint
        };
        if let Some(kind) = exp_closure_kind {
            let mut bound = HashSet::new();
            for (_, pat, _) in params {
                collect_pat_locals(pat, &mut bound);
            }
            let mut mut_caps_set = HashSet::new();
            let mut mut_caps = Vec::new();
            collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut mut_caps);
            for (lid, _) in &mut_caps {
                mut_caps_set.insert(*lid);
            }
            if kind == crate::ty::ClosureKind::Fn {
                if let Some((lid, cap_span)) = mut_caps.first() {
                    let cname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`Fn` closure cannot mutably capture `{cname}`"
                        ))
                        .with_code("E0405")
                        .with_primary(*cap_span, "use `FnMut(...)` for mutable captures"),
                    );
                }
            }
            // Stored/returned `Fn`/`FnMut`/`FnOnce` closures pack captures into their heap
            // environment (`t10::lower_closure_value`). Mark non-Copy captures and mutably
            // captured bindings (even Copy) moved so later reads fail with E0407 instead
            // of observing a stale snapshot or causing UAF/double-free.
            // Inline closures passed directly to a borrowed `Fn`/`FnMut` parameter live
            // strictly for that call and borrow their captures instead of moving them.
            if !(borrowed_caps && kind != crate::ty::ClosureKind::FnOnce) {
                let mut all_caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut all_caps);
                let mut seen_moved = HashSet::new();
                for (lid, cap_span) in all_caps {
                    if !seen_moved.insert(lid) || self.moved_locals.contains_key(&lid) {
                        continue;
                    }
                    let Some(lty) = self.local_types.get(&lid).cloned() else {
                        continue;
                    };
                    let zonked = self.tctx.zonk(&lty, true);
                    let is_mut_cap = kind != crate::ty::ClosureKind::Fn && mut_caps_set.contains(&lid);
                    if is_mut_cap
                        || (!matches!(
                            zonked,
                            Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::Fn { .. } | Ty::Error | Ty::Infer(_)
                        ) && !self.copy_proven(&zonked))
                    {
                        self.invalidate_borrowed_views(lid, cap_span);
                        self.moved_locals.insert(lid, cap_span);
                    }
                }
            }
            let cty = Ty::Closure {
                kind,
                params: param_tys,
                ret: Box::new(ret_ty),
                needs: exp_fn.map(|(_, _, ns)| ns).unwrap_or_default(),
            };
            self.reject_t10_in_restricted_fn(&cty, body.span);
            return cty;
        }
        Ty::Fn {
            params: param_tys,
            ret: Box::new(ret_ty),
            needs: Vec::new(),
        }
    }

    /// A closure that mutably captures a view-storing container may store a
    /// view argument into it. The call signature is a mutable receiver.
    pub(crate) fn record_closure_call_storage(
        &mut self,
        callee: &HirExpr,
        args: &[HirCallArg],
        span: Span,
    ) {
        let mut caps: Vec<LocalId> = Vec::new();
        match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Local(clid),
                ..
            } => {
                if let Some((_, mut_caps)) = self.closure_captures.get(clid) {
                    for (lid, _) in mut_caps {
                        if !caps.contains(lid) {
                            caps.push(*lid);
                        }
                    }
                }
            }
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut free = Vec::new();
                collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut free);
                for (lid, _) in free {
                    if !caps.contains(&lid) {
                        caps.push(lid);
                    }
                }
            }
            _ => {}
        }
        for cap in caps {
            let root_ty = self.local_types.get(&cap).cloned().unwrap_or(Ty::Error);
            if !views::type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            for arg in args {
                let ty = self.expr_types.get(&arg.value.id).cloned().unwrap_or(Ty::Error);
                let has_view = views::contains_return_view_in(self.hir, &ty);
                if !has_view && (ty.is_copy(self.hir) || matches!(ty, Ty::Error | Ty::Never)) {
                    continue;
                }
                self.record_stored_view_place(PlacePath::local(cap), &arg.value, span);
            }
        }
    }

    pub(crate) fn record_escaping_closure_let(&mut self, pattern: &HirPattern, init: &HirExpr) {
        if let (HirPatternKind::Tuple(ps), HirExprKind::Tuple(es)) = (&pattern.kind, &init.kind) {
            if ps.len() == es.len() {
                for (p, e) in ps.iter().zip(es.iter()) {
                    self.record_escaping_closure_let(p, e);
                }
                return;
            }
        }
        let mut caps = Vec::new();
        self.collect_escaping_closure_caps(init, &mut caps);
        if caps.is_empty() {
            return;
        }
        let mut bound = HashSet::new();
        collect_pat_locals(pattern, &mut bound);
        for lid in bound {
            let may_hold_fn = self
                .local_types
                .get(&lid)
                .map_or(true, |t| ty_may_contain_fn(&self.tctx.zonk(t, false)));
            if may_hold_fn {
                self.escaping_closure_locals.insert(lid, caps.clone());
            }
        }
    }

    pub(crate) fn record_closure_captures_let(&mut self, pattern: &HirPattern, init: &HirExpr) {
        let HirPatternKind::Binding { local, .. } = &pattern.kind else {
            return;
        };
        let entry = match &init.kind {
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut mut_caps);
                let mut extra_caps = Vec::new();
                let mut extra_mut = Vec::new();
                for &(cid, _) in &caps {
                    if let Some((cc, cm)) = self.closure_captures.get(&cid) {
                        extra_caps.extend(cc.iter().copied());
                        extra_mut.extend(cm.iter().copied());
                    }
                }
                caps.extend(extra_caps);
                mut_caps.extend(extra_mut);
                (!caps.is_empty() || !mut_caps.is_empty()).then_some((caps, mut_caps))
            }
            HirExprKind::Path {
                segments,
                res: Resolution::Local(src),
            } if segments.len() == 1 => self.closure_captures.get(src).cloned(),
            _ => None,
        };
        if let Some(pair) = entry {
            self.closure_captures.insert(*local, pair);
        }
    }

    pub(crate) fn check_closure_var_exclusivity(&mut self, body: &HirBlock) {
        let mut live = HashSet::new();
        self.walk_closure_block(body, &mut live, true);
    }

    pub(crate) fn closure_capture_aliases_access(
        &self,
        accessed: LocalId,
        captured: LocalId,
        access_is_mut: bool,
    ) -> bool {
        if accessed == captured {
            return true;
        }
        let holder = self
            .local_types
            .get(&captured)
            .map(|ty| self.tctx.resolve(ty))
            .is_some_and(|ty| match ty {
                Ty::View(inner) | Ty::MutView(inner) => matches!(
                    self.tctx.resolve(&inner),
                    Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::Table(_) | Ty::Columns(_)
                ),
                Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::Table(_) | Ty::Columns(_) => true,
                _ => false,
            });
        if holder && !access_is_mut {
            // Reading a source while a closure mutates a container that holds
            // view descriptors does not touch the source bytes.
            return false;
        }
        self.views_alias(accessed, captured)
    }

    pub(crate) fn check_local_against_live_closures(
        &mut self,
        lid: LocalId,
        span: Span,
        is_mut: bool,
        live_after: &HashSet<LocalId>,
    ) {
        let mut live_sorted: Vec<LocalId> = live_after.iter().copied().collect();
        live_sorted.sort_by_key(|l| l.0);
        for clid in live_sorted {
            if clid == lid {
                continue;
            }
            let Some((caps, mut_caps)) = self.closure_captures.get(&clid) else {
                continue;
            };
            if let Some(&(_, cap_span)) = mut_caps
                .iter()
                .find(|(c, _)| self.closure_capture_aliases_access(lid, *c, is_mut))
            {
                let cname = self.hir.local(clid).map(|l| l.name.as_str()).unwrap_or("closure");
                let vname = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "Law of Exclusivity violation: cannot access `{vname}` while closure `{cname}` holds an active mutable capture of `{vname}`"
                    ))
                    .with_code("E0404")
                    .with_primary(span, format!("conflicting access to `{vname}` while `{cname}` is still live"))
                    .with_secondary(cap_span, format!("`{vname}` mutably captured by `{cname}` here"))
                    .with_help(format!("finish calling `{cname}` before reading or modifying `{vname}`")),
                );
                return;
            }
            if is_mut {
                if let Some(&(cap_id, cap_span)) = caps.iter().find(|(c, _)| self.views_alias(lid, *c)) {
                    let is_copy_cap = self
                        .local_types
                        .get(&cap_id)
                        .is_some_and(|t| self.tctx.zonk(t, true).is_copy(self.hir));
                    if !is_copy_cap {
                        let cname = self.hir.local(clid).map(|l| l.name.as_str()).unwrap_or("closure");
                        let vname = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: cannot mutate `{vname}` while closure `{cname}` holds an active borrow of `{vname}`"
                            ))
                            .with_code("E0404")
                            .with_primary(span, format!("conflicting mutation of `{vname}` while `{cname}` is still live"))
                            .with_secondary(cap_span, format!("`{vname}` borrowed by `{cname}` here"))
                            .with_help(format!("finish calling `{cname}` before modifying `{vname}`")),
                        );
                        return;
                    }
                }
            }
        }
    }

    pub(crate) fn walk_closure_block(
        &mut self,
        block: &HirBlock,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        if let Some(tail) = &block.tail {
            self.walk_closure_expr(tail, live, emit);
        }
        for stmt in block.stmts.iter().rev() {
            self.walk_closure_stmt(stmt, live, emit);
        }
    }

    pub(crate) fn walk_closure_stmt(
        &mut self,
        stmt: &HirStmt,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                    live.remove(local);
                }
                if let Some(eb) = else_branch {
                    let mut elive = live.clone();
                    self.walk_closure_block(eb, &mut elive, emit);
                    live.extend(elive);
                }
                if !matches!(init.kind, HirExprKind::Closure { .. }) {
                    self.walk_closure_expr(init, live, emit);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some(root) = self.place_root_local(target) {
                    if emit {
                        self.check_local_against_live_closures(root, target.span, true, live);
                    }
                }
                if let HirExprKind::Index { index, .. } = &target.kind {
                    self.walk_closure_expr(index, live, emit);
                }
                self.walk_closure_expr(value, live, emit);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => self.walk_closure_expr(expr, live, emit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    pub(crate) fn walk_closure_expr(
        &mut self,
        expr: &HirExpr,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if emit {
                    let is_mut = self.mut_access_exprs.contains(&expr.id)
                        || self.move_access_exprs.contains(&expr.id);
                    self.check_local_against_live_closures(*lid, expr.span, is_mut, live);
                }
                if self.closure_captures.contains_key(lid) {
                    live.insert(*lid);
                }
            }
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut mut_caps);
                if emit {
                    for (cid, cspan) in caps {
                        let is_mut = mut_caps.iter().any(|(m, _)| *m == cid);
                        self.check_local_against_live_closures(cid, cspan, is_mut, live);
                    }
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(clid),
                } = &callee.kind
                {
                    if segments.len() == 1 && self.closure_captures.contains_key(clid) {
                        live.insert(*clid);
                    }
                }
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
                self.walk_closure_expr(callee, live, emit);
            }
            HirExprKind::MethodCall { base, args, .. } => {
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
                if emit
                    && (self.mut_access_exprs.contains(&base.id)
                        || self.move_access_exprs.contains(&base.id))
                {
                    if let Some(root) = self.place_root_local(base) {
                        self.check_local_against_live_closures(root, base.span, true, live);
                    }
                }
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Field { base, .. }
            | HirExprKind::Unary { expr: base, .. }
            | HirExprKind::Try(base)
            | HirExprKind::TypeApply { expr: base, .. } => {
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Index { base, index } => {
                self.walk_closure_expr(index, live, emit);
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.walk_closure_expr(rhs, live, emit);
                self.walk_closure_expr(lhs, live, emit);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let mut tlive = live.clone();
                self.walk_closure_block(then_branch, &mut tlive, emit);
                let mut elive = live.clone();
                if let Some(eb) = else_branch {
                    self.walk_closure_expr(eb, &mut elive, emit);
                }
                live.clear();
                live.extend(tlive);
                live.extend(elive);
                self.walk_closure_expr(cond, live, emit);
            }
            HirExprKind::Match { scrutinee, arms } => {
                let mut joined = HashSet::new();
                for arm in arms {
                    let mut alive = live.clone();
                    self.walk_closure_expr(&arm.body, &mut alive, emit);
                    if let Some(g) = &arm.guard {
                        self.walk_closure_expr(g, &mut alive, emit);
                    }
                    joined.extend(alive);
                }
                *live = joined;
                self.walk_closure_expr(scrutinee, live, emit);
            }
            HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => {
                self.walk_closure_block(b, live, emit);
            }
            HirExprKind::While { cond, body, .. } => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut iter = cur.clone();
                    self.walk_closure_block(body, &mut iter, false);
                    self.walk_closure_expr(cond, &mut iter, false);
                    iter.extend(after.iter().copied());
                    cur = iter;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                    self.walk_closure_expr(cond, &mut body_live, true);
                }
                *live = cur;
            }
            HirExprKind::Loop { body, .. } => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut iter = cur.clone();
                    self.walk_closure_block(body, &mut iter, false);
                    iter.extend(after.iter().copied());
                    cur = iter;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                }
                *live = cur;
            }
            HirExprKind::For { iter, body, .. } => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut il = cur.clone();
                    self.walk_closure_block(body, &mut il, false);
                    il.extend(after.iter().copied());
                    cur = il;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                }
                *live = cur;
                self.walk_closure_expr(iter, live, emit);
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es.iter().rev() {
                    self.walk_closure_expr(e, live, emit);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries.iter().rev() {
                    self.walk_closure_expr(v, live, emit);
                    self.walk_closure_expr(k, live, emit);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.walk_closure_expr(count, live, emit);
                self.walk_closure_expr(value, live, emit);
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                if let Some(r) = rest {
                    self.walk_closure_expr(r, live, emit);
                }
                for (_, e, _) in fields.iter().rev() {
                    self.walk_closure_expr(e, live, emit);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(e) = end {
                    self.walk_closure_expr(e, live, emit);
                }
                if let Some(s) = start {
                    self.walk_closure_expr(s, live, emit);
                }
            }
            HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => {
                self.walk_closure_expr(e, live, emit);
            }
            HirExprKind::Assert { cond, message } => {
                if let Some(m) = message {
                    self.walk_closure_expr(m, live, emit);
                }
                self.walk_closure_expr(cond, live, emit);
            }
            HirExprKind::FieldProject { base, .. } => {
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::FormatString { parts } => {
                for p in parts.iter().rev() {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.walk_closure_expr(inner, live, emit);
                    }
                }
            }
            HirExprKind::ComptimeFor { body, .. } => {
                self.walk_closure_block(body, live, emit);
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.walk_closure_block(then_branch, live, emit);
                if let Some(other) = else_branch {
                    self.walk_closure_expr(other, live, emit);
                }
            }
            HirExprKind::Literal(_)
            | HirExprKind::Path { .. }
            | HirExprKind::EnumShorthand { args: None, .. }
            | HirExprKind::Return(None)
            | HirExprKind::Break { value: None, .. }
            | HirExprKind::Continue { .. }
            | HirExprKind::Error => {}
        }
    }

    pub(crate) fn collect_escaping_closure_caps(&self, expr: &HirExpr, out: &mut Vec<(LocalId, Span)>) {
        match &expr.kind {
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut mut_caps);
                if let Some(&hit) = mut_caps.first().or_else(|| caps.first()) {
                    out.push(hit);
                }
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                if let Some(caps) = self.escaping_closure_locals.get(lid) {
                    out.extend(caps.iter().copied());
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_escaping_closure_caps(tail, out);
                }
                if let Some(other) = else_branch {
                    self.collect_escaping_closure_caps(other, out);
                }
            }
            HirExprKind::Block(block) | HirExprKind::Provide { body: block, .. } => {
                if let Some(tail) = &block.tail {
                    self.collect_escaping_closure_caps(tail, out);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_escaping_closure_caps(&arm.body, out);
                }
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.collect_escaping_closure_caps(e, out);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => {
                self.collect_escaping_closure_caps(value, out);
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_escaping_closure_caps(e, out);
                }
                if let Some(r) = rest {
                    self.collect_escaping_closure_caps(r, out);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    self.collect_escaping_closure_caps(&a.value, out);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                let mut inner = callee.as_ref();
                while let HirExprKind::TypeApply { expr, .. } = &inner.kind {
                    inner = expr.as_ref();
                }
                if matches!(
                    &inner.kind,
                    HirExprKind::Path {
                        res: Resolution::Variant(..)
                            | Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err),
                        ..
                    }
                ) {
                    for a in args {
                        self.collect_escaping_closure_caps(&a.value, out);
                    }
                }
            }
            HirExprKind::Field { base, .. }
            | HirExprKind::Index { base, .. }
            | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_escaping_closure_caps(base, out);
            }
            _ => {}
        }
    }

}

#[cfg(test)]
mod tests;

impl CheckResult {
    /// Reuse the same scope and assignment analysis during MIR lowering.
    /// Reconstruct method modes from the checked receiver and resolved traits.
    pub fn mutable_captures(&self, hir: &HirModule, body: &HirExpr, bound: &[LocalId]) -> Vec<LocalId> {
        let mut captures = Vec::new();
        let receiver = |call: &HirExpr| {
            let HirExprKind::MethodCall { base, method, .. } = &call.kind else { return false };
            views::resolve_method_def(hir, base, method, call.id, &self.expr_types, &self.call_trait_ids)
                .and_then(|id| hir.fns.get(&id))
                .and_then(|function| function.params.first())
                .is_some_and(|p| p.name == "self" && p.mode == ParamMode::Mut)
        };
        collect_expr_mut_free_locals(&receiver, body, &bound.iter().copied().collect(), &mut captures);
        captures.into_iter().map(|(local, _)| local).collect()
    }
}
