use super::*;

pub(crate) fn contains_view(hir: &HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_view_inner(hir, ty, &mut visiting)
}

pub(crate) fn contains_view_inner(hir: &HirModule, ty: &Ty, visiting: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::ColumnsView { .. } | Ty::MapEntry(..) | Ty::DynTrait(_) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Weak(_) | Ty::Box(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Wrapping(_) | Ty::Saturating(_) | Ty::Decimal | Ty::BigInt | Ty::Chan(_) | Ty::Lock(_) | Ty::OnceLock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(s) = hir.structs.get(id) {
                if s.is_view {
                    return true;
                }
                if visiting.insert(*id) {
                    let any = s.fields.iter().any(|f| {
                        let mut fty = resolve_hir_type(hir, &f.ty);
                        if !fields.is_empty() {
                            fty = subst_ty(&fty, fields);
                        }
                        contains_view_inner(hir, &fty, visiting)
                    });
                    visiting.remove(id);
                    if any {
                        return true;
                    }
                }
            }
            if let Some(e) = hir.enums.get(id) {
                if visiting.insert(*id) {
                    let any = e.variants.iter().any(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => false,
                        slime_hir::HirVariantKind::Tuple(tys) => tys.iter().any(|t| {
                            let mut fty = resolve_hir_type(hir, t);
                            if !fields.is_empty() {
                                fty = subst_ty(&fty, fields);
                            }
                            contains_view_inner(hir, &fty, visiting)
                        }),
                        slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                            let mut fty = resolve_hir_type(hir, &f.ty);
                            if !fields.is_empty() {
                                fty = subst_ty(&fty, fields);
                            }
                            contains_view_inner(hir, &fty, visiting)
                        }),
                    });
                    visiting.remove(id);
                    if any {
                        return true;
                    }
                }
            }
            fields.iter().any(|f| contains_view_inner(hir, f, visiting))
        }
        Ty::Array(t, _) | Ty::Option(t) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t) | Ty::Set(t) => {
            contains_view_inner(hir, t, visiting)
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_view_inner(hir, a, visiting) || contains_view_inner(hir, b, visiting)
        }
        _ => false,
    }
}

pub(crate) fn ty_may_contain_fn(ty: &Ty) -> bool {
    match ty {
        Ty::Fn { .. } | Ty::Closure { .. } | Ty::DynTrait(_) | Ty::BoxDyn(_) | Ty::Infer(_) | Ty::TypeParam(..) | Ty::Named(..) => true,
        Ty::Tuple(fields) => fields.iter().any(ty_may_contain_fn),
        Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Owned(t)
        | Ty::Box(t)
        | Ty::TypeRef(t) => ty_may_contain_fn(t),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => ty_may_contain_fn(a) || ty_may_contain_fn(b),
        _ => false,
    }
}


