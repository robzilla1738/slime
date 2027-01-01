use super::*;

impl<'a> LoanAnalyzer<'a> {
    pub(crate) fn collect_inner(&mut self, expr: &'a HirExpr) {
        match &expr.kind {
            HirExprKind::Block(b)
            | HirExprKind::Loop { body: b, .. }
            | HirExprKind::ComptimeFor { body: b, .. } => {
                self.collect_block(b);
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.collect_block(then_branch);
                if let Some(other) = else_branch {
                    self.collect_inner(other);
                }
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.collect_expr(cond);
                self.branches.begin();
                self.branch_depth += 1;
                self.collect_block(then_branch);
                self.finish_arm(then_branch.id, self.block_reaches_join(then_branch));
                if let Some(e) = else_branch {
                    self.collect_expr(e);
                    self.finish_arm(e.id, self.reaches_join(e));
                } else {
                    self.branches.finish_arm(&mut self.loans_by_local, true);
                }
                self.branch_depth -= 1;
                self.finish_branch(expr.id);
            }
            HirExprKind::While { cond, body, .. } => {
                self.collect_expr(cond);
                self.collect_block(body);
            }
            HirExprKind::For { binders, iter, body, .. } => {
                self.collect_expr(iter);
                let iter_loans = self.expr_loans(iter);
                let saved = self.name_to_local.mark();
                for (_, pat) in binders {
                    self.register_pat_names(pat);
                    self.bind_pat_loans(pat, iter_loans.clone());
                }
                self.collect_block(body);
                self.name_to_local.restore(saved);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.collect_expr(scrutinee);
                let sc_loans = self.expr_loans(scrutinee);
                self.branches.begin();
                self.branch_depth += 1;
                for arm in arms {
                    let saved = self.name_to_local.mark();
                    self.register_pat_names(&arm.pattern);
                    self.bind_pat_loans(&arm.pattern, sc_loans.clone());
                    if matches!(scrutinee.kind, HirExprKind::Index { .. }) {
                        let mut loans = Vec::new();
                        self.add_place_loan(scrutinee, false, scrutinee.span, &mut loans);
                        let mut bound = HashSet::new();
                        collect_pat_locals(&arm.pattern, &mut bound);
                        for id in bound {
                            if self.views.contains_key(&id) && self.local_types.get(&id).is_some_and(|t| !t.is_copy(self.hir)) {
                                let entry = self.loans_by_local.entry(id).or_default();
                                for loan in &loans {
                                    Self::push_loan(entry, loan.clone());
                                }
                            }
                        }
                    }
                    if let Some(g) = &arm.guard {
                        self.collect_expr(g);
                    }
                    self.collect_expr(&arm.body);
                    self.finish_arm(arm.body.id, self.reaches_join(&arm.body));
                    self.name_to_local.restore(saved);
                }
                self.branch_depth -= 1;
                self.finish_branch(expr.id);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.collect_expr(callee);
                for a in args {
                    self.collect_expr(&a.value);
                }
                self.check_call_participants_conflicts(None, args, expr.span);
                if let Some(Resolution::Def(did)) = callee_resolution(callee) {
                    if let Some(sig) = self.fn_sigs.get(did).cloned() {
                        self.apply_signature_storage(&sig, false, None, args, expr.span);
                    }
                } else {
                    let mut caps: Vec<LocalId> = Vec::new();
                    if let HirExprKind::Path {
                        res: Resolution::Local(clid),
                        ..
                    } = &callee.kind
                    {
                        if let Some((_, mut_caps)) = self.closure_captures.get(clid) {
                            for (cap, _) in mut_caps {
                                caps.push(*cap);
                            }
                        }
                    } else if let HirExprKind::Closure {
                        params,
                        body: callee_body,
                        ..
                    } = &callee.kind
                    {
                        let mut bound = HashSet::new();
                        for (_, pat, _) in params {
                            collect_pat_locals(pat, &mut bound);
                        }
                        let mut free = Vec::new();
                        crate::checker::collect_expr_mut_free_locals(
                            &|e| matches!(&e.kind, HirExprKind::MethodCall { base, .. }
                                if self.mut_access_exprs.contains(&base.id)),
                            callee_body,
                            &bound,
                            &mut free,
                        );
                        for (cap, _) in free {
                            caps.push(cap);
                        }
                    }
                    for cap in caps {
                        let root_ty =
                            self.local_types.get(&cap).cloned().unwrap_or(Ty::Error);
                        if !type_stores_view_loans(self.hir, &root_ty) {
                            continue;
                        }
                        for arg in args {
                            let ty =
                                self.expr_types.get(&arg.value.id).cloned().unwrap_or(Ty::Error);
                            if !contains_return_view_in(self.hir, &ty)
                                && (ty.is_copy(self.hir)
                                    || matches!(ty, Ty::Error | Ty::Never))
                            {
                                continue;
                            }
                            self.record_stored_loans_place(
                                PlacePath::local(cap),
                                &arg.value,
                                expr.span,
                            );
                        }
                    }
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                self.collect_expr(base);
                for a in args {
                    self.collect_expr(&a.value);
                }
                let base_is_mut = self.mut_access_exprs.contains(&base.id)
                    || resolve_method_def(
                        self.hir,
                        base,
                        method,
                        expr.id,
                        self.expr_types,
                        self.call_trait_ids,
                    )
                    .and_then(|mid| self.fn_sigs.get(&mid))
                    .is_some_and(|sig| {
                        sig.params
                            .first()
                            .is_some_and(|p| matches!(p.1, ParamMode::Mut | ParamMode::Take))
                    });
                self.check_call_participants_conflicts(Some((base, base_is_mut)), args, expr.span);
                if let Some(mid) = resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    self.expr_types,
                    self.call_trait_ids,
                ) {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        self.apply_signature_storage(&sig, true, Some(base), args, expr.span);
                    }
                } else {
                    let recv_ty = self.expr_types.get(&base.id).cloned().unwrap_or(Ty::Error);
                    for idx in builtin_stored_args(&recv_ty, method, args.len()) {
                        self.record_stored_loans(base, &args[idx].value, expr.span);
                    }
                    if method == "or_insert_with" {
                        let inner = match &recv_ty {
                            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                            other => other,
                        };
                        if matches!(inner, Ty::MapEntry(..)) {
                            if let Some(arg) = args.first() {
                                if let HirExprKind::Closure { body, .. } = &arg.value.kind {
                                    self.record_stored_loans(base, body, expr.span);
                                }
                            }
                        }
                    }
                    if method == "clear" {
                        self.record_clear_loans(base, expr.id);
                    }
                }
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.collect_expr(lhs);
                self.collect_expr(rhs);
            }
            HirExprKind::Closure { params, body: e, .. } => {
                let saved = self.name_to_local.mark();
                for (_, pat, _) in params {
                    self.register_pat_names(pat);
                }
                self.closure_depth += 1;
                self.collect_expr(e);
                self.closure_depth -= 1;
                self.name_to_local.restore(saved);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => self.collect_expr(e),
            HirExprKind::Index { base, index } => {
                self.collect_expr(base);
                self.collect_expr(index);
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.collect_expr(e);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_expr(e);
                }
                if let Some(r) = rest {
                    self.collect_expr(r);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_expr(k);
                    self.collect_expr(v);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.collect_expr(value);
                self.collect_expr(count);
            }
            HirExprKind::Provide { providers, body } => {
                for provider in providers {
                    self.collect_expr(provider);
                }
                self.collect_block(body);
            }
            HirExprKind::Assert { cond, message } => {
                self.collect_expr(cond);
                if let Some(msg) = message {
                    self.collect_expr(msg);
                }
            }
            HirExprKind::FormatString { parts } => {
                for part in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        self.collect_expr(expr);
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end) {
                    self.collect_expr(bound);
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                for arg in args.iter().flatten() {
                    self.collect_expr(&arg.value);
                }
            }
            HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Return(None)
            | HirExprKind::Break { value: None, .. } | HirExprKind::Continue { .. } | HirExprKind::Error => {}
        }
    }

