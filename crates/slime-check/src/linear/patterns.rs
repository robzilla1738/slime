//! Bind destructured linear values and diagnose discarded or duplicated fields.

use std::collections::HashSet;

use slime_diagnostics::Span;
use slime_hir::{HirEnumPatPayload, HirPattern, HirPatternKind, Resolution};

use super::LinearChecker;
use crate::checker::linear_state::{
    collect_pat_locals, named_fields_for_pat, tuple_struct_or_variant_types, variant_tuple_types,
    Flow, ValState,
};
use crate::ty::Ty;

impl LinearChecker<'_, '_> {
    pub(super) fn bind_pattern(
        &mut self,
        pat: &HirPattern,
        ty: &Ty,
        flow: &mut Flow,
        allow_borrow_discard: bool,
    ) {
        let resolved = self.zonk_ty(ty);
        match &pat.kind {
            HirPatternKind::Wildcard => {
                if !allow_borrow_discard && self.is_ty_linear(&resolved) {
                    self.err_unconsumed(
                        format!(
                            "wildcard pattern `_` discards `@linear` value of type `{}`",
                            resolved.display(self.hir)
                        ),
                        pat.span,
                        "bind the value and consume it explicitly",
                    );
                }
            }
            HirPatternKind::Binding {
                local, subpattern, ..
            } => {
                if self.is_local_linear(*local) {
                    flow.set(*local, ValState::Live(pat.span));
                }
                if let Some(sub) = subpattern {
                    let mut inner_locals = Vec::new();
                    collect_pat_locals(sub, &mut inner_locals);
                    if self.is_local_linear(*local)
                        && inner_locals.iter().any(|l| self.is_local_linear(*l))
                    {
                        self.err_unconsumed(
                            "cannot bind a `@linear` value and also move its `@linear` subfield in an `@` pattern",
                            sub.span,
                            "destructure without the outer `@` binding",
                        );
                    }
                    self.bind_pattern(sub, &resolved, flow, allow_borrow_discard);
                }
            }
            HirPatternKind::Tuple(elems) => {
                if let Ty::Tuple(ts) = resolved {
                    for (p, t) in elems.iter().zip(&ts) {
                        self.bind_pattern(p, t, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Slice(elems) => {
                if let Ty::Array(elem, _) | Ty::Slice(elem) = resolved {
                    for p in elems {
                        self.bind_pattern(p, &elem, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Struct {
                res,
                fields,
                has_rest,
                ..
            } => {
                self.bind_struct_or_variant_pat(
                    pat.span,
                    res,
                    None,
                    &resolved,
                    fields,
                    *has_rest,
                    flow,
                    allow_borrow_discard,
                );
            }
            HirPatternKind::EnumShorthand { name, payload } => match payload {
                HirEnumPatPayload::Unit => {}
                HirEnumPatPayload::Tuple(elems) => {
                    if let Some(pts) = variant_tuple_types(self.hir, self.tctx, &resolved, name) {
                        for (p, t) in elems.iter().zip(&pts) {
                            self.bind_pattern(p, t, flow, allow_borrow_discard);
                        }
                    }
                }
                HirEnumPatPayload::Struct { fields, has_rest } => {
                    self.bind_struct_or_variant_pat(
                        pat.span,
                        &Resolution::Error,
                        Some(name.as_str()),
                        &resolved,
                        fields,
                        *has_rest,
                        flow,
                        allow_borrow_discard,
                    );
                }
            },
            HirPatternKind::TupleStruct { res, fields, .. } => {
                if let Some(pts) =
                    tuple_struct_or_variant_types(self.hir, self.tctx, &resolved, res)
                {
                    for (p, t) in fields.iter().zip(&pts) {
                        self.bind_pattern(p, t, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Or(alts) => {
                let base = flow.clone();
                let mut joined = base.clone();
                joined.reachable = false;
                for alt in alts {
                    let mut alt_flow = base.clone();
                    self.bind_pattern(alt, &resolved, &mut alt_flow, allow_borrow_discard);
                    joined.join_from(&alt_flow);
                }
                if joined.reachable {
                    *flow = joined;
                }
            }
            HirPatternKind::Range { .. }
            | HirPatternKind::Literal { .. }
            | HirPatternKind::Path(..)
            | HirPatternKind::Error => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_struct_or_variant_pat(
        &mut self,
        pat_span: Span,
        res: &Resolution,
        shorthand_name: Option<&str>,
        ty: &Ty,
        fields: &[slime_hir::HirStructPatField],
        has_rest: bool,
        flow: &mut Flow,
        allow_borrow_discard: bool,
    ) {
        let Some(field_types) = named_fields_for_pat(self.hir, self.tctx, res, shorthand_name, ty)
        else {
            return;
        };
        let mut seen = HashSet::new();
        for f in fields {
            seen.insert(f.name.as_str());
            let Some((_, fty)) = field_types.iter().find(|(n, _)| n == &f.name) else {
                continue;
            };
            if let Some(lid) = f.shorthand_local {
                if self.is_local_linear(lid) {
                    flow.set(lid, ValState::Live(f.span));
                }
            } else if let Some(ref inner) = f.pattern {
                self.bind_pattern(inner, fty, flow, allow_borrow_discard);
            }
        }
        if has_rest && !allow_borrow_discard {
            for (fname, fty) in &field_types {
                if !seen.contains(fname.as_str()) && self.is_ty_linear(fty) {
                    self.err_unconsumed(
                        format!(
                            "pattern `..` omits `@linear` field `{fname}` of type `{}`",
                            fty.display(self.hir)
                        ),
                        pat_span,
                        "match the field explicitly and consume it",
                    );
                }
            }
        }
    }
}
