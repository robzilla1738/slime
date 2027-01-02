//! Destination fields and backing places are different coordinates. A write
//! to packet.header.name replaces that slot, even if another slot still points
//! at the same string. The two checking passes use the same slot order.
use super::{loan_flow::Join, views, BorrowedViewInfo, Checker, PlacePath, PlaceProj};
use crate::ty::{subst_ty, Ty};
use slime_diagnostics::Span;
use slime_hir::{DefId, HirExpr, HirExprKind, LocalId, Resolution};

#[derive(Clone, Debug)]
pub(super) struct ViewField {
    pub path: Vec<PlaceProj>,
    pub sources: Vec<PlacePath>,
    pub invalidated_at: Option<(LocalId, Span)>,
}

impl Join for ViewField {
    fn join(&mut self, other: &Self) {
        debug_assert_eq!(self.path, other.path);
        for source in &other.sources {
            if !self.sources.contains(source) {
                self.sources.push(source.clone());
            }
        }
        self.invalidated_at = self.invalidated_at.or(other.invalidated_at);
    }
}

pub(super) enum Access {
    Read(Vec<PlaceProj>),
    Write,
}

pub(super) fn overlaps(a: &[PlaceProj], b: &[PlaceProj]) -> bool {
    a.iter().zip(b).all(|(x, y)| {
        x == y
            || matches!(
                (x, y),
                (PlaceProj::Index(None), PlaceProj::Index(_))
                    | (PlaceProj::Index(_), PlaceProj::Index(None))
            )
    })
}

impl ViewField {
    // A dynamic subscript may hit this field, but cannot definitely replace it.
    // A subscript into a slice is longer than the slot path and writes through it.
    pub(super) fn suffix(&self, prefix: &[PlaceProj]) -> Option<&[PlaceProj]> {
        self.path
            .get(prefix.len()..)
            .filter(|_| overlaps(&self.path, prefix))
    }

    pub(super) fn replaced_by(&self, prefix: &[PlaceProj]) -> bool {
        self.path.starts_with(prefix) && !prefix.contains(&PlaceProj::Index(None))
    }
}

pub(super) fn field_path(expr: &HirExpr) -> Option<(LocalId, Vec<PlaceProj>)> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(id),
            ..
        } => Some((*id, Vec::new())),
        HirExprKind::Field { base, field, .. } => {
            let (id, mut path) = field_path(base)?;
            path.push(PlaceProj::Field(field.clone()));
            Some((id, path))
        }
        HirExprKind::Index { base, index } if !matches!(index.kind, HirExprKind::Range { .. }) => {
            let (id, mut path) = field_path(base)?;
            path.push(PlaceProj::from_index(index));
            Some((id, path))
        }
        _ => None,
    }
}

/// Distribute a destination projection through literals, spread updates and
/// control flow. For a variable we still need the remaining source projection.
pub(super) fn field_values(
    expr: &HirExpr,
    path: &[PlaceProj],
    visit: &mut impl FnMut(&HirExpr, &[PlaceProj]),
) {
    views::for_each_view_result(expr, &mut |value| {
        if let Some((PlaceProj::Index(index), tail)) = path.split_first() {
            match &value.kind {
                HirExprKind::Array(items) => {
                    if let Some(i) = index {
                        if let Some(item) = items.get(*i as usize) {
                            field_values(item, tail, visit);
                        }
                    } else {
                        for item in items {
                            field_values(item, tail, visit);
                        }
                    }
                    return;
                }
                HirExprKind::ArrayRepeat { value, .. } => {
                    field_values(value, tail, visit);
                    return;
                }
                _ => {}
            }
        }
        if let (Some((PlaceProj::Field(name), tail)), HirExprKind::StructLit { fields, rest, .. }) =
            (path.split_first(), &value.kind)
        {
            if let Some((_, item, _)) = fields.iter().find(|(field, _, _)| field == name) {
                field_values(item, tail, visit);
                return;
            }
            if let Some(rest) = rest {
                field_values(rest, path, visit);
                return;
            }
        }
        visit(value, path);
    });
}

impl BorrowedViewInfo {
    pub(super) fn refresh_sources(&mut self) {
        self.sources.clear();
        self.invalidated_at = None;
        for field in &self.fields {
            self.invalidated_at = self.invalidated_at.or(field.invalidated_at);
            for source in &field.sources {
                if !self.sources.contains(source) {
                    self.sources.push(source.clone());
                }
            }
        }
    }
}

