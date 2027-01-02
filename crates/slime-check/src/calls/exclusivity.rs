use super::*;


impl Checker<'_> {
    pub(crate) fn check_exclusivity_in_args(&mut self, args: &[HirCallArg]) {
        type ArgPlace = (usize, ArgMode, PlacePath, Option<Vec<String>>, Span);
        type ClosureCaps = (usize, Vec<(LocalId, Span)>, Vec<(LocalId, Span)>);
        let mut places: Vec<ArgPlace> = Vec::new();
        let mut closure_caps: Vec<ClosureCaps> = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if let Some((place, col_fields)) = self.extract_place_path_and_cols(&a.value) {
                places.push((i, a.mode, place, col_fields, a.span));
            }
            if let HirExprKind::Closure { params, body, .. } = &a.value.kind {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(&|e| self.is_mut_receiver(e), body, &bound, &mut mut_caps);
                if !caps.is_empty() || !mut_caps.is_empty() {
                    closure_caps.push((i, caps, mut_caps));
                }
            } else if let HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } = &a.value.kind
            {
                if segments.len() == 1 {
                    if let Some((caps, mut_caps)) = self.closure_captures.get(lid) {
                        if !caps.is_empty() || !mut_caps.is_empty() {
                            closure_caps.push((i, caps.clone(), mut_caps.clone()));
                        }
                    }
                }
            }
        }
        for i in 0..places.len() {
            let (idx_i, mode_i, ref p_i, ref fi, span_i) = places[i];
            if mode_i != ArgMode::Mut {
                continue;
            }
            let mut reported = false;
            for (idx_j, _, ref p_j, ref fj, span_j) in &places {
                if idx_i == *idx_j {
                    continue;
                }
                // Scalar and vector arguments are evaluated into values before
                // the exclusive call loan begins. They retain no alias.
                let aliased_views = p_i.root != p_j.root && self.places_alias(p_i, p_j);
                let col_overlap = col_name_sets_overlap(
                    self.effective_col_fields(p_i.root, fi.as_deref()),
                    self.effective_col_fields(p_j.root, fj.as_deref()),
                );
                let same_place_overlap = if fi.is_some() || fj.is_some() {
                    p_i.root == p_j.root && p_i.projs == p_j.projs && col_overlap
                } else {
                    p_i.overlaps(p_j)
                };
                if same_place_overlap || (aliased_views && col_overlap) {
                    let value = &args[*idx_j].value;
                    if args[*idx_j].mode != ArgMode::Mut
                        && matches!(value.kind, HirExprKind::Path { .. } | HirExprKind::Field { .. } | HirExprKind::Index { .. }) {
                        let value_ty = self.check_expr(value, None);
                        if matches!(self.tctx.resolve(&value_ty),
                            Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Mat(_)) {
                            continue;
                        }
                    }
                    let pi_s = p_i.display(self.hir);
                    let pj_s = p_j.display(self.hir);
                    let help = if p_i.has_dynamic_index() || p_j.has_dynamic_index() {
                        "split the slice into disjoint views with `split_at_mut(mid)`, use `for_each_pair_mut` on a table, or copy scalar elements into temporaries"
                    } else {
                        "split disjoint struct fields or copy scalar values into temporaries before the call"
                    };
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutable access to `{pi_s}` overlaps with `{pj_s}`"
                        ))
                        .with_code("E0404")
                        .with_primary(span_i, "exclusive mutable access here")
                        .with_secondary(*span_j, "conflicting access in the same call")
                        .with_help(help),
                    );
                    reported = true;
                    break;
                }
            }
            if reported {
                continue;
            }
            for (idx_c, caps, _) in &closure_caps {
                if idx_i == *idx_c {
                    continue;
                }
                if let Some(&(cap_lid, cap_span)) =
                    caps.iter().find(|(lid, _)| self.views_alias(p_i.root, *lid))
                {
                    let pi_s = p_i.display(self.hir);
                    let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutable access to `{pi_s}` conflicts with closure capture of `{cap_name}`"
                        ))
                        .with_code("E0404")
                        .with_primary(span_i, "exclusive mutable access here")
                        .with_secondary(cap_span, format!("`{cap_name}` captured inside closure here"))
                        .with_help("copy needed scalar values into temporaries before the closure, or pass disjoint fields"),
                    );
                    break;
                }
            }
        }
        // Check closures that mutably capture an outer binding against any other argument
        // (including scalar reads) or another closure capturing the same/aliased binding.
        for (idx_c, _, mut_caps) in &closure_caps {
            for &(cap_lid, cap_span) in mut_caps {
                let mut conflicted = false;
                for (idx_j, _, ref p_j, _, span_j) in &places {
                    if *idx_c == *idx_j {
                        continue;
                    }
                    if self.views_alias(p_j.root, cap_lid) {
                        let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                        let pj_s = p_j.display(self.hir);
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: mutable closure capture of `{cap_name}` conflicts with `{pj_s}`"
                            ))
                            .with_code("E0404")
                            .with_primary(cap_span, format!("`{cap_name}` mutably captured inside closure here"))
                            .with_secondary(*span_j, "conflicting access in the same call")
                            .with_help("copy scalar values into a temporary before the call instead of reading the mutated local"),
                        );
                        conflicted = true;
                        break;
                    }
                }
                if conflicted {
                    continue;
                }
                for (idx_c2, caps2, _) in &closure_caps {
                    if *idx_c == *idx_c2 {
                        continue;
                    }
                    if let Some(&(_, span2)) =
                        caps2.iter().find(|(lid, _)| self.views_alias(cap_lid, *lid))
                    {
                        let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: mutable closure capture of `{cap_name}` conflicts with another closure capturing `{cap_name}`"
                            ))
                            .with_code("E0404")
                            .with_primary(cap_span, format!("`{cap_name}` mutably captured here"))
                            .with_secondary(span2, format!("`{cap_name}` also captured here"))
                            .with_help("avoid capturing the same mutable binding in multiple closures in one call"),
                        );
                        break;
                    }
                }
            }
        }
    }

    pub(crate) fn check_receiver_mut_exclusivity(
        &mut self,
        base: &HirExpr,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let Some(base_place) = self.extract_place_path(base) else {
            return;
        };
        for a in args {
            if let Some(arg_place) = self.extract_place_path(&a.value) {
                if base_place.overlaps(&arg_place)
                    || (base_place.root != arg_place.root && self.places_alias(&base_place, &arg_place))
                {
                    let bs = base_place.display(self.hir);
                    let as_s = arg_place.display(self.hir);
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutating receiver `{bs}` overlaps with argument `{as_s}`"
                        ))
                        .with_code("E0404")
                        .with_primary(call_span, "exclusive mutable receiver access here")
                        .with_secondary(a.span, "conflicting argument overlaps receiver")
                        .with_help("copy needed values into temporaries or split disjoint fields before the method call"),
                    );
                    return;
                }
            }
            if let HirExprKind::Closure { params, body, .. } = &a.value.kind {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                if let Some(&(_, cap_span)) =
                    caps.iter().find(|(lid, _)| self.views_alias(base_place.root, *lid))
                {
                    let bs = base_place.display(self.hir);
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutating receiver `{bs}` conflicts with closure capture"
                        ))
                        .with_code("E0404")
                        .with_primary(call_span, "exclusive mutable receiver access here")
                        .with_secondary(cap_span, "receiver captured inside closure here")
                        .with_help("copy scalar values before calling this mutating method, or use `retain_mut`/`for_each_pair_mut`"),
                    );
                    return;
                }
            } else if let HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } = &a.value.kind
            {
                if segments.len() == 1 {
                    if let Some((caps, _)) = self.closure_captures.get(lid) {
                        if let Some(&(_, cap_span)) =
                            caps.iter().find(|(cap_lid, _)| self.views_alias(base_place.root, *cap_lid))
                        {
                            let bs = base_place.display(self.hir);
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "Law of Exclusivity violation: mutating receiver `{bs}` conflicts with closure capture"
                                ))
                                .with_code("E0404")
                                .with_primary(call_span, "exclusive mutable receiver access here")
                                .with_secondary(cap_span, "receiver captured inside closure here")
                                .with_help("copy scalar values before calling this mutating method, or use `retain_mut`/`for_each_pair_mut`"),
                            );
                            return;
                        }
                    }
                }
            }
        }
    }

}