    pub(crate) fn check_call_participants_conflicts(
        &mut self,
        receiver: Option<(&HirExpr, bool)>,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let mut participants: Vec<(&HirExpr, bool, Span, Vec<Loan>)> = Vec::new();
        let outgoing_loans = |expr: &HirExpr, is_mut: bool| {
            // A temporary view used to compute a Copy scalar ends before the
            // next argument. A mutable place remains borrowed for the call
            // even when its value has a Copy type.
            if is_mut || self.expr_types.get(&expr.id).is_some_and(|ty| {
                contains_return_view_in(self.hir, ty)
                    || (!ty.is_copy(self.hir) && !matches!(ty, Ty::Error | Ty::Never))
            }) {
                self.expr_loans(expr)
            } else {
                Vec::new()
            }
        };
        if let Some((base, is_mut)) = receiver {
            participants.push((base, is_mut, base.span, outgoing_loans(base, is_mut)));
        }
        for a in args {
            let is_mut = matches!(a.mode, ArgMode::Mut | ArgMode::Take)
                || self.move_access_exprs.contains(&a.value.id);
            participants.push((&a.value, is_mut, a.span, outgoing_loans(&a.value, is_mut)));
        }
        for i in 0..participants.len() {
            for j in (i + 1)..participants.len() {
                let (expr_i, mut_i, span_i, ref loans_i) = participants[i];
                let (expr_j, mut_j, span_j, ref loans_j) = participants[j];
                let mut found = false;

                // 1. Loan-vs-loan conflict (covers call-vs-call and view-vs-call).
                for li in loans_i {
                    for lj in loans_j {
                        if li.owner == lj.owner
                            && paths_overlap(&li.fields, &lj.fields)
                            && (li.mutable || lj.mutable)
                        {
                            self.emit_call_alias_diag(li.owner, span_j, span_i, call_span);
                            found = true;
                            break;
                        }
                    }
                    if found {
                        break;
                    }
                }
                if found {
                    continue;
                }

                // 2. Loan-vs-place conflict (covers receiver/arg aliasing a returned view).
                if let Some((root, fields)) = extract_place_path(expr_j) {
                    if loans_i
                        .iter()
                        .any(|l| l.owner == root && paths_overlap(&l.fields, &fields) && (mut_j || l.mutable))
                    {
                        self.emit_call_alias_diag(root, span_j, span_i, call_span);
                        continue;
                    }
                }
                if let Some((root, fields)) = extract_place_path(expr_i) {
                    if loans_j
                        .iter()
                        .any(|l| l.owner == root && paths_overlap(&l.fields, &fields) && (mut_i || l.mutable))
                    {
                        self.emit_call_alias_diag(root, span_i, span_j, call_span);
                    }
                }
            }
        }
    }

