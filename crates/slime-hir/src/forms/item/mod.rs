//! Item lowering, registration and symbol resolution.

use crate::forms::prelude::*;

mod constants;
mod functions;
mod lower;
mod registration;
mod symbols;

pub(super) fn apply_where_clause(
    generics: &mut [HirGenericParam],
    where_clause: Option<&slime_syntax::ast::WhereClause>,
) {
    let Some(wc) = where_clause else {
        return;
    };
    for pred in &wc.predicates {
        let slime_syntax::ast::WherePredicate::TypeBound { ty, bounds, .. } = pred else {
            continue;
        };
        let TypeKind::Path(p) = &ty.kind else {
            continue;
        };
        let Some(tp_name) = p.segments.last().filter(|_| p.segments.len() == 1).map(|s| &s.ident.name) else {
            continue;
        };
        let Some(gp) = generics
            .iter_mut()
            .find(|g| !g.is_const && &g.name == tp_name)
        else {
            continue;
        };
        for bound in bounds {
            if let TypeKind::Path(bp) = &bound.kind {
                if let Some(seg) = bp.segments.last() {
                    if !gp.bounds.contains(&seg.ident.name) {
                        gp.bounds.push(seg.ident.name.clone());
                        gp.bound_ids.push(None);
                        gp.bound_args.push(Vec::new());
                    }
                }
            }
        }
    }
}

pub(super) fn apply_where_clause_resolved(
    ctx: &mut LowerCtx<'_>,
    generics: &mut [HirGenericParam],
    where_clause: Option<&slime_syntax::ast::WhereClause>,
) {
    let Some(wc) = where_clause else {
        return;
    };
    ctx.type_param_scopes.push(generics.iter().map(|p| {
        (p.name.clone(), (p.index, p.is_const))
    }).collect());
    for pred in &wc.predicates {
        let slime_syntax::ast::WherePredicate::TypeBound { ty, bounds, .. } = pred else {
            continue;
        };
        let TypeKind::Path(p) = &ty.kind else {
            continue;
        };
        let Some(tp_name) = p.segments.last().filter(|_| p.segments.len() == 1).map(|s| &s.ident.name) else {
            continue;
        };
        let Some(gp_idx) = generics
            .iter()
            .position(|g| !g.is_const && &g.name == tp_name)
        else {
            continue;
        };
        for bound in bounds {
            if let TypeKind::Path(bp) = &bound.kind {
                let (bname, bid) = ctx.resolve_trait_bound_path(bp);
                if let Some(name) = bname {
                    let fn_sig = ctx.lower_closure_bound_sig(bp, &name);
                    let gp = &mut generics[gp_idx];
                    if !gp.bounds.contains(&name) {
                        gp.bounds.push(name.clone());
                        gp.bound_ids.push(bid);
                        gp.bound_args.push(ctx.bound_arguments(bp, bid));
                    }
                    if let Some(sig) = fn_sig {
                        gp.fn_bounds.push((name, sig));
                    }
                }
            }
        }
    }
    ctx.type_param_scopes.pop();
}