impl Checker<'_> {
    // The root path is checked before subscript expressions. Consume this
    // selection at the root so reads inside an index see the original binding.
    pub(super) fn select_view_read(&mut self, expr: &HirExpr) {
        if self.view_access.is_none() {
            if let Some((id, path)) = field_path(expr) {
                if self
                    .borrowed_views
                    .get(&id)
                    .is_some_and(|v| !v.fields.is_empty())
                {
                    self.view_access = Some(Access::Read(path));
                }
            }
        }
    }

    fn view_field_paths(
        &self,
        ty: &Ty,
        init: Option<&HirExpr>,
        path: &mut Vec<PlaceProj>,
        stack: &mut Vec<DefId>,
        out: &mut Vec<Vec<PlaceProj>>,
    ) {
        if let Ty::Array(elem, _) = ty {
            if !views::contains_return_view_in(self.hir, elem) {
                return;
            }
            // Bound the slot count by the explicit initializer. A repeat or an
            // opaque array gets a summary slot even for enormous array types.
            if let Some(HirExpr {
                kind: HirExprKind::Array(items),
                ..
            }) = init
            {
                for (i, item) in items.iter().enumerate() {
                    path.push(PlaceProj::Index(Some(i as i64)));
                    self.view_field_paths(elem, Some(item), path, stack, out);
                    path.pop();
                }
            } else {
                path.push(PlaceProj::Index(None));
                self.view_field_paths(elem, None, path, stack, out);
                path.pop();
            }
            return;
        }
        if let Ty::Named(id, args) = ty {
            if let Some(def) = self.hir.structs.get(id) {
                if stack.contains(id) {
                    return;
                }
                stack.push(*id);
                for field in &def.fields {
                    let ty = subst_ty(&self.lower_hir_type(&field.ty), args);
                    path.push(PlaceProj::Field(field.name.clone()));
                    let item = init.and_then(|e| {
                        let HirExprKind::StructLit { fields, .. } = &e.kind else {
                            return None;
                        };
                        fields
                            .iter()
                            .find(|(name, _, _)| name == &field.name)
                            .map(|(_, v, _)| v)
                    });
                    self.view_field_paths(&ty, item, path, stack, out);
                    path.pop();
                }
                stack.pop();
                return;
            }
        }
        if !path.is_empty() && views::contains_return_view_in(self.hir, ty) {
            out.push(path.clone());
        }
    }

    fn field_sources(&self, anchor: PlacePath, value: &HirExpr, path: &[PlaceProj]) -> Vec<PlacePath> {
        let mut sources = Vec::new();
        field_values(value, path, &mut |expr, rest| {
            if matches!(self.expr_types.get(&expr.id), Some(Ty::Never)) {
                return;
            }
            if let Some((root, mut prefix)) = field_path(expr) {
                prefix.extend_from_slice(rest);
                if let Some(view) = self
                    .borrowed_views
                    .get(&root)
                    .filter(|v| !v.fields.is_empty())
                {
                    for field in &view.fields {
                        if overlaps(&field.path, &prefix) {
                            for source in &field.sources {
                                if !sources.contains(source) {
                                    sources.push(source.clone());
                                }
                            }
                        }
                    }
                    return;
                }
            }
            let origins = self.view_sources(expr);
            if origins.is_empty() && !self.is_static_view_expr(expr) {
                // A temporary cannot acquire a parameter lifetime by being packaged.
                sources.push(anchor.clone());
            }
            for source in origins {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
        });
        sources
    }

    pub(super) fn bind_view_fields(&mut self, local: LocalId, ty: &Ty, init: &HirExpr) {
        let mut paths = Vec::new();
        self.view_field_paths(ty, Some(init), &mut Vec::new(), &mut Vec::new(), &mut paths);
        if paths.is_empty() {
            return;
        }
        let fields = paths
            .into_iter()
            .map(|path| ViewField {
                sources: self.field_sources(
                    PlacePath { root: local, projs: vec![PlaceProj::Temporary] },
                    init,
                    &path,
                ),
                path,
                invalidated_at: None,
            })
            .collect();
        let info = self.borrowed_views.entry(local).or_default();
        info.fields = fields;
        info.refresh_sources();
    }

    pub(super) fn rebind_view_fields(
        &mut self,
        local: LocalId,
        prefix: &[PlaceProj],
        value: &HirExpr,
    ) {
        let mut info = self.borrowed_views[&local].clone();
        for field in &mut info.fields {
            if let Some(rest) = field.suffix(prefix) {
                let next = ViewField {
                    sources: self.field_sources(PlacePath::local(local), value, rest),
                    path: field.path.clone(),
                    invalidated_at: None,
                };
                if self.conditional_writes || !field.replaced_by(prefix) {
                    field.join(&next);
                } else {
                    *field = next;
                }
            }
        }
        info.refresh_sources();
        self.view_branches
            .changing(local, &self.borrowed_views[&local]);
        self.borrowed_views.insert(local, info);
    }

    pub(super) fn projected_sources(&self, expr: &HirExpr) -> Option<Vec<PlacePath>> {
        let (root, path) = field_path(expr)?;
        let view = self
            .borrowed_views
            .get(&root)
            .filter(|v| !v.fields.is_empty())?;
        let mut sources = Vec::new();
        for field in &view.fields {
            if overlaps(&field.path, &path) {
                for source in &field.sources {
                    if !sources.contains(source) {
                        sources.push(source.clone());
                    }
                }
            }
        }
        if sources.is_empty() && !view.fields.iter().any(|f| overlaps(&f.path, &path)) {
            return Some(vec![PlacePath { root, projs: path }]);
        }
        Some(sources)
    }
}