    pub(crate) fn emit_call_alias_diag(
        &mut self,
        owner: LocalId,
        conflict_span: Span,
        loan_span: Span,
        call_span: Span,
    ) {
        let owner_name = self.hir.local(owner).map_or("?", |l| l.name.as_str());
        self.diags.push(
            Diagnostic::error(format!(
                "cannot alias `{owner_name}` with a returned view of `{owner_name}` in the same call"
            ))
            .with_code("E0404")
            .with_primary(conflict_span, "conflicting access to borrowed owner")
            .with_secondary(loan_span, "returned view borrows the same owner here")
            .with_secondary(call_span, "overlapping borrows in call"),
        );
    }

    pub(crate) fn check_access_against_live(
        &mut self,
        owner: LocalId,
        fields: &[String],
        span: Span,
        access: Access,
        live: &Live,
    ) {
        if live.is_empty() || !self.loan_owners.contains(&owner) {
            return;
        }
        // Keep the same deterministic diagnostic order without allocating
        // and sorting every live slot on every access.
        let conflict = live.iter().filter_map(|&(holder, slot)| {
            if holder == owner {
                return None;
            }
            let loan = self.loans_by_local.get(&holder)?.iter().find(|loan| {
                (loan.slot == 0 || loan.slot == slot) && loan.owner == owner
                    && (access != Access::Read || loan.mutable) && paths_overlap(&loan.fields, fields)
            })?;
            Some((holder, slot, loan))
        }).min_by_key(|(holder, slot, _)| (holder.0, *slot));
        let Some((holder, _, loan)) = conflict else { return };
        if !self.emitted.insert((holder.0, span.start, span.end)) {
            return;
        }
        let holder_name = self.hir.local(holder).map_or("view", |l| l.name.as_str());
        let owner_name = self.hir.local(owner).map_or("?", |l| l.name.as_str());
        let verb = match access {
            Access::Move => "move",
            Access::Mutate => "mutate",
            Access::Read => "read",
        };
        let kind = if loan.mutable { "mutable view" } else { "borrowed view" };
        self.diags.push(
            Diagnostic::error(format!(
                "cannot {verb} `{owner_name}` while `{holder_name}` holds an active {kind} of `{owner_name}`"
            ))
            .with_code("E0404")
            .with_primary(span, format!("conflicting access to `{owner_name}` while `{holder_name}` is still live"))
            .with_secondary(loan.origin, format!("`{owner_name}` borrowed by `{holder_name}` here"))
            .with_help(format!("finish using `{holder_name}` before you {verb} `{owner_name}`")),
        );
    }

