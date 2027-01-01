use super::*;

impl<'a> LoanAnalyzer<'a> {
    pub(crate) fn register_pat_names(&mut self, pat: &'a HirPattern) {
        match &pat.kind {
            HirPatternKind::Binding { local, name, subpattern, .. } => {
                self.name_to_local.insert(name, *local);
                if let Some(sub) = subpattern {
                    self.register_pat_names(sub);
                }
            }
            HirPatternKind::Tuple(elems) | HirPatternKind::TupleStruct { fields: elems, .. } => {
                for e in elems {
                    self.register_pat_names(e);
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                slime_hir::HirEnumPatPayload::Unit => {}
                slime_hir::HirEnumPatPayload::Tuple(ps) => {
                    for p in ps {
                        self.register_pat_names(p);
                    }
                }
                slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(lid) = f.shorthand_local {
                            if let Some(loc) = self.hir.local(lid) {
                                self.name_to_local.insert(&loc.name, lid);
                            }
                        }
                        if let Some(p) = &f.pattern {
                            self.register_pat_names(p);
                        }
                    }
                }
            },
            HirPatternKind::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        if let Some(loc) = self.hir.local(lid) {
                            self.name_to_local.insert(&loc.name, lid);
                        }
                    }
                    if let Some(p) = &f.pattern {
                        self.register_pat_names(p);
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn binding_value_loans(&self, local: LocalId, loans: &[Loan]) -> Vec<Loan> {
        if self.views.get(&local).is_some_and(|v| !v.fields.is_empty()) {
            loans.to_vec()
        } else {
            loans.iter().cloned().map(|mut loan| {
                loan.slot = 0;
                loan
            }).collect()
        }
    }

    pub(crate) fn bind_pat_loans(&mut self, pat: &HirPattern, loans: Vec<Loan>) {
        match &pat.kind {
            HirPatternKind::Binding { local, subpattern, .. } => {
                let ty_holds_view = self
                    .local_types
                    .get(local)
                    .is_some_and(|t| contains_return_view_in(self.hir, t));
                if ty_holds_view {
                    let normalized = self.binding_value_loans(*local, &loans);
                    self.loans_by_local.insert(*local, normalized);
                }
                if let Some(sub) = subpattern {
                    self.bind_pat_loans(sub, loans);
                }
            }
            HirPatternKind::Tuple(elems) | HirPatternKind::TupleStruct { fields: elems, .. } => {
                for e in elems {
                    self.bind_pat_loans(e, loans.clone());
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                slime_hir::HirEnumPatPayload::Unit => {}
                slime_hir::HirEnumPatPayload::Tuple(ps) => {
                    for p in ps {
                        self.bind_pat_loans(p, loans.clone());
                    }
                }
                slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(lid) = f.shorthand_local {
                            if self.local_types.get(&lid).is_some_and(|t| contains_return_view_in(self.hir, t)) {
                                let normalized = self.binding_value_loans(lid, &loans);
                                self.loans_by_local.insert(lid, normalized);
                            }
                        }
                        if let Some(p) = &f.pattern {
                            self.bind_pat_loans(p, loans.clone());
                        }
                    }
                }
            },
            HirPatternKind::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        if self.local_types.get(&lid).is_some_and(|t| contains_return_view_in(self.hir, t)) {
                            let normalized = self.binding_value_loans(lid, &loans);
                            self.loans_by_local.insert(lid, normalized);
                        }
                    }
                    if let Some(p) = &f.pattern {
                        self.bind_pat_loans(p, loans.clone());
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn field_loans(&self, view: &BorrowedViewInfo, path: &[PlaceProj], value: &HirExpr) -> Vec<Loan> {
        let mut out = Vec::new();
        for (idx, field) in view.fields.iter().enumerate() {
            let Some(rest) = field.suffix(path) else { continue };
            view_fields::field_values(value, rest, &mut |expr, suffix| {
                let mut sources = Vec::new();
                if !self.projected_loans(expr, suffix, &mut sources) {
                    if matches!(self.expr_types.get(&expr.id), Some(Ty::String | Ty::Array(..) | Ty::VecList(_))) {
                        self.add_place_loan(expr, false, expr.span, &mut sources);
                    } else {
                        sources = self.loans_for_init(expr);
                    }
                }
                for mut source in sources {
                    source.slot = idx as u32 + 1;
                    Self::push_loan(&mut out, source);
                }
            });
        }
        out
    }

    pub(crate) fn collect_let_loans(&mut self, pattern: &HirPattern, init: &HirExpr) {
        if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
            if let Some(view) = self.views.get(local).filter(|v| !v.fields.is_empty()) {
                let loans = self.field_loans(view, &[], init);
                self.loans_by_local.insert(*local, loans);
                return;
            }
        }
        if let (HirPatternKind::Tuple(ps), HirExprKind::Tuple(es)) = (&pattern.kind, &init.kind) {
            if ps.len() == es.len() {
                for (p, e) in ps.iter().zip(es.iter()) {
                    let loans = self.loans_for_init(e);
                    self.bind_pat_loans(p, loans);
                }
                return;
            }
        }
        if let (HirPatternKind::Tuple(ps), HirExprKind::Path { res: Resolution::Local(src), .. }) =
            (&pattern.kind, &init.kind)
        {
            if let Some(per_elem) = self.tuple_loans_by_local.get(src).cloned() {
                if ps.len() == per_elem.len() {
                    for (p, loans) in ps.iter().zip(per_elem) {
                        self.bind_pat_loans(p, loans);
                    }
                    return;
                }
            }
        }
        if let (HirPatternKind::Binding { local, .. }, HirExprKind::Tuple(es)) =
            (&pattern.kind, &init.kind)
        {
            let per_elem: Vec<Vec<Loan>> = es.iter().map(|e| self.loans_for_init(e)).collect();
            if per_elem.iter().any(|ls| !ls.is_empty()) {
                let mut union = Vec::new();
                for ls in &per_elem {
                    for l in ls {
                        Self::push_loan(&mut union, l.clone());
                    }
                }
                self.tuple_loans_by_local.insert(*local, per_elem);
                self.loans_by_local.insert(*local, union);
                return;
            }
        }
        let loans = match &pattern.kind {
            HirPatternKind::Binding { local, .. } => self.binding_loans(*local, init),
            _ => self.loans_for_init(init),
        };
        self.bind_pat_loans(pattern, loans);
    }

    pub(crate) fn binding_loans(&self, local: LocalId, init: &HirExpr) -> Vec<Loan> {
        let local_ty = self.local_types.get(&local);
        if !matches!(local_ty, Some(Ty::Slice(_))) {
            let mut loans = self.loans_for_init(init);
            if loans.is_empty() && !matches!(init.kind, HirExprKind::Literal(_)) {
                if let Some(ty) = local_ty.filter(|t| contains_return_view_in(self.hir, t)) {
                    let tracked_static_place = place_path_from_expr(init)
                        .and_then(|place| self.views.get(&place.root))
                        .is_some_and(|view| view.sources.is_empty());
                    if !tracked_static_place && self.view_projection(init, &[]).is_none() {
                        self.add_place_loan(
                            init,
                            contains_mut_view_in(self.hir, ty),
                            init.span,
                            &mut loans,
                        );
                    }
                }
            }
            return loans;
        }
        let mut loans = Vec::new();
        for_each_view_result(init, &mut |expr| {
            if matches!(self.expr_types.get(&expr.id), Some(Ty::Array(..) | Ty::VecList(_)))
                && extract_place_path(expr).is_some()
            {
                self.add_place_loan(expr, false, expr.span, &mut loans);
            } else {
                for loan in self.loans_for_init(expr) {
                    Self::push_loan(&mut loans, loan);
                }
            }
        });
        loans
    }

    pub(crate) fn loans_for_init(&self, init: &HirExpr) -> Vec<Loan> {
        let mut loans = self.expr_loans(init);
        let tracked_static_place = place_path_from_expr(init)
            .and_then(|place| self.views.get(&place.root))
            .is_some_and(|view| view.sources.is_empty());
        if loans.is_empty()
            && !tracked_static_place
            && self.view_projection(init, &[]).is_none()
        {
            if let Some(init_ty) = self.expr_types.get(&init.id) {
                if matches!(init_ty, Ty::View(_) | Ty::MutView(_)) {
                    self.add_place_loan(
                        init,
                        matches!(init_ty, Ty::MutView(_)),
                        init.span,
                        &mut loans,
                    );
                } else if contains_return_view_in(self.hir, init_ty) && !matches!(init.kind, HirExprKind::Literal(_)) {
                    self.add_place_loan(init, contains_mut_view_in(self.hir, init_ty), init.span, &mut loans);
                }
            }
        }
        loans
    }

    pub(crate) fn reaches_join(&self, expr: &HirExpr) -> bool {
        // A break/continue edge must retain loop-carried uses. Only prune
        // diverging arms where no enclosing loop or closure can resume them.
        self.conditional_writes || self.expr_types.get(&expr.id) != Some(&Ty::Never)
    }

    pub(crate) fn block_reaches_join(&self, block: &HirBlock) -> bool {
        let last = block.tail.as_deref().or_else(|| match &block.stmts.last()?.kind {
            HirStmtKind::Expr { expr, .. } => Some(expr),
            _ => None,
        });
        last.map_or(true, |expr| self.reaches_join(expr))
    }

    pub(crate) fn finish_arm(&mut self, id: slime_hir::HirId, reaches_join: bool) {
        let outgoing = self.branches.finish_arm(&mut self.loans_by_local, reaches_join);
        if !self.loops.active && !outgoing.is_empty() {
            self.rewind.insert(id, outgoing);
        }
    }

    pub(crate) fn finish_branch(&mut self, id: slime_hir::HirId) {
        let previous = self.branches.end(&mut self.loans_by_local);
        if !self.loops.active && !previous.is_empty() {
            self.joins.insert(id, previous);
        }
    }

    pub(crate) fn rewind_loans(&mut self, id: slime_hir::HirId) {
        if let Some(snapshot) = self.rewind.remove(&id) {
            self.loans_by_local.extend(snapshot);
        }
    }

    pub(crate) fn record_stored_loans(&mut self, dest: &HirExpr, value: &HirExpr, span: Span) {
        self.record_stored_loans_with_hint(dest, value, span, false);
    }

    pub(crate) fn record_stored_loans_with_hint(
        &mut self,
        dest: &HirExpr,
        value: &HirExpr,
        span: Span,
        force_stores: bool,
    ) {
        let places = storage_place_paths(
            self.hir,
            dest,
            self.expr_types,
            self.fn_sigs,
            self.call_trait_ids,
            self.views,
        );
        for place in places {
            self.record_stored_loans_place_with_hint(place, value, span, force_stores);
        }
    }

    pub(crate) fn record_stored_loans_place(&mut self, place: PlacePath, value: &HirExpr, span: Span) {
        self.record_stored_loans_place_with_hint(place, value, span, false);
    }

    pub(crate) fn record_stored_loans_place_with_hint(
        &mut self,
        place: PlacePath,
        value: &HirExpr,
        span: Span,
        force_stores: bool,
    ) {
        let root = place.root;
        let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
        if !force_stores && !type_stores_view_loans(self.hir, &root_ty) {
            return;
        }
        // The loan walk runs before final expression zonking. Resolve
        // inferred scalars before deciding whether a method stores a view.
        let value_ty = self.expr_types.get(&value.id)
            .map(|ty| self.tctx.zonk(ty, true))
            .unwrap_or(Ty::Error);
        let value_has_view = contains_return_view_in(self.hir, &value_ty);
        if !value_has_view && (value_ty.is_copy(self.hir) || matches!(value_ty, Ty::Error | Ty::Never)) {
            return;
        }
        let mut item_loans = self.expr_loans(value);
        if item_loans.is_empty() && !value_has_view {
            if let Some((root, fields)) = extract_place_path(value) {
                item_loans.push(Loan {
                    slot: 0,
                    owner: root,
                    fields,
                    mutable: false,
                    origin: value.span,
                });
            }
        }
        if let Some(allowed) = self.from_constraints.get(&root).cloned() {
            for loan in &item_loans {
                if !allowed.contains(&loan.owner) {
                    let src_name = self.hir.local(loan.owner).map_or("?", |l| l.name.as_str());
                    let out_name = self.hir.local(root).map_or("?", |l| l.name.as_str());
                    self.diags.push(
                        Diagnostic::error(format!(
                            "value stored into `{out_name}` borrows from `{src_name}`, which is not listed in its `from` clause"
                        ))
                        .with_code("E0409")
                        .with_primary(span, "loan source not permitted by `from`"),
                    );
                }
            }
        }
        let slots: Vec<u32> = match self
            .views
            .get(&root)
            .filter(|view| !view.fields.is_empty())
        {
            Some(view) => {
                let mut slots = Vec::new();
                for (idx, field) in view.fields.iter().enumerate() {
                    if view_fields::overlaps(&field.path, &place.projs) {
                        slots.push(idx as u32 + 1);
                    }
                }
                if slots.is_empty() {
                    slots.push(0);
                }
                slots
            }
            None => vec![0],
        };
        let entry = self.loans_by_local.entry(root).or_default();
        for loan in item_loans {
            for &slot in &slots {
                let mut stored = loan.clone();
                stored.slot = slot;
                Self::push_loan(entry, stored);
            }
        }
        self.loops
            .record(root, &place.projs, value, self.local_types);
    }

    pub(crate) fn record_clear_loans(&mut self, base: &HirExpr, expr_id: slime_hir::HirId) {
        if self.conditional_writes
            || self.loops.active
            || self.branch_depth > 0
            || self.closure_depth > 0
        {
            return;
        }
        let places = storage_place_paths(
            self.hir,
            base,
            self.expr_types,
            self.fn_sigs,
            self.call_trait_ids,
            self.views,
        );
        let mut previous = Vec::new();
        for place in places {
            let root = place.root;
            let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
            if !type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            let slots: Option<Vec<u32>> = self
                .views
                .get(&root)
                .filter(|view| !view.fields.is_empty())
                .map(|view| {
                    view.fields
                        .iter()
                        .enumerate()
                        .filter(|(_, field)| view_fields::overlaps(&field.path, &place.projs))
                        .map(|(idx, _)| idx as u32 + 1)
                        .collect()
                });
            let old = self.loans_by_local.get(&root).cloned().unwrap_or_default();
            if old.is_empty() {
                continue;
            }
            let entry = self.loans_by_local.get_mut(&root).expect("existing loans");
            self.branches.changing(root, entry);
            match &slots {
                Some(slots) => entry.retain(|loan| !slots.contains(&loan.slot)),
                None => entry.clear(),
            }
            previous.push((root, old));
        }
        if !previous.is_empty() {
            self.rewind.insert(expr_id, previous);
        }
    }

    pub(crate) fn apply_signature_storage(
        &mut self,
        sig: &FnSigInfo,
        skip_self: bool,
        receiver: Option<&HirExpr>,
        args: &[HirCallArg],
        span: Span,
    ) {
        let effects = signature_storage_effects(
            self.hir,
            sig,
            skip_self,
            receiver,
            args,
            self.expr_types,
        );
        for effect in effects {
            let dest = match effect.target {
                StorageValueRef::Receiver => receiver,
                StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
            };
            let Some(dest) = dest else { continue };
            for source in effect.sources {
                let src = match source {
                    StorageValueRef::Receiver => receiver,
                    StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
                };
                if let Some(src) = src {
                    self.record_stored_loans_with_hint(dest, src, span, effect.target_known_store);
                }
            }
        }
    }

    pub(crate) fn collect_block(&mut self, block: &'a HirBlock) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    pattern,
                    from_sources,
                    init,
                    else_branch,
                    ..
                } => {
                    self.collect_expr(init);
                    self.collect_let_loans(pattern, init);
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        if self.loops.active && self.views.contains_key(local) {
                            self.loops.record(*local, &[], init, self.local_types);
                        }
                    }
                    if let HirPatternKind::Binding { local, name, .. } = &pattern.kind {
                        if !from_sources.is_empty() {
                            let mut allowed = Vec::new();
                            for src_name in from_sources {
                                let Some(&src_lid) = self.name_to_local.get(src_name) else {
                                    self.diags.push(
                                        Diagnostic::error(format!(
                                            "unknown binding `{src_name}` in `from` clause of `{name}`"
                                        ))
                                        .with_code("E0409")
                                        .with_primary(stmt.span, "no binding in scope with this name"),
                                    );
                                    continue;
                                };
                                allowed.push(src_lid);
                                let entry = self.loans_by_local.entry(*local).or_default();
                                Self::push_loan(
                                    entry,
                                    Loan {
                                        slot: 0,
                                        owner: src_lid,
                                        fields: Vec::new(),
                                        mutable: false,
                                        origin: stmt.span,
                                    },
                                );
                            }
                            self.from_constraints.insert(*local, allowed);
                        }
                        self.name_to_local.insert(name, *local);
                    }
                    if let Some(eb) = else_branch {
                        let outer = std::mem::replace(&mut self.conditional_writes, true);
                        self.collect_block(eb);
                        self.conditional_writes = outer;
                    }
                }
                HirStmtKind::Assign { target, op, value } => {
                    self.collect_expr(target);
                    self.collect_expr(value);
                    if let Some((id, path)) = view_fields::field_path(target) {
                        if let Some(view) = self.views.get(&id).filter(|v| v.fields.iter().any(|f| f.suffix(&path).is_some())) {
                            self.loops.record(id, &path, value, self.local_types);
                            let updates = self.field_loans(view, &path, value);
                            let entry = self.loans_by_local.entry(id).or_default();
                            self.branches.changing(id, entry);
                            // Rewind even a possible store. Its new owner was not
                            // borrowed yet before the RHS was evaluated.
                            if !self.conditional_writes {
                                self.rewind.insert(stmt.id, vec![(id, entry.clone())]);
                                entry.retain(|loan| loan.slot == 0 ||
                                    !view.fields[loan.slot as usize - 1].replaced_by(&path));
                            }
                            for loan in updates {
                                Self::push_loan(entry, loan);
                            }
                            continue;
                        }
                    }
                    if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(lid),
                    } = &target.kind
                    {
                        if segments.len() == 1
                            && self.local_types.get(lid).is_some_and(contains_return_view)
                        {
                            self.loops.record(*lid, &[], value, self.local_types);
                            let view_fields = self
                                .views
                                .get(lid)
                                .filter(|view| !view.fields.is_empty());
                            let new_loans = if let Some(view) = view_fields {
                                self.field_loans(view, &[], value)
                            } else {
                                self.binding_loans(*lid, value)
                            };
                            let tracked_local = self.views.contains_key(lid);
                            if !self.conditional_writes
                                && !self.from_constraints.contains_key(lid)
                                // A tracked slot with no loan holds a static value.
                                && (!new_loans.is_empty()
                                    || matches!(value.kind, HirExprKind::Literal(_))
                                    || self.view_projection(value, &[]).is_some()
                                    || tracked_local)
                            {
                                let entry = self.loans_by_local.entry(*lid).or_default();
                                self.branches.changing(*lid, entry);
                                let old = std::mem::replace(entry, new_loans);
                                self.rewind.insert(stmt.id, vec![(*lid, old)]);
                            } else if !new_loans.is_empty() {
                                let entry = self.loans_by_local.entry(*lid).or_default();
                                self.branches.changing(*lid, entry);
                                for l in new_loans {
                                    Self::push_loan(entry, l);
                                }
                            }
                            continue;
                        }
                    }
                    if *op == AssignOp::Assign
                        && !matches!(&target.kind, HirExprKind::Path { .. })
                    {
                        self.record_stored_loans(target, value, stmt.span);
                    }
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.collect_expr(expr),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.collect_expr(tail);
        }
    }

    pub(crate) fn collect_expr(&mut self, expr: &'a HirExpr) {
        let outer = self.conditional_writes;
        self.conditional_writes |= may_skip_or_repeat(expr);
        let outer_loop = self.loops.begin(expr);
        if outer_loop {
            // Snapshot the entry once. Iterations share a fixed point, but
            // statements before the loop still see the original bindings.
            self.branches.begin();
        }
        self.collect_inner(expr);
        if outer_loop {
            if let Some(bindings) = self.loops.finish() {
                bindings.solve(|id, path, value| {
                    let updates = match self.views.get(&id) {
                        Some(view) if !view.fields.is_empty() => self.field_loans(view, path, value),
                        _ => self.binding_loans(id, value),
                    };
                    let entry = self.loans_by_local.entry(id).or_default();
                    let old_len = entry.len();
                    loan_flow::Join::join(entry, &updates);
                    old_len != entry.len()
                });
            }
            self.branches.finish_arm(&mut self.loans_by_local, true);
            self.finish_branch(expr.id);
        }
        self.conditional_writes = outer;
    }


}
