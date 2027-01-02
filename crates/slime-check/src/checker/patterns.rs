use super::*;


impl Checker<'_> {
    pub(crate) fn check_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        expected: Option<&Ty>,
        match_span: Span,
    ) -> Ty {
        // Indexed patterns inspect an element in place. Non-copy payloads
        // are shared borrows, which MIR verifies cannot escape as owners.
        // A field selected from an indexed row stays in that same place.
        // The checker propagates non_copy_index_ids through field accesses.
        self.borrowed_place_exprs.insert(scrutinee.id);
        let previous = self.split_scrutinee.replace(scrutinee.id);
        let sc_ty = self.check_expr(scrutinee, None);
        self.split_scrutinee = previous;
        let split = match &scrutinee.kind {
            HirExprKind::MethodCall { base, method, .. } if method == "split_at_mut" || method == "split_at" =>
                self.place_root_local(base).map(|owner| (owner, method == "split_at_mut")),
            _ => None,
        };
        let sc_resolved = self.tctx.resolve(&sc_ty);
        // Only a direct built-in sum parameter can transfer an owned
        // payload. A projected field, indexed row or view stays borrowed.
        let source = match (&scrutinee.kind, &sc_resolved) {
            (HirExprKind::Path { res: Resolution::Local(local), .. }, Ty::Option(_) | Ty::Result(..)) =>
                self.sum_bindings.get(local).copied().or_else(|| {
                    let f = self.hir.fns.get(&self.current_fn_id?)?;
                    f.params.iter().position(|p| p.local == *local && p.mode == ParamMode::Read)
                }),
            _ => None,
        };
        let scrutinee_aliases = self.view_alias_places(scrutinee);
        let indexed = self.non_copy_index_ids.contains(&scrutinee.id)
            || matches!(scrutinee.kind, HirExprKind::Index { .. });
        // Lowering also inspects non-owning parameters in place through a dereference.
        // A take parameter belongs to this frame and cannot lend its payload back.
        let borrowed = indexed || self.place_root_local(scrutinee).is_some_and(|root| {
            self.current_fn_id
                .and_then(|id| self.hir.fns.get(&id))
                .is_some_and(|f| f.params.iter().any(|p| p.local == root && p.mode != ParamMode::Take))
        });
        if let Ty::Named(id, _) = &sc_resolved {
            if !borrowed && self.hir.enums.contains_key(id) {
                // Discriminant-only matches never bind a payload. The original
                // storage is still owned on both success and mismatch.
                let mut bindings = HashSet::new();
                for arm in arms {
                    collect_pat_locals(&arm.pattern, &mut bindings);
                }
                if !bindings.is_empty() || self.hir.def(*id).is_some_and(|d| d.attrs.is_linear) {
                    self.mark_moved_if_non_copy(scrutinee, &sc_resolved);
                }
            }
        }
        let mut out_ty = expected
            .cloned()
            .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
        let before_moved = self.moved_locals.clone();
        let mut merged_moved: Option<HashMap<LocalId, Span>> = None;
        self.view_branches.begin();
        for arm in arms {
            let saved_scope = self.in_scope_locals.len();
            self.moved_locals = before_moved.clone();
            let prev_match_arm = self.in_match_arm;
            self.in_match_arm = true;
            self.bind_pattern(&arm.pattern, &sc_resolved);
            if let Some(index) = source {
                let mut locals = HashSet::new();
                collect_pat_locals(&arm.pattern, &mut locals);
                self.sum_bindings.extend(locals.into_iter().map(|local| (local, index)));
            }
            self.in_match_arm = prev_match_arm;
            let depth = self.split_owners.len();
            if let Some((owner, mutable)) = split {
                let mut locals = HashSet::new();
                collect_pat_locals(&arm.pattern, &mut locals);
                if mutable && !locals.is_empty() {
                    self.split_owners.push((owner, scrutinee.span));
                    // A split of a borrowed view also borrows its backing collection.
                    // Growing that collection can relocate both halves.
                    if let Some(view) = self.borrowed_views.get(&owner) {
                        for backing in PlacePath::roots(&view.sources) {
                            if backing != owner {
                                self.split_owners.push((backing, scrutinee.span));
                            }
                        }
                    }
                }
                for local in locals {
                    // Mutable halves are distinct owners until the arm ends.
                    // A nested view must be invalidated only by writes to its own half.
                    if !mutable {
                        self.shared_slices.insert(local);
                        self.borrowed_views.insert(local, BorrowedViewInfo { fields: Box::default(), sources: vec![PlacePath::local(owner)], view_aliases: Vec::new(), string_init: None, col_fields: None, invalidated_at: None });
                    }
                }
            } else if views::contains_return_view_in(self.hir, &self.tctx.zonk(&sc_resolved, false)) {
                let owners = self.view_sources(scrutinee);
                if !owners.is_empty() || self.is_static_view_expr(scrutinee) {
                    self.record_borrowed_view_pattern(&arm.pattern, &owners, None);
                }
            }
            // Matching borrowed storage binds non-Copy payloads in place.
            // Even a binding typed String can be an alias of the collection.
            if borrowed {
                if let Some(place) = self.extract_place_path(scrutinee) {
                    let mut bound = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut bound);
                    for id in bound {
                        if self.local_types.get(&id).is_some_and(|ty| !self.copy_proven(ty)) {
                            self.borrowed_views.entry(id).or_default().sources.push(place.clone());
                        }
                    }
                }
            }
            if !scrutinee_aliases.is_empty() {
                self.record_pattern_view_aliases(&arm.pattern, &scrutinee_aliases, false);
            }
            if let Some(ref g) = arm.guard {
                let gty = self.check_expr(g, Some(&Ty::Bool));
                if !self.tctx.unify(&gty, &Ty::Bool) {
                    self.type_mismatch(g.span, &Ty::Bool, &gty);
                }
            }
            let bty = self.check_expr(&arm.body, Some(&out_ty));
            self.in_scope_locals.truncate(saved_scope);
            self.split_owners.truncate(depth);
            self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || bty != Ty::Never);
            if bty != Ty::Never {
                let arm_moved = self.moved_locals.clone();
                match &mut merged_moved {
                    None => merged_moved = Some(arm_moved),
                    Some(acc) => {
                        for (k, v) in arm_moved {
                            acc.entry(k).or_insert(v);
                        }
                    }
                }
            }
            if !self.tctx.unify(&out_ty, &bty) {
                let out_r = self.tctx.resolve(&out_ty);
                let bty_r = self.tctx.resolve(&bty);
                let view_str_pair = |x: &Ty, y: &Ty| {
                    matches!((x, y), (Ty::View(inner) | Ty::MutView(inner), Ty::Str)
                        if self.tctx.resolve(inner) == Ty::String)
                };
                if expected.is_none() && view_str_pair(&out_r, &bty_r) {
                    out_ty = Ty::Str;
                } else if view_str_pair(&bty_r, &out_r) {
                    // `view String` coerces to `str` during MIR lowering.
                } else {
                    self.type_mismatch(arm.body.span, &out_ty, &bty);
                }
            }
            if matches!(self.tctx.resolve(&out_ty), Ty::Infer(_)) && !matches!(bty, Ty::Never) {
                out_ty = bty;
            }
        }
        self.view_branches.end(&mut self.borrowed_views);
        // Only reachable arm exits contribute a type at the join.
        let diverges = merged_moved.is_none();
        self.moved_locals = merged_moved.unwrap_or(before_moved);
        let ty = self.tctx.zonk(&sc_resolved, true);
        if let Some(diagnostic) = check_match_exhaustiveness(
            self.hir, &ty, arms, match_span, self.pointer_width, &|t| self.lower_hir_type(t),
        ) {
            self.diagnostics.push(diagnostic);
        }
        if diverges { Ty::Never } else { out_ty }
    }

    pub(crate) fn bind_positional<'t>(&mut self, span: Span, patterns: &[HirPattern], types: impl ExactSizeIterator<Item = &'t Ty>) {
        if patterns.len() != types.len() {
            self.invalid_pattern(span, format!("expected {} pattern field(s), found {}", types.len(), patterns.len()));
            return;
        }
        for (pattern, ty) in patterns.iter().zip(types) {
            self.bind_pattern(pattern, ty);
        }
    }

    pub(crate) fn bind_constructor(&mut self, pat: &HirPattern, ty: &Ty) {
        use crate::exhaust::{constructor_fields, Form};
        use HirEnumPatPayload as Payload;
        use HirPatternKind as Pat;

        if matches!(ty, Ty::Error | Ty::Never) {
            return;
        }
        let Some((form, types)) = constructor_fields(self.hir, ty, &pat.kind, self.pointer_width, &|t| self.lower_hir_type(t)) else {
            if let Pat::Path(res, _) | Pat::TupleStruct { res, .. } | Pat::Struct { res, .. } = &pat.kind {
                if let (Resolution::Variant(found, _) | Resolution::Def(found), Ty::Named(expected, _)) = (res, ty) {
                    if found != expected {
                        self.type_mismatch(pat.span, ty, &Ty::Named(*found, Vec::new()));
                        return;
                    }
                }
            }
            self.invalid_pattern(pat.span, format!("constructor does not belong to `{}`", ty.display(self.hir)));
            return;
        };
        match &pat.kind {
            Pat::Path(..) | Pat::EnumShorthand { payload: Payload::Unit, .. } if form == Form::Unit => {}
            Pat::TupleStruct { fields, .. } | Pat::EnumShorthand { payload: Payload::Tuple(fields), .. }
                if form == Form::Tuple => {
                self.bind_positional(pat.span, fields, types.iter().map(|(_, ty)| ty));
            }
            Pat::Struct { fields, .. } | Pat::EnumShorthand { payload: Payload::Struct { fields, .. }, .. }
                if form == Form::Record => {
                let mut seen = HashSet::new();
                for field in fields {
                    let Some((_, ty)) = types.iter().find(|(name, _)| *name == Some(&field.name)) else {
                        self.invalid_pattern(field.span, format!("unknown pattern field `{}`", field.name));
                        continue;
                    };
                    if !seen.insert(&field.name) {
                        self.invalid_pattern(field.span, format!("duplicate pattern field `{}`", field.name));
                    }
                    if let Some(local) = field.shorthand_local {
                        self.local_types.insert(local, ty.clone());
                        self.push_scope_local(local);
                    }
                    if let Some(inner) = &field.pattern {
                        self.bind_pattern(inner, ty);
                    }
                }
            }
            _ => self.invalid_pattern(pat.span, "pattern does not match the declared payload shape"),
        }
    }

    pub(crate) fn bind_pattern(&mut self, pat: &HirPattern, ty: &Ty) {
        let resolved = self.tctx.resolve(ty);
        match &pat.kind {
            HirPatternKind::Wildcard | HirPatternKind::Error => {}
            HirPatternKind::Binding {
                local,
                name,
                is_mut,
                subpattern,
            } => {
                if self.in_match_arm
                    && !*is_mut
                    && subpattern.is_none()
                    && name.starts_with(|c: char| c.is_ascii_uppercase())
                {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "unknown constant or enum variant `{name}` in `match` pattern"
                        ))
                        .with_code("E0211")
                        .with_primary(
                            pat.span,
                            "capitalized names in `match` arms must refer to a constant or enum variant",
                        )
                        .with_help(
                            "check the spelling, qualify an enum variant as `Type.Variant`, or use a lowercase name to bind a variable",
                        ),
                    );
                }
                self.local_types.insert(*local, resolved.clone());
                self.push_scope_local(*local);
                if let Some(sub) = subpattern {
                    self.bind_pattern(sub, &resolved);
                    // The outer binding owns the whole value. A second move
                    // of one of its fields would give two owners of that field.
                    let mut inner = HashSet::new();
                    collect_pat_locals(sub, &mut inner);
                    if inner.iter().filter_map(|id| self.local_types.get(id))
                        .any(|ty| !self.copy_proven(&self.tctx.zonk(ty, true))) {
                        self.invalid_pattern(sub.span, "cannot move a non-Copy field out of an @ binding");
                    }
                }
            }
            HirPatternKind::Tuple(elems) => {
                if let Ty::Tuple(ts) = resolved {
                    self.bind_positional(pat.span, elems, ts.iter());
                } else if !elems.is_empty() || resolved != Ty::Unit {
                    if resolved != Ty::Error {
                        self.invalid_pattern(pat.span, "expected a tuple");
                    }
                    for p in elems {
                        self.bind_pattern(p, &Ty::Error);
                    }
                }
            }
            HirPatternKind::Slice(elems) => {
                let elem_ty = match resolved {
                    Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) => *t,
                    _ => Ty::Error,
                };
                for p in elems {
                    self.bind_pattern(p, &elem_ty);
                }
            }
            HirPatternKind::Or(alts) => {
                for a in alts {
                    self.bind_pattern(a, &resolved);
                }
            }
            HirPatternKind::Path(Resolution::Def(did), _) if self.const_types.contains_key(did) => {
                if self.hir.consts.get(did).is_some_and(|c| c.is_once) {
                    self.diagnostics.push(
                        Diagnostic::error("`@once const` cannot be used as a pattern")
                            .with_code("E0301")
                            .with_primary(pat.span, "lazy runtime storage is not a compile-time constant"),
                    );
                }
                let ty = self.const_types[did].clone();
                if !matches!(ty, Ty::Int(_) | Ty::Float(_) | Ty::Bool) {
                    self.diagnostics.push(Diagnostic::error("constant patterns require a scalar value")
                        .with_code("E0301").with_primary(pat.span, "expected an integer, float or bool"));
                } else if !self.tctx.unify(&ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &ty);
                }
                self.expr_types.insert(pat.id, ty);
            }
            HirPatternKind::Path(..) | HirPatternKind::TupleStruct { .. }
            | HirPatternKind::Struct { .. } | HirPatternKind::EnumShorthand { .. } => {
                self.bind_constructor(pat, &resolved);
                // MIR erases all three to u32. Preserve the namespace for
                // shorthand constructors in nested patterns.
                if matches!(resolved, Ty::IoError | Ty::DbError | Ty::FmtError) {
                    self.expr_types.insert(pat.id, resolved);
                }
            }
            HirPatternKind::Literal { lit: lit @ Literal::Int { suffix, .. }, negated } => {
                let pattern_ty = suffix.as_deref().and_then(IntTy::from_suffix)
                    .map(Ty::Int).unwrap_or_else(|| self.tctx.fresh(InferKind::Int));
                if !self.tctx.unify(&pattern_ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &pattern_ty);
                }
                self.expr_types.insert(pat.id, pattern_ty);
                self.record_integer(pat.id, pat.span, lit, *negated);
            }
            HirPatternKind::Literal { lit: Literal::Float { suffix, .. }, .. } => {
                let pattern_ty = suffix.as_deref().and_then(FloatTy::from_suffix)
                    .map(Ty::Float).unwrap_or_else(|| self.tctx.fresh(InferKind::Float));
                if !self.tctx.unify(&pattern_ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &pattern_ty);
                }
                self.expr_types.insert(pat.id, pattern_ty);
            }
            HirPatternKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end) {
                    let numeric_constant = matches!(&bound.kind, HirPatternKind::Path(Resolution::Def(did), _)
                        if matches!(self.const_types.get(did), Some(Ty::Int(_) | Ty::Float(_))));
                    if numeric_constant || matches!(bound.kind, HirPatternKind::Literal { lit: Literal::Int { .. } | Literal::Float { .. }, .. }) {
                        self.bind_pattern(bound, &resolved);
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("range patterns require numeric bounds")
                                .with_code("E0301").with_primary(bound.span, "expected an integer or float"),
                        );
                    }
                }
            }
            HirPatternKind::Literal { lit: Literal::Bool(_), .. } => {
                if !self.tctx.unify(&resolved, &Ty::Bool) {
                    self.type_mismatch(pat.span, &resolved, &Ty::Bool);
                }
            }
            HirPatternKind::Literal { .. } => {}
        }
    }

    pub(crate) fn push_scope_local(&mut self, local: LocalId) {
        if let Some(name) = self.hir.local(local).map(|l| l.name.as_str()) {
            if name != "_" {
                self.in_scope_locals.push(local);
            }
        }
    }

}
