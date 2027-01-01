//! Place projection paths used by ownership, view, and exclusivity checks.
use super::*;

/// Single projection step in a [`PlacePath`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlaceProj {
    /// Anonymous storage with the lifetime of the binding, disjoint from its header.
    Temporary,
    Field(String),
    /// Constant literal index (`Some(i)`) or dynamic runtime index (`None`).
    Index(Option<i64>),
    /// Known endpoints in half-open coordinates. Unknown endpoints are conservative.
    Range { start: Option<i64>, end: Option<i64> },
}

impl PlaceProj {
    pub(crate) fn from_index(index: &HirExpr) -> Self {
        let HirExprKind::Range { start, end, inclusive } = &index.kind else {
            return Self::Index(eval_const_i64(index));
        };
        let start = start.as_deref().map_or(Some(0), eval_const_i64);
        let end = end.as_deref().and_then(eval_const_i64)
            .and_then(|n| n.checked_add(i64::from(*inclusive)));
        Self::Range { start, end }
    }

    pub(crate) fn interval(&self) -> (Option<i64>, Option<i64>) {
        match self {
            Self::Range { start, end } => (*start, *end),
            Self::Index(index) => (*index, index.and_then(|i| i.checked_add(1))),
            Self::Field(_) | Self::Temporary => (None, None),
        }
    }
}

/// Canonical root-and-projection path used for static exclusivity, slice aliasing, and mutable-iteration checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacePath {
    pub(crate) root: LocalId,
    pub(crate) projs: Vec<PlaceProj>,
}

impl PlacePath {
    fn same_root(&self, other: &Self) -> bool {
        self.root == other.root
            && matches!(self.projs.first(), Some(PlaceProj::Temporary))
                == matches!(other.projs.first(), Some(PlaceProj::Temporary))
    }

    // Only the owner's leading fields share coordinates across views.
    // Indices and ranges may be relative to a reborrowed slice.
    pub(crate) fn same_storage(&self, b: &Self) -> bool {
        if !self.same_root(b) {
            return false;
        }
        for (left, right) in self.projs.iter().zip(&b.projs) {
            match (left, right) {
                (PlaceProj::Field(x), PlaceProj::Field(y)) if x == y => {}
                (PlaceProj::Field(_), PlaceProj::Field(_)) => return false,
                _ => break,
            }
        }
        true
    }

    pub(crate) fn local(root: LocalId) -> Self {
        Self { root, projs: Vec::new() }
    }

    pub(crate) fn roots(paths: &[Self]) -> Vec<LocalId> {
        let mut roots = Vec::new();
        for path in paths {
            if !roots.contains(&path.root) {
                roots.push(path.root);
            }
        }
        roots
    }

    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        if !self.same_root(other) {
            return false;
        }
        // Two projections conflict unless they diverge on distinct struct fields
        // or provably distinct constant literal indices.
        for (a, b) in self.projs.iter().zip(other.projs.iter()) {
            match (a, b) {
                (PlaceProj::Field(fa), PlaceProj::Field(fb)) if fa != fb => return false,
                (PlaceProj::Index(Some(ia)), PlaceProj::Index(Some(ib))) if ia != ib => return false,
                (PlaceProj::Range { .. }, _) | (_, PlaceProj::Range { .. }) => {
                    let (lo, hi) = a.interval();
                    let (other_lo, other_hi) = b.interval();
                    // Projections after a range are relative to that view.
                    // They cannot establish disjointness in the original coordinates.
                    return !(lo.zip(hi).is_some_and(|(x, y)| x == y)
                        || other_lo.zip(other_hi).is_some_and(|(x, y)| x == y)
                        || hi.zip(other_lo).is_some_and(|(x, y)| x <= y)
                        || other_hi.zip(lo).is_some_and(|(x, y)| x <= y));
                }
                _ => {}
            }
        }
        true
    }

    pub(crate) fn has_dynamic_index(&self) -> bool {
        self.projs.iter().any(|p| matches!(p,
            PlaceProj::Index(None)
            | PlaceProj::Range { start: None, .. }
            | PlaceProj::Range { end: None, .. }
        ))
    }

    pub(crate) fn display(&self, hir: &HirModule) -> String {
        let base = hir
            .local(self.root)
            .map(|l| l.name.as_str())
            .unwrap_or("?");
        let mut out = base.to_owned();
        for p in &self.projs {
            match p {
                PlaceProj::Temporary => out.push_str(".<temporary>"),
                PlaceProj::Field(f) => {
                    out.push('.');
                    out.push_str(f);
                }
                PlaceProj::Index(Some(i)) => {
                    out.push('[');
                    out.push_str(&i.to_string());
                    out.push(']');
                }
                PlaceProj::Index(None) => out.push_str("[_]"),
                PlaceProj::Range { start, end } => {
                    let label = |n: &Option<i64>| n.map_or_else(|| "_".to_owned(), |i| i.to_string());
                    out.push_str(&format!("[{}..{}]", label(start), label(end)));
                }
            }
        }
        out
    }
}