impl Checker<'_> {
    pub(crate) fn collect_view_alias_places(&self, expr: &HirExpr, out: &mut Vec<PlacePath>) {
        if let Some(args) = views::variant_inputs(self.hir, &self.expr_types, expr) {
            for arg in args {
                self.collect_view_alias_places(&arg.value, out);
            }
            return;
        }
        for place in views::storage_place_paths(
            self.hir,
            expr,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        ) {
            self.add_storage_alias_place(place, out);
        }
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                match views::callee_resolution(callee) {
                    Some(Resolution::Builtin(
                        BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                    )) => {
                        if let Some(arg) = args.first() {
                            self.collect_view_alias_places(&arg.value, out);
                        }
                    }
                    Some(Resolution::Def(did)) => {
                        if let Some(sig) = self.fn_sigs.get(did) {
                            let slots = views::call_arg_param_indices(sig, false, args);
                            let borrowed: Vec<usize> = if !sig.return_loans.is_empty() {
                                slots
                                    .into_iter()
                                    .filter(|(_, p)| sig.return_loans.borrows_param(*p))
                                    .map(|(a, _)| a)
                                    .collect()
                            } else {
                                let arg_exprs: Vec<_> = slots
                                    .iter()
                                    .map(|&(ai, pi)| (pi, &args[ai].value))
                                    .collect();
                                let gen = views::generic_ret_borrowed_params(
                                    self.hir,
                                    sig,
                                    self.expr_types.get(&expr.id),
                                    None,
                                    &arg_exprs,
                                    &self.expr_types,
                                );
                                slots
                                    .into_iter()
                                    .filter(|(_, p)| gen.contains(p))
                                    .map(|(a, _)| a)
                                    .collect()
                            };
                            for arg_index in borrowed {
                                for place in views::storage_place_paths(
                                    self.hir,
                                    &args[arg_index].value,
                                    &self.expr_types,
                                    &self.fn_sigs,
                                    &self.call_trait_ids,
                                    &self.borrowed_views,
                                ) {
                                    self.add_storage_alias_place(place, out);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            HirExprKind::MethodCall { base, method, args, .. } => {
                let sig = views::resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    &self.expr_types,
                    &self.call_trait_ids,
                )
                .and_then(|mid| self.fn_sigs.get(&mid));
                if let Some(sig) = sig {
                    let slots = views::call_arg_param_indices(sig, true, args);
                    let gen = if sig.return_loans.is_empty() {
                        let mut arg_exprs = if sig.has_receiver { vec![(0, base.as_ref())] } else { Vec::new() };
                        arg_exprs.extend(slots.iter().map(|&(ai, pi)| (pi, &args[ai].value)));
                        views::generic_ret_borrowed_params(
                            self.hir,
                            sig,
                            self.expr_types.get(&expr.id),
                            None,
                            &arg_exprs,
                            &self.expr_types,
                        )
                    } else {
                        Vec::new()
                    };
                    if sig.has_receiver && (sig.return_loans.borrows_param(0) || gen.contains(&0)) {
                        for place in views::storage_place_paths(
                            self.hir,
                            base,
                            &self.expr_types,
                            &self.fn_sigs,
                            &self.call_trait_ids,
                            &self.borrowed_views,
                        ) {
                            self.add_storage_alias_place(place, out);
                        }
                    }
                    for (arg_index, param_index) in slots {
                        if sig.return_loans.borrows_param(param_index) || gen.contains(&param_index) {
                            for place in views::storage_place_paths(
                                self.hir,
                                &args[arg_index].value,
                                &self.expr_types,
                                &self.fn_sigs,
                                &self.call_trait_ids,
                                &self.borrowed_views,
                            ) {
                                self.add_storage_alias_place(place, out);
                            }
                        }
                    }
                }
            }
            HirExprKind::Block(block) => {
                if let Some(tail) = &block.tail {
                    self.collect_view_alias_places(tail, out);
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_view_alias_places(tail, out);
                }
                if let Some(other) = else_branch {
                    self.collect_view_alias_places(other, out);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_view_alias_places(&arm.body, out);
                }
            }
            HirExprKind::Try(base) | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_view_alias_places(base, out);
            }
            _ => {}
        }
        for place in self.view_sources(expr) {
            self.add_storage_alias_place(place, out);
        }
    }

    pub(crate) fn view_alias_places(&self, expr: &HirExpr) -> Vec<PlacePath> {
        let mut places = Vec::new();
        self.collect_view_alias_places(expr, &mut places);
        places
    }

    pub(crate) fn record_pattern_view_aliases(
        &mut self,
        pat: &HirPattern,
        aliases: &[PlacePath],
        require_storage: bool,
    ) {
        let mut locals = HashSet::new();
        collect_pat_locals(pat, &mut locals);
        for local in locals {
            let ty = self
                .local_types
                .get(&local)
                .cloned()
                .unwrap_or(Ty::Error);
            let ty = self.tctx.zonk(&ty, true);
            let accepts_alias = if require_storage {
                views::type_stores_view_loans(self.hir, &ty)
            } else {
                views::type_is_view_alias(&ty)
            };
            if !accepts_alias {
                continue;
            }
            let info = self.borrowed_views.entry(local).or_default();
            for alias in aliases {
                if !info.view_aliases.contains(alias) {
                    info.view_aliases.push(alias.clone());
                }
            }
        }
    }

    pub(crate) fn view_overlaps(&self, expr: &HirExpr, other: &PlacePath) -> bool {
        match &expr.kind {
            HirExprKind::If { then_branch, else_branch, .. } =>
                then_branch.tail.as_ref().is_some_and(|e| self.view_overlaps(e, other))
                    || else_branch.as_ref().is_some_and(|e| self.view_overlaps(e, other)),
            HirExprKind::Block(block) => block.tail.as_ref().is_some_and(|e| self.view_overlaps(e, other)),
            _ => match self.extract_place_path(expr) {
                Some(place) => self.places_alias(&place, other),
                None => self.view_sources(expr).iter().any(|source| {
                    source.same_storage(other) || self.places_alias(source, other)
                }),
            }
        }
    }

    pub(crate) fn is_static_view_expr(&self, expr: &HirExpr) -> bool {
        let static_elem = |e: &HirExpr| {
            !self
                .expr_types
                .get(&e.id)
                .is_some_and(|t| views::contains_return_view_in(self.hir, t))
                || self.is_static_view_expr(e)
        };
        match &expr.kind {
            HirExprKind::Literal(Literal::String(_) | Literal::RawString { .. }) => true,
            HirExprKind::Field { .. } | HirExprKind::Index { .. } => {
                if let Some(projected) = self.projected_sources(expr) {
                    return projected.is_empty();
                }
                if let Some(place) = views::place_path_from_expr(expr) {
                    if let Some(info) = self.borrowed_views.get(&place.root) {
                        return info.sources.is_empty();
                    }
                }
                false
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                self.borrowed_views.get(lid).is_some_and(|v| v.sources.is_empty())
            }
            HirExprKind::Call { callee, args, .. } => match &callee.kind {
                HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err), .. } => {
                    args.first().is_some_and(|a| self.is_static_view_expr(&a.value))
                }
                HirExprKind::Path { res: Resolution::Def(did), .. } => self
                    .fn_sigs
                    .get(did)
                    .is_some_and(|sig| {
                        if sig.return_loans.is_empty() {
                            return matches!(sig.ret, Ty::Str);
                        }
                        if sig.return_loans.mut_mask != 0
                            || !views::contains_return_view_in(self.hir, &sig.ret)
                        {
                            return false;
                        }
                        let mut covered = 0u64;
                        for (ai, pi) in views::call_arg_param_indices(sig, false, args) {
                            if sig.return_loans.borrows_param(pi) {
                                if !self.is_static_view_expr(&args[ai].value) {
                                    return false;
                                }
                                if pi < 64 {
                                    covered |= 1u64 << pi;
                                }
                            }
                        }
                        covered == sig.return_loans.param_mask()
                    }),
                _ => false,
            },
            HirExprKind::MethodCall { base, method, args, .. } => {
                if method == "clone" && args.is_empty() {
                    return self.is_static_view_expr(base);
                }
                if matches!(method.as_str(), "new" | "with_capacity")
                    && matches!(
                        &base.kind,
                        HirExprKind::Path {
                            res: Resolution::Builtin(_),
                            ..
                        }
                    )
                {
                    return true;
                }
                // A shared conversion borrows only the receiver's backing
                // bytes. Mutable views (entries, get_mut) borrow the receiver
                // storage itself and are never static.
                if let Some(false) = views::collection_return_loan(
                    self.hir,
                    &self.expr_types,
                    base,
                    method,
                    self.expr_types.get(&expr.id),
                ) {
                    return self.is_static_view_expr(base);
                }
                let Some(mid) = views::resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    &self.expr_types,
                    &self.call_trait_ids,
                ) else {
                    return false;
                };
                let Some(sig) = self.fn_sigs.get(&mid) else {
                    return false;
                };
                if sig.return_loans.is_empty() && matches!(sig.ret, Ty::Str) {
                    return true;
                }
                sig.return_loans.is_empty()
                    && self.hir.fns.get(&mid).is_some_and(|f| f.builtin_owner.is_some())
                    && (!self
                        .expr_types
                        .get(&base.id)
                        .is_some_and(|t| views::contains_return_view_in(self.hir, t))
                        || self.is_static_view_expr(base))
                    && args.iter().all(|a| static_elem(&a.value))
            }
            HirExprKind::Block(b) => b.tail.as_deref().is_some_and(|t| self.is_static_view_expr(t)),
            HirExprKind::If { then_branch, else_branch, .. } => {
                then_branch.tail.as_deref().is_some_and(|t| self.is_static_view_expr(t))
                    && else_branch.as_deref().is_some_and(|e| self.is_static_view_expr(e))
            }
            HirExprKind::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|a| self.is_static_view_expr(&a.body))
            }
            HirExprKind::Loop { label, body } => {
                let mut saw = false;
                let mut all = true;
                views::for_each_loop_break_block_for(body, label.as_deref(), &mut |value| {
                    saw = true;
                    if !self.is_static_view_expr(value) {
                        all = false;
                    }
                });
                saw && all
            }
            HirExprKind::Break { value: Some(value), .. } => self.is_static_view_expr(value),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                es.iter().all(&static_elem)
            }
            HirExprKind::ArrayRepeat { value, .. } => static_elem(value),
            HirExprKind::MapLit(entries) => entries
                .iter()
                .all(|(k, v)| static_elem(k) && static_elem(v)),
            HirExprKind::StructLit { fields, rest, .. } => {
                fields.iter().all(|(_, e, _)| static_elem(e))
                    && rest.as_deref().map_or(true, static_elem)
            }
            HirExprKind::EnumShorthand { args, .. } => args.as_ref().map_or(true, |args| {
                args.iter().all(|a| static_elem(&a.value))
            }),
            HirExprKind::Provide { body, .. } => body
                .tail
                .as_deref()
                .is_some_and(|t| self.is_static_view_expr(t)),
            _ => false,
        }
    }

    pub(crate) fn view_owners(&self, expr: &HirExpr) -> Vec<LocalId> {
        PlacePath::roots(&self.view_sources(expr))
    }

    pub(crate) fn propagate_loop_view(&mut self, id: LocalId, path: &[PlaceProj], value: &HirExpr) -> bool {
        let view = &self.borrowed_views[&id];
        if !view.fields.is_empty() {
            // A source already present in one field may be new to another.
            let count = |info: &BorrowedViewInfo| {
                info.fields.iter().map(|field| field.sources.len()).sum::<usize>()
            };
            let before = count(view);
            self.rebind_view_fields(id, path, value);
            return count(&self.borrowed_views[&id]) != before;
        }
        let next = BorrowedViewInfo {
            sources: self.binding_sources(id, value),
            view_aliases: view.view_aliases.clone(),
            col_fields: view.col_fields.clone(),
            ..BorrowedViewInfo::default()
        };
        let view = self.borrowed_views.get_mut(&id).expect("recorded view");
        self.view_branches.changing(id, view);
        let before = view.sources.len();
        loan_flow::Join::join(view, &next);
        view.sources.len() != before
    }

    pub(crate) fn binding_sources(&self, local: LocalId, expr: &HirExpr) -> Vec<PlacePath> {
        if !self.shared_slices.contains(&local) {
            return self.view_sources(expr);
        }
        let mut sources = Vec::new();
        views::for_each_view_result(expr, &mut |value| {
            if matches!(self.expr_types.get(&value.id), Some(Ty::Never)) {
                return;
            }
            // Anonymous storage has no HIR local. Anchor it to the binding
            // so it cannot be returned as a borrow of a caller's buffer.
            let array_temp = matches!(value.kind, HirExprKind::Array(_) | HirExprKind::ArrayRepeat { .. });
            let origins = self.view_sources(value);
            if array_temp || (origins.is_empty() && !self.is_static_view_expr(value)) {
                let anchor = PlacePath::local(local);
                if !sources.contains(&anchor) {
                    sources.push(anchor);
                }
            } else {
                for origin in origins {
                    if !sources.contains(&origin) {
                        sources.push(origin);
                    }
                }
            }
        });
        sources
    }

    pub(crate) fn view_sources(&self, expr: &HirExpr) -> Vec<PlacePath> {
        let mut sources = Vec::new();
        self.collect_view_sources(expr, &mut sources);
        sources
    }

    pub(crate) fn collect_view_sources(&self, expr: &HirExpr, sources: &mut Vec<PlacePath>) {
        if let Some(args) = views::variant_inputs(self.hir, &self.expr_types, expr) {
            for arg in args {
                self.collect_view_sources(&arg.value, sources);
            }
            return;
        }
        let mut add = |path: PlacePath| {
            if !sources.contains(&path) {
                sources.push(path);
            }
        };
        match &expr.kind {
            HirExprKind::Path { segments, res: Resolution::Local(lid) } if segments.len() == 1 => {
                if let Some(view) = self.borrowed_views.get(lid) {
                    view.sources.iter().cloned().for_each(add);
                } else {
                    add(PlacePath::local(*lid));
                }
            }
            HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
                if let Some(projected) = self.projected_sources(expr) {
                    projected.into_iter().for_each(add);
                    return;
                }
                // Only project fields of a direct owner. A field reached through
                // an alias, a call or an index may use different coordinates.
                if let Some(path) = self.extract_place_path(expr) {
                    if !self.borrowed_views.contains_key(&path.root)
                        && path.projs.iter().all(|p| matches!(p, PlaceProj::Field(_)))
                    {
                        add(path);
                        return;
                    }
                }
                self.collect_view_sources(base, sources);
            }
            HirExprKind::Try(base) => self.collect_view_sources(base, sources),
            HirExprKind::Call { callee, args, .. } => match views::callee_resolution(callee) {
                Some(Resolution::Builtin(
                    BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                )) => {
                    if let Some(arg) = args.first() {
                        self.collect_view_sources(&arg.value, sources);
                    }
                }
                Some(Resolution::Def(did)) => {
                    if let Some(sig) = self.fn_sigs.get(did) {
                        let slots = views::call_arg_param_indices(sig, false, args);
                        let gen = if sig.return_loans.is_empty() {
                            let arg_exprs: Vec<_> = slots
                                .iter()
                                .map(|&(ai, pi)| (pi, &args[ai].value))
                                .collect();
                            views::generic_ret_borrowed_params(
                                self.hir,
                                sig,
                                self.expr_types.get(&expr.id),
                                None,
                                &arg_exprs,
                                &self.expr_types,
                            )
                        } else {
                            Vec::new()
                        };
                        for (arg_index, param_index) in slots {
                            if sig.return_loans.borrows_param(param_index)
                                || gen.contains(&param_index)
                            {
                                self.collect_view_sources(&args[arg_index].value, sources);
                            }
                        }
                    }
                }
                _ => {}
            },
            HirExprKind::MethodCall { base, method, args, .. } => {
                let mut added_alias_places = false;
                if self
                    .expr_types
                    .get(&expr.id)
                    .is_some_and(views::type_is_view_alias)
                {
                    let places = views::storage_place_paths(
                        self.hir,
                        expr,
                        &self.expr_types,
                        &self.fn_sigs,
                        &self.call_trait_ids,
                        &self.borrowed_views,
                    );
                    if !places.is_empty() {
                        for place in places {
                            add(place);
                        }
                        added_alias_places = true;
                    }
                }
                if !added_alias_places
                    && matches!(
                        views::collection_return_loan(
                            self.hir,
                            &self.expr_types,
                            base,
                            method,
                            self.expr_types.get(&expr.id),
                        ),
                        Some(true)
                    )
                {
                    if let Some(place) = views::place_path_from_expr(base) {
                        add(place);
                    }
                }
                let sig = views::resolve_method_def(self.hir, base, method, expr.id, &self.expr_types, &self.call_trait_ids)
                    .and_then(|mid| self.fn_sigs.get(&mid));
                if let Some(sig) = sig {
                    let slots = views::call_arg_param_indices(sig, true, args);
                    let gen = if sig.return_loans.is_empty() {
                        let mut arg_exprs = if sig.has_receiver { vec![(0, base.as_ref())] } else { Vec::new() };
                        arg_exprs.extend(slots.iter().map(|&(ai, pi)| (pi, &args[ai].value)));
                        views::generic_ret_borrowed_params(
                            self.hir,
                            sig,
                            self.expr_types.get(&expr.id),
                            None,
                            &arg_exprs,
                            &self.expr_types,
                        )
                    } else {
                        Vec::new()
                    };
                    if sig.has_receiver && (sig.return_loans.borrows_param(0) || gen.contains(&0)) {
                        self.collect_view_sources(base, sources);
                    }
                    for (arg_index, param_index) in slots {
                        if sig.return_loans.borrows_param(param_index)
                            || gen.contains(&param_index)
                        {
                            self.collect_view_sources(&args[arg_index].value, sources);
                        }
                    }
                } else {
                    self.collect_view_sources(base, sources);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_view_sources(&arm.body, sources);
                }
            }
            HirExprKind::Block(block) => {
                if let Some(tail) = &block.tail {
                    self.collect_view_sources(tail, sources);
                }
            }
            HirExprKind::Loop { label, body } => {
                let mut values = Vec::new();
                views::for_each_loop_break_block_for(body, label.as_deref(), &mut |value| values.push(value));
                for value in values {
                    self.collect_view_sources(value, sources);
                }
            }
            HirExprKind::Break { value: Some(value), .. } => self.collect_view_sources(value, sources),
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                for e in elems {
                    self.collect_view_sources(e, sources);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => self.collect_view_sources(value, sources),
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_view_sources(k, sources);
                    self.collect_view_sources(v, sources);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_view_sources(e, sources);
                }
                if let Some(r) = rest {
                    self.collect_view_sources(r, sources);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for arg in args {
                    self.collect_view_sources(&arg.value, sources);
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_view_sources(tail, sources);
                }
                if let Some(other) = else_branch {
                    self.collect_view_sources(other, sources);
                }
            }
            HirExprKind::Provide { body, .. } => {
                if let Some(tail) = &body.tail {
                    self.collect_view_sources(tail, sources);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn check_escaping_return(&mut self, expr: &HirExpr, ret_ty: &Ty) {
        let resolved = self.tctx.resolve(ret_ty);
        if self.temp_row_view_ids.contains(&expr.id) {
            self.diagnostics.push(
                Diagnostic::error("borrowed view of non-Copy Vec element cannot escape this function")
                    .with_code("E0409")
                    .with_primary(expr.span, "view derived from temporary row borrow"),
            );
            return;
        }
        let fn_ret_ty = self
            .cur_ret_ty
            .clone()
            .map(|t| self.tctx.zonk(&t, true))
            .unwrap_or_else(|| self.tctx.zonk(ret_ty, true));
        if (views::uses_t05_view_rules_in(self.hir, &fn_ret_ty)
            || matches!(fn_ret_ty, Ty::Str | Ty::Slice(_)))
            && !matches!(fn_ret_ty, Ty::ColumnsView { .. })
        {
            if let Some(fid) = self.current_fn_id {
                if let (Some(f), Some(sig)) = (self.hir.fns.get(&fid), self.fn_sigs.get(&fid)) {
                    let mut view_diags = Vec::new();
                    views::check_return_view_expr(
                        self.hir,
                        &f.name,
                        &f.params,
                        sig.return_loans,
                        f.return_from.is_some(),
                        expr,
                        &fn_ret_ty,
                        &self.expr_types,
                        &self.local_types,
                        &self.fn_sigs,
                        &self.call_trait_ids,
                        &self.borrowed_views,
                        &mut view_diags,
                    );
                    for d in view_diags {
                        self.diagnostics.push(d);
                    }
                    return;
                }
            }
        }
        if matches!(resolved, Ty::Slice(_)) {
            if matches!(self.expr_types.get(&expr.id), Some(Ty::Array(..) | Ty::VecList(_))) {
                self.diagnostics.push(Diagnostic::error("a view of temporary array or vector storage cannot escape this function")
                    .with_code("E0409").with_primary(expr.span, "borrowed storage expires on return"));
                return;
            }
            match &expr.kind {
                HirExprKind::If { then_branch, else_branch, .. } => {
                    if let Some(tail) = &then_branch.tail { self.check_escaping_return(tail, &resolved); }
                    if let Some(other) = else_branch { self.check_escaping_return(other, &resolved); }
                    return;
                }
                HirExprKind::Block(block) => {
                    if let Some(tail) = &block.tail { self.check_escaping_return(tail, &resolved); }
                    return;
                }
                _ => {}
            }
            for owner in self.view_owners(expr) {
                if !self.current_fn_params.contains(&owner) {
                    let owner_name = self.hir.local(owner).map(|l| l.name.as_str()).unwrap_or("?");
                    let owner_span = self.hir.local(owner).map(|l| l.span);
                    let mut diag = Diagnostic::error(format!(
                        "borrowed view derived from local `{owner_name}` cannot escape this function"
                    ))
                    .with_code("E0409")
                    .with_primary(expr.span, "borrowed view escapes local owner");
                    if let Some(os) = owner_span {
                        diag = diag.with_secondary(os, format!("local `{owner_name}` is destroyed on return"));
                    }
                    diag = diag.with_help(
                        "return an owned value or write results into a caller-provided `mut` buffer",
                    );
                    self.diagnostics.push(diag);
                }
            }
        } else if contains_view(self.hir, &self.tctx.zonk(ret_ty, true)) {
            self.diagnostics.push(Diagnostic::error("a nested borrowed view cannot escape this function")
                .with_code("E0409").with_primary(expr.span, "returning a value containing borrowed storage")
                .with_help("return owned elements or write to a caller-provided buffer"));
        } else if ty_may_contain_fn(&self.tctx.zonk(ret_ty, false)) {
            let mut caps = Vec::new();
            self.collect_escaping_closure_caps(expr, &mut caps);
            let is_stored_closure = matches!(&fn_ret_ty, Ty::Closure { .. })
                || matches!(&fn_ret_ty, Ty::Box(inner) if matches!(inner.as_ref(), Ty::Closure { .. }));
            if is_stored_closure {
                caps.retain(|(lid, _)| {
                    self.local_types.get(lid).is_some_and(|t| {
                        let z = self.tctx.zonk(t, true);
                        views::contains_return_view_in(self.hir, &z)
                    })
                });
            }
            if let Some(&(cap_lid, cap_span)) = caps.first() {
                let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "closure capturing local `{cap_name}` cannot escape this function"
                    ))
                    .with_code("E0409")
                    .with_primary(expr.span, "escaping closure")
                    .with_secondary(cap_span, format!("captures local `{cap_name}` here"))
                    .with_help("return an owned struct holding the required state instead of a capturing closure"),
                );
            }
        }
        self.check_escaping_table_handle(expr, &fn_ret_ty);
    }

    fn check_escaping_table_handle(&mut self, expr: &HirExpr, ret_ty: &Ty) {
        if !ty_contains_id(self.hir, ret_ty, &mut HashSet::new()) {
            return;
        }
        let mut sources: HashMap<LocalId, Vec<LocalId>> = HashMap::new();
        let mut returned_arenas: HashMap<LocalId, Vec<LocalId>> = HashMap::new();
        let mut arena_locals: HashSet<LocalId> = HashSet::new();
        for (&lid, ty) in &self.local_types {
            let resolved = self.tctx.zonk(ty, true);
            if ty_contains_table(self.hir, &resolved, &mut HashSet::new()) {
                arena_locals.insert(lid);
            }
        }
        if let Some(fid) = self.current_fn_id {
            if let Some(f) = self.hir.fns.get(&fid) {
                if let Some(body) = &f.body {
                    collect_block_handle_sources(
                        body,
                        &arena_locals,
                        &mut sources,
                        &mut returned_arenas,
                    );
                }
            }
        }
        let mut escaped = Vec::new();
        collect_expr_handle_owners(expr, &arena_locals, &sources, &mut escaped);
        let mut kept = HashSet::new();
        collect_expr_returned_arenas(expr, &arena_locals, &returned_arenas, &mut kept);
        for owner in escaped {
            if self.current_fn_params.contains(&owner) || kept.contains(&owner) {
                continue;
            }
            let owner_name = self.hir.local(owner).map(|l| l.name.as_str()).unwrap_or("?");
            let owner_span = self.hir.local(owner).map(|l| l.span);
            let mut diag = Diagnostic::error(format!(
                "handle `Id<T>` derived from local arena `{owner_name}` cannot escape this function"
            ))
            .with_code("E0409")
            .with_primary(expr.span, "handle outlives its owning arena");
            if let Some(os) = owner_span {
                diag = diag.with_secondary(
                    os,
                    format!("arena `{owner_name}` is destroyed when this function returns"),
                );
            }
            diag = diag.with_help(
                "pass `mut arena: table<T>` from the caller or return the owning `table<T>` alongside the handle",
            );
            self.diagnostics.push(diag);
            return;
        }
    }
}