    pub(crate) fn mark_live(&self, live: &mut Live, id: LocalId, path: &[PlaceProj]) {
        if !self.loans_by_local.contains_key(&id) {
            return;
        }
        if let Some(view) = self.views.get(&id).filter(|v| !v.fields.is_empty()) {
            for (idx, field) in view.fields.iter().enumerate() {
                if view_fields::overlaps(&field.path, path) {
                    live.insert((id, idx as u32 + 1));
                }
            }
        } else {
            live.insert((id, 0));
        }
    }

    pub(crate) fn kill_live(&self, live: &mut Live, id: LocalId, path: &[PlaceProj]) {
        if let Some(view) = self.views.get(&id).filter(|v| !v.fields.is_empty()) {
            for (idx, field) in view.fields.iter().enumerate() {
                if field.replaced_by(path) {
                    live.remove(&(id, idx as u32 + 1));
                }
            }
        } else {
            live.remove(&(id, 0));
        }
    }

    pub(crate) fn walk_block(&mut self, block: &HirBlock, live: &mut Live, emit: bool) {
        if let Some(tail) = &block.tail {
            self.walk_expr(tail, live, emit);
        }
        for stmt in block.stmts.iter().rev() {
            self.walk_stmt(stmt, live, emit);
        }
    }

    pub(crate) fn walk_stmt(&mut self, stmt: &HirStmt, live: &mut Live, emit: bool) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                let mut bound = HashSet::new();
                collect_pat_locals(pattern, &mut bound);
                for lid in bound {
                    self.kill_live(live, lid, &[]);
                }
                if let Some(eb) = else_branch {
                    let mut elive = live.clone();
                    self.walk_block(eb, &mut elive, emit);
                    live.extend(elive);
                }
                self.walk_expr(init, live, emit);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if emit {
                    if let Some((root, fields)) = extract_place_path(target) {
                        self.check_access_against_live(root, &fields, target.span, Access::Mutate, live);
                    }
                }
                if !self.rewind.contains_key(&stmt.id) {
                    if let Some((root, path)) = view_fields::field_path(target).filter(|(_, path)| !path.is_empty()) {
                        self.mark_live(live, root, &path);
                    } else if let Some((root, _)) = extract_place_path(target) {
                        if !matches!(target.kind, HirExprKind::Path { .. }) { self.mark_live(live, root, &[]); }
                    }
                }
                if let Some(previous) = self.rewind.remove(&stmt.id) {
                    for (slot, loans) in previous {
                        let path = view_fields::field_path(target).map(|(_, path)| path).unwrap_or_default();
                        self.kill_live(live, slot, &path);
                        self.loans_by_local.insert(slot, loans);
                    }
                }
                self.walk_place_indices(target, live, emit);
                self.walk_expr(value, live, emit);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => self.walk_expr(expr, live, emit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    pub(crate) fn walk_place_indices(&mut self, target: &HirExpr, live: &mut Live, emit: bool) {
        match &target.kind {
            HirExprKind::Field { base, .. } => self.walk_place_indices(base, live, emit),
            HirExprKind::Index { base, index } => {
                self.walk_expr(index, live, emit);
                self.walk_place_indices(base, live, emit);
            }
            _ => {}
        }
    }

    pub(crate) fn walk_arguments(&mut self, args: &[HirCallArg], live: &mut Live, emit: bool) {
        for arg in args.iter().rev() {
            if emit && matches!(arg.mode, ArgMode::Mut | ArgMode::Take) {
                if let Some((root, fields)) = extract_place_path(&arg.value) {
                    // Use the same place span as the expression walk so an
                    // explicit mut argument reports the conflict only once.
                    self.check_access_against_live(root, &fields, arg.value.span, if arg.mode == ArgMode::Take { Access::Move } else { Access::Mutate }, live);
                }
            }
            self.walk_expr(&arg.value, live, emit);
        }
    }

    pub(crate) fn walk_expr(&mut self, expr: &HirExpr, live: &mut Live, emit: bool) {
        let outer = self.conditional_writes;
        self.conditional_writes |= may_skip_or_repeat(expr);
        self.walk_inner(expr, live, emit);
        if may_repeat(expr) {
            if let Some(entry) = self.joins.remove(&expr.id) {
                self.loans_by_local.extend(entry);
            }
        }
        self.conditional_writes = outer;
    }

    pub(crate) fn access(&self, expr: &HirExpr) -> Access {
        if self.move_access_exprs.contains(&expr.id) {
            Access::Move
        } else if self.mut_access_exprs.contains(&expr.id) {
            Access::Mutate
        } else {
            Access::Read
        }
    }

    pub(crate) fn walk_inner(&mut self, expr: &HirExpr, live: &mut Live, emit: bool) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if emit {
                    let access = self.access(expr);
                    self.check_access_against_live(*lid, &[], expr.span, access, live);
                }
                self.mark_live(live, *lid, &[]);
            }
            HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
                if let Some((root, fields)) = extract_place_path(expr) {
                    if emit {
                        let access = self.access(expr);
                        self.check_access_against_live(root, &fields, expr.span, access, live);
                    }
                    // The path records fields, but each subscript is also
                    // an evaluated expression and may use another live loan.
                    let path = view_fields::field_path(expr).map(|(_, path)| path).unwrap_or_default();
                    self.mark_live(live, root, &path);
                    self.walk_place_indices(expr, live, emit);
                    return;
                }
                if let HirExprKind::Index { index, .. } = &expr.kind {
                    self.walk_expr(index, live, emit);
                }
                self.walk_expr(base, live, emit);
            }
            HirExprKind::Block(b) | HirExprKind::ComptimeFor { body: b, .. } => {
                self.walk_block(b, live, emit);
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.walk_block(then_branch, live, emit);
                if let Some(other) = else_branch {
                    self.walk_expr(other, live, emit);
                }
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if let Some(input) = self.joins.remove(&expr.id) {
                    self.loans_by_local.extend(input);
                }
                let mut then_live = if self.block_reaches_join(then_branch) { live.clone() } else { HashSet::new() };
                self.rewind_loans(then_branch.id);
                self.walk_block(then_branch, &mut then_live, emit);
                let mut else_live = live.clone();
                if let Some(e) = else_branch {
                    if !self.reaches_join(e) {
                        else_live.clear();
                    }
                    self.rewind_loans(e.id);
                    self.walk_expr(e, &mut else_live, emit);
                }
                *live = then_live;
                live.extend(else_live);
                self.walk_expr(cond, live, emit);
            }
            HirExprKind::Match { scrutinee, arms } => {
                if let Some(input) = self.joins.remove(&expr.id) {
                    self.loans_by_local.extend(input);
                }
                let mut joined = HashSet::new();
                for arm in arms {
                    let mut arm_live = if self.reaches_join(&arm.body) { live.clone() } else { HashSet::new() };
                    self.rewind_loans(arm.body.id);
                    self.walk_expr(&arm.body, &mut arm_live, emit);
                    if let Some(g) = &arm.guard {
                        self.walk_expr(g, &mut arm_live, emit);
                    }
                    let mut bound = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut bound);
                    for lid in bound {
                        self.kill_live(&mut arm_live, lid, &[]);
                    }
                    joined.extend(arm_live);
                }
                *live = joined;
                self.walk_expr(scrutinee, live, emit);
            }
            HirExprKind::Loop { body, .. } => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                }
                *live = loop_live;
            }
            HirExprKind::While { cond, body, .. } => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    self.walk_expr(cond, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                    self.walk_expr(cond, &mut loop_live, true);
                }
                *live = loop_live;
            }
            HirExprKind::For { binders, iter, body, .. } => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                }
                // The iterable holds its loan throughout the loop. Item bindings
                // come into existence only after the iterable is evaluated.
                let mut bound = HashSet::new();
                for (_, pattern) in binders {
                    collect_pat_locals(pattern, &mut bound);
                }
                for local in bound {
                    self.kill_live(&mut loop_live, local, &[]);
                }
                *live = loop_live;
                self.walk_expr(iter, live, emit);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.walk_arguments(args, live, emit);
                self.walk_expr(callee, live, emit);
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                self.walk_arguments(args, live, emit);
                let base_is_mut = self.mut_access_exprs.contains(&base.id)
                    || resolve_method_def(
                        self.hir,
                        base,
                        method,
                        expr.id,
                        self.expr_types,
                        self.call_trait_ids,
                    )
                    .and_then(|mid| self.fn_sigs.get(&mid))
                    .is_some_and(|sig| sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut));
                if emit && base_is_mut {
                    if let Some((root, fields)) = extract_place_path(base) {
                        self.check_access_against_live(root, &fields, base.span, Access::Mutate, live);
                    }
                }
                self.walk_expr(base, live, emit);
                if let Some(previous) = self.rewind.remove(&expr.id) {
                    for (slot, loans) in previous {
                        self.loans_by_local.insert(slot, loans);
                    }
                }
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.walk_expr(rhs, live, emit);
                self.walk_expr(lhs, live, emit);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Closure { body: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => self.walk_expr(e, live, emit),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es.iter().rev() {
                    self.walk_expr(e, live, emit);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                if let Some(r) = rest {
                    self.walk_expr(r, live, emit);
                }
                for (_, e, _) in fields.iter().rev() {
                    self.walk_expr(e, live, emit);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries.iter().rev() {
                    self.walk_expr(v, live, emit);
                    self.walk_expr(k, live, emit);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.walk_expr(count, live, emit);
                self.walk_expr(value, live, emit);
            }
            HirExprKind::Provide { providers, body } => {
                self.walk_block(body, live, emit);
                for provider in providers.iter().rev() {
                    self.walk_expr(provider, live, emit);
                }
            }
            HirExprKind::Assert { cond, message } => {
                if let Some(msg) = message {
                    self.walk_expr(msg, live, emit);
                }
                self.walk_expr(cond, live, emit);
            }
            HirExprKind::FormatString { parts } => {
                for part in parts.iter().rev() {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        self.walk_expr(expr, live, emit);
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end).rev() {
                    self.walk_expr(bound, live, emit);
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                if let Some(args) = args {
                    self.walk_arguments(args, live, emit);
                }
            }
            HirExprKind::FieldProject { base, .. } => self.walk_expr(base, live, emit),
            HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Return(None)
            | HirExprKind::Break { value: None, .. } | HirExprKind::Continue { .. } | HirExprKind::Error => {}
        }
    }
}

pub(crate) fn collect_pat_locals(pat: &HirPattern, out: &mut HashSet<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            out.insert(*local);
            if let Some(sub) = subpattern {
                collect_pat_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::TupleStruct { fields: ps, .. } => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            slime_hir::HirEnumPatPayload::Unit => {}
            slime_hir::HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        out.insert(lid);
                    }
                    if let Some(p) = &f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(lid) = f.shorthand_local {
                    out.insert(lid);
                }
                if let Some(p) = &f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        _ => {}
    }
}
