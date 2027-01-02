use super::*;

pub(crate) fn col_name_sets_overlap(a: Option<&[String]>, b: Option<&[String]>) -> bool {
    match (a, b) {
        (Some(xs), Some(ys)) => xs.iter().any(|x| ys.contains(x)),
        _ => true,
    }
}


impl Checker<'_> {
    /// Record the loans carried by values written into a storage receiver.
    pub(crate) fn record_stored_view_into(&mut self, dest: &HirExpr, value: &HirExpr, span: Span) {
        let places = views::storage_place_paths(
            self.hir,
            dest,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in places {
            self.record_stored_view_place(place, value, span);
        }
    }

    pub(crate) fn record_stored_view_place(
        &mut self,
        place: PlacePath,
        value: &HirExpr,
        span: Span,
    ) {
        let root = place.root;
        let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
        if !views::type_stores_view_loans(self.hir, &root_ty) {
            return;
        }
        let value_raw = self.expr_types.get(&value.id).cloned().unwrap_or(Ty::Error);
        let value_ty = self.tctx.zonk(&value_raw, true);
        let value_has_view = views::contains_return_view_in(self.hir, &value_ty);
        if !value_has_view
            && (value_ty.is_copy(self.hir) || matches!(value_ty, Ty::Error | Ty::Never))
        {
            return;
        }
        let roots = self.view_sources(value);
        let static_view = roots.is_empty() && self.is_static_view_expr(value);
        if roots.is_empty() && !static_view {
            return;
        }
        if self.current_fn_params.contains(&root) && !roots.is_empty() {
            let dest_name = self.hir.local(root).map_or("?", |l| l.name.as_str());
            let mut reported = HashSet::new();
            for source in &roots {
                let source_root = source.root;
                if !reported.insert(source_root) {
                    continue;
                }
                let allowed = self
                    .current_fn_id
                    .and_then(|fid| self.hir.fns.get(&fid))
                    .and_then(|f| f.params.iter().find(|p| p.local == source_root))
                    .is_some_and(|p| {
                        let ty = self
                            .local_types
                            .get(&source_root)
                            .cloned()
                            .unwrap_or(Ty::Error);
                        let ty = self.tctx.zonk(&ty, true);
                        p.mode != ParamMode::Take
                            && (p.mode == ParamMode::Mut
                                || views::contains_return_view_in(self.hir, &ty)
                                || !ty.is_copy(self.hir))
                    });
                if !allowed {
                    let source_name = self
                        .hir
                        .local(source_root)
                        .map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "borrowed view stored through parameter `{dest_name}` outlives `{source_name}`"
                        ))
                        .with_code("E0409")
                        .with_primary(span, "stored view cannot outlive its owner")
                        .with_help("accept the owner as a parameter that outlives the call, or store an owned copy"),
                    );
                }
            }
        }
        let has_fields = self
            .borrowed_views
            .get(&root)
            .is_some_and(|v| !v.fields.is_empty());
        if has_fields {
            let snapshot = self.borrowed_views[&root].clone();
            self.view_branches.changing(root, &snapshot);
            if let Some(view) = self.borrowed_views.get_mut(&root) {
                for field in &mut view.fields {
                    if view_fields::overlaps(&field.path, &place.projs) {
                        for src in &roots {
                            if !field.sources.contains(src) {
                                field.sources.push(src.clone());
                            }
                        }
                    }
                }
                view.refresh_sources();
            }
        } else {
            let view = self.borrowed_views.entry(root).or_default();
            self.view_branches.changing(root, view);
            for src in &roots {
                if !view.sources.contains(src) {
                    view.sources.push(src.clone());
                }
            }
        }
        self.view_loops
            .record(root, &place.projs, value, &self.local_types);
    }

    pub(crate) fn clear_stored_view_place(&mut self, dest: &HirExpr) {
        if self.view_loops.active || self.closure_depth > 0 {
            return;
        }
        let places = views::storage_place_paths(
            self.hir,
            dest,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in places {
            let root = place.root;
            let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
            if !views::type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            let has_fields = self
                .borrowed_views
                .get(&root)
                .is_some_and(|v| !v.fields.is_empty());
            if has_fields {
                let snapshot = self.borrowed_views[&root].clone();
                self.view_branches.changing(root, &snapshot);
                if let Some(view) = self.borrowed_views.get_mut(&root) {
                    for field in &mut view.fields {
                        if view_fields::overlaps(&field.path, &place.projs) {
                            field.sources.clear();
                            field.invalidated_at = None;
                        }
                    }
                    view.refresh_sources();
                }
            } else {
                let view = self.borrowed_views.entry(root).or_default();
                self.view_branches.changing(root, view);
                view.sources.clear();
                view.invalidated_at = None;
            }
        }
    }

    /// Apply the signature-derived storage rule to a built-in collection step.
    pub(crate) fn record_builtin_storage(
        &mut self,
        base: &HirExpr,
        receiver_ty: &Ty,
        method: &str,
        args: &[HirCallArg],
        span: Span,
    ) {
        if method == "clear" {
            self.clear_stored_view_place(base);
        }
        for idx in views::builtin_stored_args(receiver_ty, method, args.len()) {
            let arg = &args[idx];
            let ty = self
                .expr_types
                .get(&arg.value.id)
                .cloned()
                .unwrap_or(Ty::Error);
            self.record_move(&arg.value, &ty);
            self.record_stored_view_into(base, &arg.value, span);
        }
        let entry_opt = match receiver_ty {
            Ty::View(inner) | Ty::MutView(inner) => Some(inner.as_ref()),
            other => Some(other),
        };
        if method == "or_insert_with"
            && matches!(entry_opt, Some(Ty::MapEntry(..)))
        {
            if let Some(arg) = args.first() {
                if let HirExprKind::Closure { body, .. } = &arg.value.kind {
                    self.record_stored_view_into(base, body, span);
                }
            }
        }
    }

    pub(crate) fn invalidate_borrowed_views(&mut self, owner: LocalId, mut_span: Span) {
        self.invalidate_borrowed_views_for(&PlacePath::local(owner), None, mut_span);
    }

    pub(crate) fn invalidate_place_views(
        &mut self,
        root: LocalId,
        target: &HirExpr,
        columns: Option<&[String]>,
        span: Span,
    ) {
        let place = self.extract_place_path(target).unwrap_or_else(|| PlacePath::local(root));
        self.invalidate_borrowed_views_for(&place, columns, span);
    }

    pub(crate) fn invalidate_borrowed_views_for(
        &mut self,
        place: &PlacePath,
        mut_fields: Option<&[String]>,
        mut_span: Span,
    ) {
        self.check_captured_write(place, mut_span);
        for (&holder, info) in &mut self.borrowed_views {
            if (info.invalidated_at.is_none() || !info.fields.is_empty())
                && info.sources.iter().any(|source| source.overlaps(place))
                && col_name_sets_overlap(info.col_fields.as_deref(), mut_fields)
            {
                self.view_branches.changing(holder, info);
                for field in &mut info.fields {
                    if field.sources.iter().any(|source| source.overlaps(place)) {
                        field.invalidated_at.get_or_insert((place.root, mut_span));
                    }
                }
                info.invalidated_at.get_or_insert((place.root, mut_span));
            }
        }
    }

    pub(crate) fn resolve_struct_field_ty(&self, elem: &Ty, field: &str) -> Option<Ty> {
        let Ty::Named(def_id, type_args) = self.tctx.resolve(elem) else {
            return None;
        };
        let s = self.hir.structs.get(&def_id)?;
        let f = s.fields.iter().find(|f| f.name == field)?;
        Some(subst_ty(&self.lower_hir_type(&f.ty), &type_args))
    }

    pub(crate) fn validate_columns_view_fields(&mut self, elem: &Ty, fields: &[String], span: Span) {
        if fields.is_empty() {
            self.diagnostics.push(
                Diagnostic::error("column projection requires at least one field")
                    .with_code("E0302")
                    .with_primary(span, "empty column projection"),
            );
            return;
        }
        let resolved = self.tctx.resolve(elem);
        let struct_fields: Option<Vec<String>> = match resolved {
            Ty::Named(def_id, _) => self
                .hir
                .structs
                .get(&def_id)
                .map(|s| s.fields.iter().map(|f| f.name.clone()).collect()),
            Ty::Error | Ty::Infer(_) | Ty::TypeParam(..) => return,
            _ => None,
        };
        let Some(struct_fields) = struct_fields else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "column projection requires a struct element type, found `{}`",
                    resolved.display(self.hir)
                ))
                .with_code("E0304")
                .with_primary(span, "not a struct"),
            );
            return;
        };
        let mut seen = HashSet::new();
        for f in fields {
            if !struct_fields.iter().any(|sf| sf == f) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "struct `{}` has no field `{f}`",
                        resolved.display(self.hir)
                    ))
                    .with_code("E0306")
                    .with_primary(span, "unknown column field"),
                );
            } else if !seen.insert(f.as_str()) {
                self.diagnostics.push(
                    Diagnostic::error(format!("duplicate column `{f}` in projection"))
                        .with_code("E0302")
                        .with_primary(span, "column projected more than once"),
                );
            }
        }
    }

    pub(crate) fn columns_or_table_conv_method(
        &mut self,
        base: &HirExpr,
        resolved: &Ty,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        let usize_ty = Ty::Int(IntTy::Usize);
        match (resolved, method) {
            (Ty::Table(elem), "into_columns") => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("into_columns expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "unexpected argument"),
                    );
                }
                self.mark_moved_if_non_copy(base, resolved);
                if let Some(owner) = self.place_root_local(base) {
                    self.invalidate_place_views(owner, base, None, call_span);
                }
                Some(Ty::Columns(elem.clone()))
            }
            (Ty::Columns(_) | Ty::ColumnsView { .. }, "len") => Some(usize_ty),
            (Ty::Columns(_), "capacity") => Some(usize_ty),
            (Ty::Columns(_) | Ty::ColumnsView { .. }, "is_empty") => Some(Ty::Bool),
            (Ty::Columns(_), "reserve") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&usize_ty));
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(_), "clear") => {
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "push") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "try_push") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::CapacityError)))
            }
            (Ty::Columns(elem), "get") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "set") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                if let Some(v) = args.get(1) {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "pop") => {
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "remove" | "swap_remove") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "retain_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Mut, (**elem).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "project") => {
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    if a.label.is_some() || a.mode != ArgMode::Normal {
                        self.diagnostics.push(
                            Diagnostic::error("column projection takes bare field names")
                                .with_code("E0302")
                                .with_primary(a.span, "expected field name"),
                        );
                        continue;
                    }
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            fields.push(segments[0].clone());
                            continue;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error("column projection takes bare field names")
                            .with_code("E0302")
                            .with_primary(a.span, "expected field name"),
                    );
                }
                self.validate_columns_view_fields(elem, &fields, call_span);
                Some(Ty::ColumnsView {
                    elem: elem.clone(),
                    fields,
                })
            }
            (Ty::ColumnsView { elem, fields: allowed }, "project") => {
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    if a.label.is_some() || a.mode != ArgMode::Normal {
                        self.diagnostics.push(
                            Diagnostic::error("column projection takes bare field names")
                                .with_code("E0302")
                                .with_primary(a.span, "expected field name"),
                        );
                        continue;
                    }
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            let name = &segments[0];
                            if !allowed.contains(name) {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "column `{name}` is not present in projected view"
                                    ))
                                    .with_code("E0302")
                                    .with_primary(a.span, "field was excluded by outer projection"),
                                );
                            }
                            fields.push(name.clone());
                            continue;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error("column projection takes bare field names")
                            .with_code("E0302")
                            .with_primary(a.span, "expected field name"),
                    );
                }
                self.validate_columns_view_fields(elem, &fields, call_span);
                Some(Ty::ColumnsView {
                    elem: elem.clone(),
                    fields,
                })
            }
            (Ty::Columns(elem), "into_table") => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("into_table expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "unexpected argument"),
                    );
                }
                self.mark_moved_if_non_copy(base, resolved);
                if let Some(owner) = self.place_root_local(base) {
                    self.invalidate_place_views(owner, base, None, call_span);
                }
                Some(Ty::Table(elem.clone()))
            }
            _ => None,
        }
    }

    pub(crate) fn require_mut_columns_receiver(
        &mut self,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        if let Some(owner) = self
            .place_root_local(base)
            .filter(|id| self.hir.local(*id).is_some_and(|l| l.is_mut))
        {
            self.check_receiver_mut_exclusivity(base, args, call_span);
            self.invalidate_place_views(owner, base, None, call_span);
        } else {
            self.diagnostics.push(
                Diagnostic::error(format!("{method} requires a mutable columns collection"))
                    .with_code("E0405")
                    .with_primary(base.span, "declare with let mut"),
            );
        }
    }

    pub(crate) fn expr_projected_fields(&self, expr: &HirExpr) -> Option<Vec<String>> {
        match &expr.kind {
            HirExprKind::MethodCall { method, args, .. } if method == "project" => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            out.push(segments[0].clone());
                        }
                    }
                }
                (!out.is_empty()).then_some(out)
            }
            HirExprKind::Field { base, field, .. } => {
                if let Some(Ty::ColumnsView { .. }) = self.expr_types.get(&base.id) {
                    Some(vec![field.clone()])
                } else {
                    None
                }
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                self.borrowed_views.get(lid).and_then(|v| v.col_fields.clone())
            }
            _ => None,
        }
    }

    pub(crate) fn effective_col_fields<'b>(
        &'b self,
        root: LocalId,
        explicit: Option<&'b [String]>,
    ) -> Option<&'b [String]> {
        explicit.or_else(|| self.borrowed_views.get(&root).and_then(|v| v.col_fields.as_deref()))
    }

    pub(crate) fn extract_place_path_and_cols(
        &self,
        expr: &HirExpr,
    ) -> Option<(PlacePath, Option<Vec<String>>)> {
        if let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind {
            if method == "project" {
                let place = self.extract_place_path_and_cols(base)?.0;
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            fields.push(segments[0].clone());
                        }
                    }
                }
                return Some((place, (!fields.is_empty()).then_some(fields)));
            }
        }
        if let HirExprKind::Field { base, field, .. } = &expr.kind {
            let is_col_view = match self.expr_types.get(&base.id) {
                Some(Ty::ColumnsView { .. }) => true,
                _ => matches!(
                    &base.kind,
                    HirExprKind::Path { res: Resolution::Local(lid), .. }
                        if matches!(self.local_types.get(lid), Some(Ty::ColumnsView { .. }))
                ),
            };
            if is_col_view {
                if let Some(place) = self.extract_place_path(base) {
                    return Some((place, Some(vec![field.clone()])));
                }
            }
        }
        Some((self.extract_place_path(expr)?, None))
    }

    pub(crate) fn views_alias(&self, a: LocalId, b: LocalId) -> bool {
        self.places_alias(&PlacePath::local(a), &PlacePath::local(b))
    }

    pub(crate) fn places_alias(&self, a: &PlacePath, b: &PlacePath) -> bool {
        if a.root == b.root {
            return a.overlaps(b);
        }
        // A bound view can have several origins after a control-flow join.
        // Never project coordinates relative to that binding onto its origin.
        match (self.borrowed_views.get(&a.root), self.borrowed_views.get(&b.root)) {
            (Some(x), Some(y)) => x.sources.iter().any(|p| y.sources.iter().any(|q| p.same_storage(q))),
            (Some(x), None) => x.sources.iter().any(|p| p.same_storage(b)),
            (None, Some(y)) => y.sources.iter().any(|p| p.same_storage(a)),
            (None, None) => false,
        }
    }

    pub(crate) fn record_borrowed_view_pattern(
        &mut self,
        pat: &HirPattern,
        sources: &[PlacePath],
        col_fields: Option<&[String]>,
    ) {
        let mut locals = HashSet::new();
        collect_pat_locals(pat, &mut locals);
        for local in locals {
            // Destructuring can also move an owned value. Its storage belongs
            // to the new binding, even when a sibling borrows from the input.
            if !self.local_types.get(&local).is_some_and(|ty| {
                views::contains_return_view_in(self.hir, &self.tctx.zonk(ty, false))
            }) {
                continue;
            }
            self.borrowed_views.insert(local, BorrowedViewInfo {
                fields: Box::default(), sources: sources.to_vec(),
                view_aliases: Vec::new(),
                string_init: None,
                col_fields: col_fields.map(<[String]>::to_vec),
                invalidated_at: None,
            });
        }
    }

    pub(crate) fn add_storage_alias_place(&self, place: PlacePath, out: &mut Vec<PlacePath>) {
        let stores_views = self.local_types.get(&place.root).is_some_and(|ty| {
            let ty = self.tctx.resolve(ty);
            views::type_stores_view_loans(self.hir, &ty)
        });
        if stores_views && !out.contains(&place) {
            out.push(place);
        }
    }

}