fn ty_contains_id(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    ty_matches_recursive(hir, ty, visited, &|t| matches!(t, Ty::Id(_)))
}

fn ty_contains_table(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    ty_matches_recursive(hir, ty, visited, &|t| matches!(t, Ty::Table(_)))
}

fn ty_matches_recursive(
    hir: &HirModule,
    ty: &Ty,
    visited: &mut HashSet<DefId>,
    pred: &impl Fn(&Ty) -> bool,
) -> bool {
    if pred(ty) {
        return true;
    }
    match ty {
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::VecList(t)
        | Ty::Set(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Box(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Owned(t) => ty_matches_recursive(hir, t, visited, pred),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            ty_matches_recursive(hir, a, visited, pred)
                || ty_matches_recursive(hir, b, visited, pred)
        }
        Ty::Tuple(ts) => ts.iter().any(|t| ty_matches_recursive(hir, t, visited, pred)),
        Ty::Named(id, args) => {
            if !visited.insert(*id) {
                return false;
            }
            let found = hir.structs.get(id).is_some_and(|s| {
                s.fields.iter().any(|f| {
                    let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                    ty_matches_recursive(hir, &fty, visited, pred)
                })
            }) || hir.enums.get(id).is_some_and(|e| {
                e.variants.iter().any(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => false,
                    slime_hir::HirVariantKind::Tuple(ts) => ts.iter().any(|t| {
                        let fty = subst_ty(&resolve_hir_type(hir, t), args);
                        ty_matches_recursive(hir, &fty, visited, pred)
                    }),
                    slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                        let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                        ty_matches_recursive(hir, &fty, visited, pred)
                    }),
                })
            });
            visited.remove(id);
            found
        }
        _ => false,
    }
}

