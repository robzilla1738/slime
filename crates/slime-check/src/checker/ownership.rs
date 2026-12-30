use super::*;


impl Checker<'_> {
    // Moving an owner requires exclusive access even if its containing local
    // stays initialized. Follow only result paths, never conditions or reads.
    pub(crate) fn record_move(&mut self, expr: &HirExpr, ty: &Ty) {
        match &expr.kind {
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.record_move(tail, ty);
                }
                if let Some(other) = else_branch {
                    self.record_move(other, ty);
                }
            }
            HirExprKind::Block(block) | HirExprKind::Provide { body: block, .. } => {
                if let Some(tail) = &block.tail {
                    self.record_move(tail, ty);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.record_move(&arm.body, ty);
                }
            }
            _ => {
                if let Some(place) = self.extract_place_path(expr) {
                    let ty = self.tctx.zonk(ty, true);
                    if !matches!(ty, Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::Fn { .. })
                        && !self.copy_proven(&ty)
                    {
                        self.move_access_exprs.insert(expr.id);
                        self.check_task_write(&place, expr.span);
                    }
                }
            }
        }
    }

    pub(crate) fn mark_moved_if_non_copy(&mut self, expr: &HirExpr, ty: &Ty) {
        if let HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } = &expr.kind
        {
            if segments.len() == 1 && !self.copy_proven(&self.tctx.zonk(ty, true)) {
                self.move_access_exprs.insert(expr.id);
                self.invalidate_borrowed_views(*lid, expr.span);
                self.moved_locals.insert(*lid, expr.span);
            }
        } else {
            self.record_move(expr, ty);
        }
    }

    pub(crate) fn extract_place_path(&self, expr: &HirExpr) -> Option<PlacePath> {
        let mut projs = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    segments,
                    res: Resolution::Local(lid),
                } if segments.len() == 1 => {
                    projs.reverse();
                    return Some(PlacePath { root: *lid, projs });
                }
                HirExprKind::Field { base, field, .. } => {
                    projs.push(PlaceProj::Field(field.clone()));
                    cur = base;
                }
                HirExprKind::Index { base, index } => {
                    projs.push(PlaceProj::from_index(index));
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    pub(crate) fn is_shared_binding(&self, id: LocalId) -> bool {
        self.local_types.get(&id) == Some(&Ty::Str) || self.shared_slices.contains(&id)
    }

    pub(crate) fn is_shared_view(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::Index { base, index } => {
                matches!(index.kind, HirExprKind::Range { .. }) || self.is_shared_view(base)
            }
            HirExprKind::Field { base, .. } => {
                // A mutable packet may replace a shared slice header. Only a
                // separate exclusive loan can authorize writes to its elements.
                let field_ty = self.expr_types.get(&expr.id).cloned().or_else(|| {
                    let (root, fields) = view_fields::field_path(expr)?;
                    fields.iter().try_fold(self.local_types.get(&root)?.clone(), |ty, field| {
                        match field {
                            PlaceProj::Field(name) => self.resolve_struct_field_ty(&ty, name),
                            PlaceProj::Index(_) => match ty { Ty::Array(elem, _) | Ty::Slice(elem) => Some(*elem), _ => None },
                            _ => None,
                        }
                    })
                });
                matches!(field_ty, Some(Ty::Slice(_) | Ty::View(_))) || self.is_shared_view(base)
            }
            HirExprKind::Path { res: Resolution::Local(id), .. } => self.shared_slices.contains(id),
            _ => false,
        }
    }

    pub(crate) fn place_root_local(&self, expr: &HirExpr) -> Option<LocalId> {
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } => return Some(*lid),
                HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => cur = base,
                _ => return None,
            }
        }
    }

    pub(crate) fn is_bare_local(&self, expr: &HirExpr) -> bool {
        matches!(
            &expr.kind,
            HirExprKind::Path {
                segments,
                res: Resolution::Local(_),
            } if segments.len() == 1
        )
    }

}