fn expr_root_local(expr: &HirExpr) -> Option<LocalId> {
    match &expr.kind {
        HirExprKind::Path { res: Resolution::Local(lid), .. } => Some(*lid),
        HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => expr_root_local(base),
        _ => None,
    }
}

fn push_unique(out: &mut Vec<LocalId>, id: LocalId) {
    if !out.contains(&id) {
        out.push(id);
    }
}

fn collect_expr_handle_owners(
    expr: &HirExpr,
    arena_locals: &HashSet<LocalId>,
    sources: &HashMap<LocalId, Vec<LocalId>>,
    out: &mut Vec<LocalId>,
) {
    match &expr.kind {
        HirExprKind::MethodCall { base, method, args, .. } => {
            if let Some(root) = expr_root_local(base) {
                if arena_locals.contains(&root)
                    && !matches!(method.as_str(), "new" | "with_capacity" | "len" | "is_empty")
                {
                    push_unique(out, root);
                }
            }
            collect_expr_handle_owners(base, arena_locals, sources, out);
            for a in args {
                collect_expr_handle_owners(&a.value, arena_locals, sources, out);
            }
        }
        HirExprKind::Path { res: Resolution::Local(lid), .. } => {
            if let Some(owners) = sources.get(lid) {
                for &o in owners {
                    push_unique(out, o);
                }
            }
        }
        HirExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_handle_owners(&a.value, arena_locals, sources, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_handle_owners(e, arena_locals, sources, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_handle_owners(e, arena_locals, sources, out);
            }
            if let Some(r) = rest {
                collect_expr_handle_owners(r, arena_locals, sources, out);
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_expr_handle_owners(&a.value, arena_locals, sources, out);
            }
        }
        HirExprKind::If { then_branch, else_branch, .. } => {
            if let Some(t) = &then_branch.tail {
                collect_expr_handle_owners(t, arena_locals, sources, out);
            }
            if let Some(e) = else_branch {
                collect_expr_handle_owners(e, arena_locals, sources, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_expr_handle_owners(&arm.body, arena_locals, sources, out);
            }
        }
        HirExprKind::Block(b) => {
            if let Some(t) = &b.tail {
                collect_expr_handle_owners(t, arena_locals, sources, out);
            }
        }
        HirExprKind::Field { base, .. } | HirExprKind::Try(base) | HirExprKind::TypeApply { expr: base, .. } => {
            collect_expr_handle_owners(base, arena_locals, sources, out);
        }
        _ => {}
    }
}

fn collect_expr_returned_arenas(
    expr: &HirExpr,
    arena_locals: &HashSet<LocalId>,
    returned_arenas: &HashMap<LocalId, Vec<LocalId>>,
    out: &mut HashSet<LocalId>,
) {
    match &expr.kind {
        HirExprKind::Path { res: Resolution::Local(lid), .. } => {
            if arena_locals.contains(lid) {
                out.insert(*lid);
            }
            if let Some(list) = returned_arenas.get(lid) {
                out.extend(list.iter().copied());
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_returned_arenas(e, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_returned_arenas(e, arena_locals, returned_arenas, out);
            }
            if let Some(r) = rest {
                collect_expr_returned_arenas(r, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_returned_arenas(&a.value, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_expr_returned_arenas(&a.value, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::Block(b) => {
            if let Some(t) = &b.tail {
                collect_expr_returned_arenas(t, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::If { then_branch, else_branch, .. } => {
            if let Some(t) = &then_branch.tail {
                collect_expr_returned_arenas(t, arena_locals, returned_arenas, out);
            }
            if let Some(e) = else_branch {
                collect_expr_returned_arenas(e, arena_locals, returned_arenas, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_expr_returned_arenas(&arm.body, arena_locals, returned_arenas, out);
            }
        }
        _ => {}
    }
}

fn collect_block_handle_sources(
    block: &HirBlock,
    arena_locals: &HashSet<LocalId>,
    sources: &mut HashMap<LocalId, Vec<LocalId>>,
    returned_arenas: &mut HashMap<LocalId, Vec<LocalId>>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, init, .. } => {
                let mut owners = Vec::new();
                collect_expr_handle_owners(init, arena_locals, sources, &mut owners);
                let mut arenas = HashSet::new();
                collect_expr_returned_arenas(init, arena_locals, returned_arenas, &mut arenas);
                if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                    if !owners.is_empty() {
                        sources.entry(*local).or_default().extend(owners);
                    }
                    if !arenas.is_empty() {
                        returned_arenas.entry(*local).or_default().extend(arenas);
                    }
                }
            }
            HirStmtKind::Expr { expr: e, .. } => {
                collect_nested_handle_sources(e, arena_locals, sources, returned_arenas);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_nested_handle_sources(tail, arena_locals, sources, returned_arenas);
    }
}

fn collect_nested_handle_sources(
    expr: &HirExpr,
    arena_locals: &HashSet<LocalId>,
    sources: &mut HashMap<LocalId, Vec<LocalId>>,
    returned_arenas: &mut HashMap<LocalId, Vec<LocalId>>,
) {
    match &expr.kind {
        HirExprKind::Block(b) => collect_block_handle_sources(b, arena_locals, sources, returned_arenas),
        HirExprKind::If { then_branch, else_branch, .. } => {
            collect_block_handle_sources(then_branch, arena_locals, sources, returned_arenas);
            if let Some(other) = else_branch {
                collect_nested_handle_sources(other, arena_locals, sources, returned_arenas);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_nested_handle_sources(&arm.body, arena_locals, sources, returned_arenas);
            }
        }
        _ => {}
    }
}
