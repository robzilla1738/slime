//! Semantic validation, move-out refusal, and effect propagation for user-written
//! type cleanup (`impl Drop for T { fn drop(mut self) [uses { ... }] { ... } }`).
//!
//! Zero-cost when unused: if a module declares no `Drop` implementations, every
//! entry point returns immediately in O(1).

use std::collections::{BTreeSet, HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    DefId, HirBlock, HirExpr, HirExprKind, HirFn, HirModule, HirPattern, HirPatternKind,
    HirStmtKind, HirType, HirTypeKind, HirVariantKind, LocalId, Resolution,
};
use slime_syntax::ast::ParamMode;
use slime_syntax::cleanup::is_drop_trait_name;

use super::effects::inference as t11;
use super::{resolve_hir_type, Checker};
use crate::ty::{subst_ty, Ty};

/// Indexed map of all `impl Drop for T` blocks in a module.
#[derive(Clone, Debug, Default)]
pub(crate) struct CleanupIndex {
    /// Target nominal type `DefId` -> `fn drop` `DefId` (first valid impl kept for downstream checks).
    pub(crate) by_target: HashMap<DefId, DefId>,
}

/// Returns `true` if `trait_id` refers to a `Drop` trait declaration (including mangled cross-pkg names).
pub(crate) fn is_drop_trait(hir: &HirModule, trait_id: DefId) -> bool {
    hir.traits
        .get(&trait_id)
        .is_some_and(|t| is_drop_trait_name(&t.name))
}

/// Fast check returning `true` when `hir` contains at least one `impl Drop for ...`.
pub(crate) fn module_has_drop_impls(hir: &HirModule) -> bool {
    hir.impls
        .iter()
        .any(|imp| imp.trait_id.is_some_and(|tid| is_drop_trait(hir, tid)))
}

/// Checks that `imp.target` is either a non-generic nominal type (`Foo`) or a uniformly
/// generic nominal type whose type arguments are distinct type parameters (`Wrap<T>`).
/// Returns `Ok(target_def)` or `Err(reason)`.
pub(crate) fn check_drop_target_args(
    hir: &HirModule,
    imp: &slime_hir::HirImpl,
) -> Result<DefId, (Span, String)> {
    let (did, args) = match &imp.target.kind {
        HirTypeKind::Named {
            res: Resolution::Def(did),
            args,
            ..
        } => (*did, args),
        _ => {
            return Err((
                imp.target.span,
                "`impl Drop` requires a nominal struct or enum target type".to_string(),
            ));
        }
    };
    let expected_generics = hir
        .structs
        .get(&did)
        .map(|s| s.generics.len())
        .or_else(|| hir.enums.get(&did).map(|e| e.generics.len()))
        .unwrap_or(0);
    if args.len() != expected_generics {
        return Err((
            imp.target.span,
            "`impl Drop` must supply one distinct type parameter for each generic parameter of the target type".to_string(),
        ));
    }
    let mut seen_params = HashSet::new();
    for a in args {
        match &a.kind {
            HirTypeKind::Named {
                res: Resolution::TypeParam(idx, _),
                args: inner_args,
                ..
            } if inner_args.is_empty() && seen_params.insert(*idx) => {}
            _ => {
                return Err((
                    a.span,
                    "specialized `impl Drop` with concrete or repeated type arguments is not supported".to_string(),
                ));
            }
        }
    }
    Ok(did)
}

impl CleanupIndex {
    /// Collects all `impl Drop for T` declarations in `hir`. Empty when unused.
    pub(crate) fn collect(hir: &HirModule) -> Self {
        let mut out = Self::default();
        if !module_has_drop_impls(hir) {
            return out;
        }
        for imp in &hir.impls {
            let Some(tid) = imp.trait_id else { continue };
            if !is_drop_trait(hir, tid) {
                continue;
            }
            let Ok(target_def) = check_drop_target_args(hir, imp) else {
                continue;
            };
            for &mid in &imp.methods {
                let Some(mfn) = hir.fns.get(&mid) else { continue };
                if mfn.name == "drop" {
                    out.by_target.entry(target_def).or_insert(mid);
                }
            }
        }
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.by_target.is_empty()
    }

    /// Returns the direct `Drop::drop` function `DefId` if `target_def` itself implements `Drop`.
    pub(crate) fn direct_drop_fn(&self, target_def: DefId) -> Option<DefId> {
        self.by_target.get(&target_def).copied()
    }
}

/// Validates all `impl Drop for T` declarations in `hir`:
/// - rejects duplicate `impl Drop for T`
/// - rejects `@copy` + `Drop` and `@linear` + `Drop`
/// - enforces `impl Drop` contains only `fn drop(mut self)` returning `()` with no method generics
/// - forbids `?` escaping `fn drop`
/// - forbids moving a field out of `self` inside `fn drop`
pub(crate) fn validate_drop_impls(hir: &HirModule, diags: &mut slime_diagnostics::DiagnosticBag) {
    if !module_has_drop_impls(hir) {
        return;
    }
    let mut seen: HashMap<DefId, Span> = HashMap::new();
    for imp in &hir.impls {
        let Some(tid) = imp.trait_id else { continue };
        if !is_drop_trait(hir, tid) {
            continue;
        }
        let target_def = match check_drop_target_args(hir, imp) {
            Ok(did) => did,
            Err((err_span, msg)) => {
                diags.push(
                    Diagnostic::error(msg)
                        .with_code("E0320")
                        .with_primary(err_span, "invalid `impl Drop` target"),
                );
                continue;
            }
        };
        let target_name = hir
            .def(target_def)
            .map(|d| d.name.as_str())
            .unwrap_or("type");
        if let Some(&prev) = seen.get(&target_def) {
            diags.push(
                Diagnostic::error(format!("duplicate `impl Drop for {target_name}`"))
                    .with_code("E0317")
                    .with_primary(imp.span, "conflicting `Drop` implementation")
                    .with_secondary(prev, "first `Drop` implementation here"),
            );
        } else {
            seen.insert(target_def, imp.span);
        }
        if let Some(s) = hir.structs.get(&target_def) {
            if s.attrs.is_copy || s.attrs.is_params {
                diags.push(
                    Diagnostic::error(format!(
                        "`@copy` type `{target_name}` cannot implement `Drop`"
                    ))
                    .with_code("E0320")
                    .with_primary(imp.span, "cannot implement `Drop` for a `@copy` type")
                    .with_secondary(s.span, "declared `@copy` here")
                    .with_help("remove `@copy` or remove `impl Drop`"),
                );
            }
            if s.attrs.is_linear {
                diags.push(
                    Diagnostic::error(format!(
                        "`@linear` type `{target_name}` cannot implement `Drop`"
                    ))
                    .with_code("E0320")
                    .with_primary(imp.span, "cannot implement `Drop` for a `@linear` type")
                    .with_secondary(s.span, "declared `@linear` here")
                    .with_help("`@linear` values must be consumed explicitly by a `take self` method"),
                );
            }
        } else if let Some(e) = hir.enums.get(&target_def) {
            if e.attrs.is_copy {
                diags.push(
                    Diagnostic::error(format!(
                        "`@copy` enum `{target_name}` cannot implement `Drop`"
                    ))
                    .with_code("E0320")
                    .with_primary(imp.span, "cannot implement `Drop` for a `@copy` enum")
                    .with_secondary(e.span, "declared `@copy` here"),
                );
            }
            if e.attrs.is_linear {
                diags.push(
                    Diagnostic::error(format!(
                        "`@linear` enum `{target_name}` cannot implement `Drop`"
                    ))
                    .with_code("E0320")
                    .with_primary(imp.span, "cannot implement `Drop` for a `@linear` enum")
                    .with_secondary(e.span, "declared `@linear` here")
                    .with_help("`@linear` values must be consumed explicitly by a `take self` method"),
                );
            }
        } else {
            diags.push(
                Diagnostic::error(format!(
                    "`impl Drop for {target_name}` is only supported on structs and enums"
                ))
                .with_code("E0320")
                .with_primary(imp.target.span, "target is not a struct or enum"),
            );
        }

        let mut saw_drop = false;
        for &mid in &imp.methods {
            let Some(mfn) = hir.fns.get(&mid) else { continue };
            if mfn.name != "drop" {
                diags.push(
                    Diagnostic::error(format!(
                        "method `{}` is not permitted in `impl Drop for {target_name}`",
                        mfn.name
                    ))
                    .with_code("E0320")
                    .with_primary(mfn.span, "only `fn drop(mut self)` belongs in `impl Drop`"),
                );
                continue;
            }
            saw_drop = true;
            if mfn.generics.len() > mfn.impl_generics_count {
                diags.push(
                    Diagnostic::error("`Drop::drop` cannot declare generic parameters")
                        .with_code("E0320")
                        .with_primary(mfn.span, "remove generic parameters from `fn drop`"),
                );
            }
            if mfn.params.len() != 1 {
                diags.push(
                    Diagnostic::error("`Drop::drop` must take exactly one `mut self` parameter")
                        .with_code("E0320")
                        .with_primary(mfn.span, "expected `fn drop(mut self)`"),
                );
            } else {
                let p = &mfn.params[0];
                if !p.is_self || p.mode != ParamMode::Mut {
                    diags.push(
                        Diagnostic::error("`Drop::drop` receiver must be `mut self`")
                            .with_code("E0320")
                            .with_primary(p.span, "expected `mut self`")
                            .with_help("change receiver to `mut self`; fields drop in reverse declaration order after `drop` returns"),
                    );
                }
            }
            if let Some(ret) = &mfn.ret {
                if !matches!(&ret.kind, HirTypeKind::Tuple(elems) if elems.is_empty()) {
                    diags.push(
                        Diagnostic::error("`Drop::drop` must return `()`")
                            .with_code("E0320")
                            .with_primary(ret.span, "destructors cannot return a value"),
                    );
                }
            }
            if let Some(body) = &mfn.body {
                reject_try_in_drop(body, diags);
            }
        }
        if !saw_drop {
            diags.push(
                Diagnostic::error(format!(
                    "`impl Drop for {target_name}` is missing `fn drop(mut self)`"
                ))
                .with_code("E0320")
                .with_primary(imp.span, "define `fn drop(mut self)`"),
            );
        }
    }
}

fn reject_try_in_drop(block: &HirBlock, diags: &mut slime_diagnostics::DiagnosticBag) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { init, else_branch, .. } => {
                reject_try_expr(init, diags);
                if let Some(eb) = else_branch {
                    reject_try_in_drop(eb, diags);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                reject_try_expr(target, diags);
                reject_try_expr(value, diags);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => reject_try_expr(expr, diags),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        reject_try_expr(tail, diags);
    }
}

fn reject_try_expr(expr: &HirExpr, diags: &mut slime_diagnostics::DiagnosticBag) {
    match &expr.kind {
        HirExprKind::Try(inner) => {
            diags.push(
                Diagnostic::error("`?` cannot escape `Drop::drop`")
                    .with_code("E0320")
                    .with_primary(expr.span, "handle errors explicitly inside `fn drop`"),
            );
            reject_try_expr(inner, diags);
        }
        HirExprKind::Closure { .. } => {}
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => reject_try_in_drop(b, diags),
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                reject_try_expr(p, diags);
            }
            reject_try_in_drop(body, diags);
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            reject_try_expr(cond, diags);
            reject_try_in_drop(then_branch, diags);
            if let Some(eb) = else_branch {
                reject_try_expr(eb, diags);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            reject_try_expr(cond, diags);
            reject_try_in_drop(body, diags);
        }
        HirExprKind::For { iter, body, .. } => {
            reject_try_expr(iter, diags);
            reject_try_in_drop(body, diags);
        }
        HirExprKind::Match { scrutinee, arms } => {
            reject_try_expr(scrutinee, diags);
            for a in arms {
                if let Some(g) = &a.guard {
                    reject_try_expr(g, diags);
                }
                reject_try_expr(&a.body, diags);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            reject_try_expr(callee, diags);
            for a in args {
                reject_try_expr(&a.value, diags);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            reject_try_expr(base, diags);
            for a in args {
                reject_try_expr(&a.value, diags);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs } => {
            reject_try_expr(lhs, diags);
            reject_try_expr(rhs, diags);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => reject_try_expr(e, diags),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                reject_try_expr(e, diags);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            reject_try_expr(value, diags);
            reject_try_expr(count, diags);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    reject_try_expr(inner, diags);
                }
            }
        }
        HirExprKind::ComptimeFor { body, .. } => reject_try_in_drop(body, diags),
        HirExprKind::When { then_branch, else_branch, .. } => {
            reject_try_in_drop(then_branch, diags);
            if let Some(other) = else_branch {
                reject_try_expr(other, diags);
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                reject_try_expr(s, diags);
            }
            if let Some(e) = end {
                reject_try_expr(e, diags);
            }
        }
        HirExprKind::MapLit(pairs) => {
            for (k, v) in pairs {
                reject_try_expr(k, diags);
                reject_try_expr(v, diags);
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                reject_try_expr(&a.value, diags);
            }
        }
        HirExprKind::Assert { cond, message } => {
            reject_try_expr(cond, diags);
            if let Some(m) = message {
                reject_try_expr(m, diags);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                reject_try_expr(e, diags);
            }
            if let Some(r) = rest {
                reject_try_expr(r, diags);
            }
        }
        _ => {}
    }
}

/// Returns the `DefId` of the target type if `ty` directly implements `Drop`.
pub(super) fn direct_drop_target(checker: &Checker<'_>, cleanup: &CleanupIndex, ty: &Ty) -> Option<(DefId, DefId)> {
    let resolved = checker.tctx.zonk(ty, true);
    let inner = match resolved {
        Ty::View(t) | Ty::MutView(t) => checker.tctx.zonk(&t, true),
        other => other,
    };
    if let Ty::Named(did, _) = inner {
        if let Some(drop_fn) = cleanup.direct_drop_fn(did) {
            return Some((did, drop_fn));
        }
    }
    None
}

/// Collects every `(target_type_def_id, drop_fn_def_id)` invoked when dropping an owned value of `ty`.
pub(crate) fn collect_ty_drops(
    hir: &HirModule,
    cleanup: &CleanupIndex,
    ty: &Ty,
    visited: &mut HashSet<DefId>,
    out: &mut Vec<(DefId, DefId)>,
) {
    if cleanup.is_empty() {
        return;
    }
    match ty {
        Ty::Named(did, args) => {
            if let Some(drop_fn) = cleanup.direct_drop_fn(*did) {
                if !out.iter().any(|&(_, df)| df == drop_fn) {
                    out.push((*did, drop_fn));
                }
            }
            if !visited.insert(*did) {
                return;
            }
            if let Some(s) = hir.structs.get(did) {
                for f in &s.fields {
                    let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                    collect_ty_drops(hir, cleanup, &fty, visited, out);
                }
            } else if let Some(e) = hir.enums.get(did) {
                for v in &e.variants {
                    match &v.kind {
                        HirVariantKind::Unit => {}
                        HirVariantKind::Tuple(ts) => {
                            for t in ts {
                                let pty = subst_ty(&resolve_hir_type(hir, t), args);
                                collect_ty_drops(hir, cleanup, &pty, visited, out);
                            }
                        }
                        HirVariantKind::Struct(fs) => {
                            for f in fs {
                                let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                                collect_ty_drops(hir, cleanup, &fty, visited, out);
                            }
                        }
                    }
                }
            }
            visited.remove(did);
            for a in args {
                collect_ty_drops(hir, cleanup, a, visited, out);
            }
        }
        Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Array(t, _)
        | Ty::Owned(t)
        | Ty::Box(t)
        | Ty::Shared(t) => collect_ty_drops(hir, cleanup, t, visited, out),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            collect_ty_drops(hir, cleanup, a, visited, out);
            collect_ty_drops(hir, cleanup, b, visited, out);
        }
        Ty::Tuple(ts) => {
            for t in ts {
                collect_ty_drops(hir, cleanup, t, visited, out);
            }
        }
        _ => {}
    }
}

/// Checks a function or test body for:
/// 1. Direct explicit `.drop()` calls on types implementing `Drop` (`E0320`).
/// 2. Moving a field out of a value whose nominal type implements `Drop` (`E0320`).
/// 3. Capability requirements induced by dropping owned values with user `Drop` (`E0315`).
pub(super) fn check_body_drop_rules(
    checker: &mut Checker<'_>,
    cleanup: &CleanupIndex,
    body: &HirBlock,
    extra_locals: &[(LocalId, Span)],
    check_caps: bool,
) {
    if cleanup.is_empty() {
        return;
    }
    let mut diags = Vec::new();
    let mut dropped_sites: Vec<(DefId, DefId, Span, BTreeSet<String>)> = Vec::new();
    let no_prov = BTreeSet::new();
    walk_block(
        checker,
        cleanup,
        body,
        &no_prov,
        &mut diags,
        &mut dropped_sites,
    );
    for &(lid, sp) in extra_locals {
        if let Some(ty) = checker.local_types.get(&lid).cloned() {
            let ty = checker.tctx.zonk(&ty, true);
            let mut found = Vec::new();
            collect_ty_drops(checker.hir, cleanup, &ty, &mut HashSet::new(), &mut found);
            for (td, df) in found {
                dropped_sites.push((td, df, sp, no_prov.clone()));
            }
        }
    }
    checker.diagnostics.extend(diags);

    if check_caps {
        let mut reported: HashSet<(DefId, String)> = HashSet::new();
        for (target_def, drop_fn, span, provided) in dropped_sites {
            let Some(dfn) = checker.hir.fns.get(&drop_fn) else { continue };
            let caps = checker.callee_caps(drop_fn, &dfn.needs);
            if caps.is_empty() {
                continue;
            }
            let type_name = checker
                .hir
                .def(target_def)
                .map(|d| d.name.as_str())
                .unwrap_or("type");
            for cap in caps {
                if provided.contains(&cap) || !reported.insert((drop_fn, cap.clone())) {
                    continue;
                }
                if checker.in_entry_point && cap == "Console" {
                    continue;
                }
                if !checker.active_caps.contains(&cap) {
                    if !checker.in_step {
                        if let Some(fid) = checker.current_fn_id {
                            if let Some(f) = checker.hir.fns.get(&fid) {
                                if f.vis.is_pub() || f.attrs.export.is_some() {
                                    let mut diag = t11::missing_pub_cap_diagnostic(f, &cap, span);
                                    diag = diag.with_help(format!(
                                        "dropping `{type_name}` runs `impl Drop for {type_name}::drop`, which requires `{cap}`"
                                    ));
                                    checker.diagnostics.push(diag);
                                    continue;
                                }
                            }
                        }
                    }
                    let msg = if checker.in_step {
                        format!(
                            "`@step` function cannot drop `{type_name}` whose `Drop::drop` requires `{cap}`"
                        )
                    } else {
                        format!(
                            "missing capability `{cap}` required when dropping `{type_name}`"
                        )
                    };
                    checker.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E0315")
                            .with_primary(span, format!("dropping `{type_name}` requires `{cap}`"))
                            .with_secondary(dfn.span, format!("`Drop::drop` for `{type_name}` declared here"))
                            .with_help(format!("add `uses {{ {cap} }}` to the enclosing function")),
                    );
                }
            }
        }
    }
}

fn note_type_drops_at(
    checker: &Checker<'_>,
    cleanup: &CleanupIndex,
    ty: &Ty,
    span: Span,
    provided: &BTreeSet<String>,
    out: &mut Vec<(DefId, DefId, Span, BTreeSet<String>)>,
) {
    let ty = checker.tctx.zonk(ty, true);
    let mut found = Vec::new();
    collect_ty_drops(checker.hir, cleanup, &ty, &mut HashSet::new(), &mut found);
    for (td, df) in found {
        out.push((td, df, span, provided.clone()));
    }
}

fn walk_block(
    checker: &Checker<'_>,
    cleanup: &CleanupIndex,
    block: &HirBlock,
    provided: &BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
    dropped_sites: &mut Vec<(DefId, DefId, Span, BTreeSet<String>)>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                walk_expr(checker, cleanup, init, provided, diags, dropped_sites);
                if let Some(hty) = ty {
                    let resolved = resolve_hir_type(checker.hir, hty);
                    note_type_drops_at(checker, cleanup, &resolved, stmt.span, provided, dropped_sites);
                } else if let Some(ity) = checker.expr_types.get(&init.id) {
                    note_type_drops_at(checker, cleanup, ity, stmt.span, provided, dropped_sites);
                }
                check_pattern_move_out(checker, cleanup, pattern, init, diags);
                if let Some(eb) = else_branch {
                    walk_block(checker, cleanup, eb, provided, diags, dropped_sites);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                walk_expr(checker, cleanup, target, provided, diags, dropped_sites);
                walk_expr(checker, cleanup, value, provided, diags, dropped_sites);
                if let Some(tty) = checker.expr_types.get(&target.id) {
                    note_type_drops_at(checker, cleanup, tty, stmt.span, provided, dropped_sites);
                }
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => {
                walk_expr(checker, cleanup, expr, provided, diags, dropped_sites);
                if matches!(stmt.kind, HirStmtKind::Expr { .. }) {
                    if let Some(ety) = checker.expr_types.get(&expr.id) {
                        note_type_drops_at(checker, cleanup, ety, expr.span, provided, dropped_sites);
                    }
                }
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        walk_expr(checker, cleanup, tail, provided, diags, dropped_sites);
    }
}

pub(super) fn check_cleanup_partial_moves(
    checker: &Checker<'_>,
    expr: &HirExpr,
    diags: &mut Vec<Diagnostic>,
) {
    if checker.move_access_exprs.contains(&expr.id) {
        if let HirExprKind::Field { base, field, .. } = &expr.kind {
            let mut root = base.as_ref();
            while let HirExprKind::Field { base: next, .. } = &root.kind {
                root = next.as_ref();
            }
            if let HirExprKind::Path { res: Resolution::Local(lid), .. } = &root.kind {
                let is_linear = checker
                    .local_types
                    .get(lid)
                    .is_some_and(|t| t.is_linear(checker.hir));
                if !is_linear {
                    diags.push(
                        Diagnostic::error(format!(
                            "cannot partially move field `{field}` inside `defer`/`errdefer`"
                        ))
                        .with_code("E0407")
                        .with_primary(expr.span, "partial move inside cleanup block may double-move on the enclosing path"),
                    );
                }
            }
        }
    }
    match &expr.kind {
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            for st in &b.stmts {
                match &st.kind {
                    HirStmtKind::Let { init, else_branch, .. } => {
                        check_cleanup_partial_moves(checker, init, diags);
                        if let Some(eb) = else_branch {
                            for s2 in &eb.stmts {
                                if let HirStmtKind::Expr { expr: e2, .. } = &s2.kind {
                                    check_cleanup_partial_moves(checker, e2, diags);
                                }
                            }
                            if let Some(t) = &eb.tail {
                                check_cleanup_partial_moves(checker, t, diags);
                            }
                        }
                    }
                    HirStmtKind::Assign { target, value, .. } => {
                        check_cleanup_partial_moves(checker, target, diags);
                        check_cleanup_partial_moves(checker, value, diags);
                    }
                    HirStmtKind::Expr { expr: e2, .. } => {
                        check_cleanup_partial_moves(checker, e2, diags);
                    }
                    _ => {}
                }
            }
            if let Some(t) = &b.tail {
                check_cleanup_partial_moves(checker, t, diags);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            check_cleanup_partial_moves(checker, callee, diags);
            for a in args {
                check_cleanup_partial_moves(checker, &a.value, diags);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            check_cleanup_partial_moves(checker, base, diags);
            for a in args {
                check_cleanup_partial_moves(checker, &a.value, diags);
            }
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            check_cleanup_partial_moves(checker, cond, diags);
            for s2 in &then_branch.stmts {
                if let HirStmtKind::Expr { expr: e2, .. } = &s2.kind {
                    check_cleanup_partial_moves(checker, e2, diags);
                }
            }
            if let Some(t) = &then_branch.tail {
                check_cleanup_partial_moves(checker, t, diags);
            }
            if let Some(eb) = else_branch {
                check_cleanup_partial_moves(checker, eb, diags);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            check_cleanup_partial_moves(checker, scrutinee, diags);
            for a in arms {
                if let Some(g) = &a.guard {
                    check_cleanup_partial_moves(checker, g, diags);
                }
                check_cleanup_partial_moves(checker, &a.body, diags);
            }
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::Index { base: e, .. } => check_cleanup_partial_moves(checker, e, diags),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                check_cleanup_partial_moves(checker, e, diags);
            }
        }
        _ => {}
    }
}

fn check_pattern_move_out(
    checker: &Checker<'_>,
    cleanup: &CleanupIndex,
    pat: &HirPattern,
    init: &HirExpr,
    diags: &mut Vec<Diagnostic>,
) {
    let ty = checker.expr_types.get(&init.id).cloned();
    check_pattern_move_out_ty(checker, cleanup, pat, ty.as_ref(), diags);
}

fn check_pattern_move_out_ty(
    checker: &Checker<'_>,
    cleanup: &CleanupIndex,
    pat: &HirPattern,
    parent_ty: Option<&Ty>,
    diags: &mut Vec<Diagnostic>,
) {
    let resolved_parent = parent_ty.map(|t| checker.tctx.zonk(t, true));
    let resolved_ref = resolved_parent.as_ref();
    let is_destruct = matches!(
        &pat.kind,
        HirPatternKind::Struct { .. }
            | HirPatternKind::TupleStruct { .. }
            | HirPatternKind::EnumShorthand {
                payload: slime_hir::HirEnumPatPayload::Tuple(_)
                    | slime_hir::HirEnumPatPayload::Struct { .. },
                ..
            }
    );
    if is_destruct {
        if let Some(ity) = resolved_ref {
            if let Some((td, _)) = direct_drop_target(checker, cleanup, ity) {
                let name = checker.hir.def(td).map(|d| d.name.as_str()).unwrap_or("type");
                diags.push(
                    Diagnostic::error(format!(
                        "cannot destructure or move fields out of type `{name}`, which implements `Drop`"
                    ))
                    .with_code("E0320")
                    .with_primary(pat.span, format!("`{name}` implements `Drop`"))
                    .with_help("keep the value intact or provide a consuming helper that reads `Copy` fields"),
                );
                return;
            }
        }
    }
    let child_ty_for_variant = |variant_name: Option<&str>, res: Option<&Resolution>| -> Vec<Ty> {
        let Some(Ty::Named(did, args)) = resolved_ref else {
            if let Some(Ty::Option(inner)) = resolved_ref {
                if variant_name == Some("Some") {
                    return vec![(**inner).clone()];
                }
            }
            if let Some(Ty::Result(ok_t, err_t)) = resolved_ref {
                if variant_name == Some("Ok") {
                    return vec![(**ok_t).clone()];
                }
                if variant_name == Some("Err") {
                    return vec![(**err_t).clone()];
                }
            }
            return Vec::new();
        };
        if let Some(s) = checker.hir.structs.get(did) {
            return s
                .fields
                .iter()
                .map(|f| subst_ty(&resolve_hir_type(checker.hir, &f.ty), args))
                .collect();
        }
        if let Some(e) = checker.hir.enums.get(did) {
            let vopt = match res {
                Some(Resolution::Variant(_, vi)) => e.variants.get(*vi),
                _ => variant_name.and_then(|vn| e.variants.iter().find(|v| v.name == vn)),
            };
            if let Some(v) = vopt {
                return match &v.kind {
                    HirVariantKind::Unit => Vec::new(),
                    HirVariantKind::Tuple(ts) => ts
                        .iter()
                        .map(|t| subst_ty(&resolve_hir_type(checker.hir, t), args))
                        .collect(),
                    HirVariantKind::Struct(fs) => fs
                        .iter()
                        .map(|f| subst_ty(&resolve_hir_type(checker.hir, &f.ty), args))
                        .collect(),
                };
            }
        }
        Vec::new()
    };
    let field_ty_by_name = |variant_name: Option<&str>, res: Option<&Resolution>, fname: &str| -> Option<Ty> {
        let Some(Ty::Named(did, args)) = resolved_ref else {
            return None;
        };
        if let Some(s) = checker.hir.structs.get(did) {
            return s
                .fields
                .iter()
                .find(|f| f.name == fname)
                .map(|f| subst_ty(&resolve_hir_type(checker.hir, &f.ty), args));
        }
        if let Some(e) = checker.hir.enums.get(did) {
            let vopt = match res {
                Some(Resolution::Variant(_, vi)) => e.variants.get(*vi),
                _ => variant_name.and_then(|vn| e.variants.iter().find(|v| v.name == vn)),
            };
            if let Some(HirVariantKind::Struct(fs)) = vopt.map(|v| &v.kind) {
                return fs
                    .iter()
                    .find(|f| f.name == fname)
                    .map(|f| subst_ty(&resolve_hir_type(checker.hir, &f.ty), args));
            }
        }
        None
    };
    match &pat.kind {
        HirPatternKind::Binding {
            subpattern: Some(sub),
            ..
        } => check_pattern_move_out_ty(checker, cleanup, sub, resolved_ref, diags),
        HirPatternKind::Tuple(pats) => {
            let elems = match resolved_ref {
                Some(Ty::Tuple(ts)) => Some(ts),
                _ => None,
            };
            for (i, p) in pats.iter().enumerate() {
                check_pattern_move_out_ty(
                    checker,
                    cleanup,
                    p,
                    elems.and_then(|ts| ts.get(i)),
                    diags,
                );
            }
        }
        HirPatternKind::Slice(pats) => {
            let elem = match resolved_ref {
                Some(Ty::Array(e, _) | Ty::Slice(e)) => Some(e.as_ref()),
                _ => None,
            };
            for p in pats {
                check_pattern_move_out_ty(checker, cleanup, p, elem, diags);
            }
        }
        HirPatternKind::Or(pats) => {
            for p in pats {
                check_pattern_move_out_ty(checker, cleanup, p, resolved_ref, diags);
            }
        }
        HirPatternKind::TupleStruct { res, segments, fields } => {
            let vname = segments.last().map(String::as_str);
            let child_tys = child_ty_for_variant(vname, Some(res));
            for (i, p) in fields.iter().enumerate() {
                check_pattern_move_out_ty(checker, cleanup, p, child_tys.get(i), diags);
            }
        }
        HirPatternKind::Struct { res, segments, fields, .. } => {
            let vname = segments.last().map(String::as_str);
            for f in fields {
                if let Some(sub) = &f.pattern {
                    let fty = field_ty_by_name(vname, Some(res), &f.name);
                    check_pattern_move_out_ty(checker, cleanup, sub, fty.as_ref(), diags);
                }
            }
        }
        HirPatternKind::EnumShorthand { name, payload } => match payload {
            slime_hir::HirEnumPatPayload::Unit => {}
            slime_hir::HirEnumPatPayload::Tuple(fields) => {
                let child_tys = child_ty_for_variant(Some(name.as_str()), None);
                for (i, p) in fields.iter().enumerate() {
                    check_pattern_move_out_ty(checker, cleanup, p, child_tys.get(i), diags);
                }
            }
            slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(sub) = &f.pattern {
                        let fty = field_ty_by_name(Some(name.as_str()), None, &f.name);
                        check_pattern_move_out_ty(checker, cleanup, sub, fty.as_ref(), diags);
                    }
                }
            }
        },
        _ => {}
    }
}

fn walk_expr(
    checker: &Checker<'_>,
    cleanup: &CleanupIndex,
    expr: &HirExpr,
    provided: &BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
    dropped_sites: &mut Vec<(DefId, DefId, Span, BTreeSet<String>)>,
) {
    if checker.move_access_exprs.contains(&expr.id) {
        let mut cur = expr;
        while let HirExprKind::Field { base, field, .. } = &cur.kind {
            if let Some(bty) = checker.expr_types.get(&base.id) {
                if let Some((td, _)) = direct_drop_target(checker, cleanup, bty) {
                    let name = checker
                        .hir
                        .def(td)
                        .map(|d| d.name.as_str())
                        .unwrap_or("type");
                    diags.push(
                        Diagnostic::error(format!(
                            "cannot move field `{field}` out of type `{name}`, which implements `Drop`"
                        ))
                        .with_code("E0320")
                        .with_primary(expr.span, format!("cannot move out of `{name}`"))
                        .with_help(format!("`{name}` must remain intact so its `Drop::drop` cleanup can run")),
                    );
                    break;
                }
            }
            cur = base;
        }
    }

    match &expr.kind {
        HirExprKind::MethodCall {
            base, method, args, ..
        } => {
            if method == "drop" {
                if let Some(bty) = checker.expr_types.get(&base.id) {
                    if let Some((td, _)) = direct_drop_target(checker, cleanup, bty) {
                        let name = checker
                            .hir
                            .def(td)
                            .map(|d| d.name.as_str())
                            .unwrap_or("type");
                        diags.push(
                            Diagnostic::error(format!(
                                "explicit use of destructor method `drop` on `{name}` is forbidden"
                            ))
                            .with_code("E0320")
                            .with_primary(expr.span, "cannot call `Drop::drop` directly")
                            .with_help("let the value go out of scope or overwrite it so cleanup runs exactly once"),
                        );
                    }
                }
            }
            walk_expr(checker, cleanup, base, provided, diags, dropped_sites);
            for a in args {
                walk_expr(checker, cleanup, &a.value, provided, diags, dropped_sites);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Field { base, field, .. } = &callee.kind {
                if field == "drop" {
                    if let Some(bty) = checker.expr_types.get(&base.id) {
                        if let Some((td, _)) = direct_drop_target(checker, cleanup, bty) {
                            let name = checker
                                .hir
                                .def(td)
                                .map(|d| d.name.as_str())
                                .unwrap_or("type");
                            diags.push(
                                Diagnostic::error(format!(
                                    "explicit use of destructor method `drop` on `{name}` is forbidden"
                                ))
                                .with_code("E0320")
                                .with_primary(expr.span, "cannot call `Drop::drop` directly"),
                            );
                        }
                    }
                }
            }
            walk_expr(checker, cleanup, callee, provided, diags, dropped_sites);
            for a in args {
                walk_expr(checker, cleanup, &a.value, provided, diags, dropped_sites);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            walk_block(checker, cleanup, b, provided, diags, dropped_sites);
        }
        HirExprKind::Provide { providers, body } => {
            let mut inner_prov = provided.clone();
            for p in providers {
                if let Some((cap, val)) = t11::parse_cap_binding(p) {
                    walk_expr(checker, cleanup, val, provided, diags, dropped_sites);
                    inner_prov.insert(cap.to_owned());
                } else {
                    walk_expr(checker, cleanup, p, provided, diags, dropped_sites);
                    if let Some(cap) = super::effects::extract_provider_cap(p) {
                        inner_prov.insert(cap);
                    }
                }
            }
            walk_block(checker, cleanup, body, &inner_prov, diags, dropped_sites);
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            walk_expr(checker, cleanup, cond, provided, diags, dropped_sites);
            walk_block(checker, cleanup, then_branch, provided, diags, dropped_sites);
            if let Some(eb) = else_branch {
                walk_expr(checker, cleanup, eb, provided, diags, dropped_sites);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            walk_expr(checker, cleanup, cond, provided, diags, dropped_sites);
            walk_block(checker, cleanup, body, provided, diags, dropped_sites);
        }
        HirExprKind::For { iter, body, .. } => {
            walk_expr(checker, cleanup, iter, provided, diags, dropped_sites);
            walk_block(checker, cleanup, body, provided, diags, dropped_sites);
        }
        HirExprKind::Match { scrutinee, arms } => {
            walk_expr(checker, cleanup, scrutinee, provided, diags, dropped_sites);
            for a in arms {
                check_pattern_move_out(checker, cleanup, &a.pattern, scrutinee, diags);
                if let Some(g) = &a.guard {
                    walk_expr(checker, cleanup, g, provided, diags, dropped_sites);
                }
                walk_expr(checker, cleanup, &a.body, provided, diags, dropped_sites);
            }
        }
        HirExprKind::StructLit { res, fields, rest, .. } => {
            if let Resolution::Def(def) = res {
                if let Some(drop_fn) = cleanup.direct_drop_fn(*def) {
                    dropped_sites.push((*def, drop_fn, expr.span, provided.clone()));
                }
            }
            for (_, e, _) in fields {
                walk_expr(checker, cleanup, e, provided, diags, dropped_sites);
            }
            if let Some(r) = rest {
                walk_expr(checker, cleanup, r, provided, diags, dropped_sites);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs } => {
            walk_expr(checker, cleanup, lhs, provided, diags, dropped_sites);
            walk_expr(checker, cleanup, rhs, provided, diags, dropped_sites);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => walk_expr(checker, cleanup, e, provided, diags, dropped_sites),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                walk_expr(checker, cleanup, e, provided, diags, dropped_sites);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            walk_expr(checker, cleanup, value, provided, diags, dropped_sites);
            walk_expr(checker, cleanup, count, provided, diags, dropped_sites);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    walk_expr(checker, cleanup, inner, provided, diags, dropped_sites);
                }
            }
        }
        HirExprKind::ComptimeFor { body, .. } => {
            walk_block(checker, cleanup, body, provided, diags, dropped_sites);
        }
        HirExprKind::When { cond, then_branch, else_branch, .. } => {
            // Keep move and explicit-drop diagnostics on both arms. Only
            // reachable destructors contribute runtime capabilities.
            let (take_then, take_else) = super::effects::reachable_when_arms(checker.hir, expr.span, cond);
            let mut inactive = Vec::new();
            let sites = if take_then { &mut *dropped_sites } else { &mut inactive };
            walk_block(checker, cleanup, then_branch, provided, diags, sites);
            if let Some(other) = else_branch {
                let sites = if take_else { dropped_sites } else { &mut inactive };
                walk_expr(checker, cleanup, other, provided, diags, sites);
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                walk_expr(checker, cleanup, s, provided, diags, dropped_sites);
            }
            if let Some(e) = end {
                walk_expr(checker, cleanup, e, provided, diags, dropped_sites);
            }
        }
        _ => {}
    }
}

/// Collects user `Drop::drop` `DefId`s reachable solely from HIR (for `effects::inference`,
/// `effects::suspension`, and `output::contracts`).
pub(crate) fn collect_hir_drop_callees(
    hir: &HirModule,
    f: &HirFn,
) -> Vec<(DefId, BTreeSet<String>)> {
    collect_hir_drop_callees_with_targets(hir, f)
        .into_iter()
        .map(|(_, df, prov)| (df, prov))
        .collect()
}

/// Same as [`collect_hir_drop_callees`] but retains the target nominal type `DefId`.
pub(crate) fn collect_hir_drop_callees_with_targets(
    hir: &HirModule,
    f: &HirFn,
) -> Vec<(DefId, DefId, BTreeSet<String>)> {
    let cleanup = CleanupIndex::collect(hir);
    if cleanup.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let empty_prov = BTreeSet::new();
    for p in &f.params {
        if p.mode == ParamMode::Take {
            if let Some(ty) = &p.ty {
                collect_hir_ty_drops(hir, &cleanup, ty, &mut HashSet::new(), &mut seen, &empty_prov, &mut out);
            }
        }
    }
    if let Some(body) = &f.body {
        scan_hir_block_drops(hir, &cleanup, body, &empty_prov, &mut seen, &mut out);
    }
    out
}

fn collect_hir_ty_drops(
    hir: &HirModule,
    cleanup: &CleanupIndex,
    hty: &HirType,
    visited: &mut HashSet<DefId>,
    seen_drops: &mut HashSet<DefId>,
    provided: &BTreeSet<String>,
    out: &mut Vec<(DefId, DefId, BTreeSet<String>)>,
) {
    let ty = resolve_hir_type(hir, hty);
    let mut found = Vec::new();
    collect_ty_drops(hir, cleanup, &ty, visited, &mut found);
    for (td, df) in found {
        if seen_drops.insert(df) {
            out.push((td, df, provided.clone()));
        }
    }
}

fn scan_hir_block_drops(
    hir: &HirModule,
    cleanup: &CleanupIndex,
    block: &HirBlock,
    provided: &BTreeSet<String>,
    seen: &mut HashSet<DefId>,
    out: &mut Vec<(DefId, DefId, BTreeSet<String>)>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { ty, init, else_branch, .. } => {
                if let Some(hty) = ty {
                    collect_hir_ty_drops(hir, cleanup, hty, &mut HashSet::new(), seen, provided, out);
                }
                scan_hir_expr_drops(hir, cleanup, init, provided, seen, out);
                if let Some(eb) = else_branch {
                    scan_hir_block_drops(hir, cleanup, eb, provided, seen, out);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                scan_hir_expr_drops(hir, cleanup, target, provided, seen, out);
                scan_hir_expr_drops(hir, cleanup, value, provided, seen, out);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => {
                scan_hir_expr_drops(hir, cleanup, expr, provided, seen, out);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        scan_hir_expr_drops(hir, cleanup, tail, provided, seen, out);
    }
}

fn scan_hir_expr_drops(
    hir: &HirModule,
    cleanup: &CleanupIndex,
    expr: &HirExpr,
    provided: &BTreeSet<String>,
    seen: &mut HashSet<DefId>,
    out: &mut Vec<(DefId, DefId, BTreeSet<String>)>,
) {
    match &expr.kind {
        HirExprKind::StructLit { res, fields, rest, .. } => {
            if let Resolution::Def(def) = res {
                if let Some(df) = cleanup.direct_drop_fn(*def) {
                    if seen.insert(df) {
                        out.push((*def, df, provided.clone()));
                    }
                }
            }
            for (_, e, _) in fields {
                scan_hir_expr_drops(hir, cleanup, e, provided, seen, out);
            }
            if let Some(r) = rest {
                scan_hir_expr_drops(hir, cleanup, r, provided, seen, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            let mut inner_prov = provided.clone();
            for p in providers {
                if let Some((cap, val)) = t11::parse_cap_binding(p) {
                    scan_hir_expr_drops(hir, cleanup, val, provided, seen, out);
                    inner_prov.insert(cap.to_owned());
                } else {
                    scan_hir_expr_drops(hir, cleanup, p, provided, seen, out);
                    if let Some(cap) = super::effects::extract_provider_cap(p) {
                        inner_prov.insert(cap);
                    }
                }
            }
            scan_hir_block_drops(hir, cleanup, body, &inner_prov, seen, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind {
                if let Some(cfn) = hir.fns.get(did) {
                    if let Some(ret) = &cfn.ret {
                        collect_hir_ty_drops(hir, cleanup, ret, &mut HashSet::new(), seen, provided, out);
                    }
                }
            }
            scan_hir_expr_drops(hir, cleanup, callee, provided, seen, out);
            for a in args {
                scan_hir_expr_drops(hir, cleanup, &a.value, provided, seen, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            scan_hir_block_drops(hir, cleanup, b, provided, seen, out);
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            scan_hir_expr_drops(hir, cleanup, cond, provided, seen, out);
            scan_hir_block_drops(hir, cleanup, then_branch, provided, seen, out);
            if let Some(eb) = else_branch {
                scan_hir_expr_drops(hir, cleanup, eb, provided, seen, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            scan_hir_expr_drops(hir, cleanup, cond, provided, seen, out);
            scan_hir_block_drops(hir, cleanup, body, provided, seen, out);
        }
        HirExprKind::For { iter, body, .. } => {
            scan_hir_expr_drops(hir, cleanup, iter, provided, seen, out);
            scan_hir_block_drops(hir, cleanup, body, provided, seen, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            scan_hir_expr_drops(hir, cleanup, scrutinee, provided, seen, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    scan_hir_expr_drops(hir, cleanup, g, provided, seen, out);
                }
                scan_hir_expr_drops(hir, cleanup, &a.body, provided, seen, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            scan_hir_expr_drops(hir, cleanup, base, provided, seen, out);
            for a in args {
                scan_hir_expr_drops(hir, cleanup, &a.value, provided, seen, out);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs } => {
            scan_hir_expr_drops(hir, cleanup, lhs, provided, seen, out);
            scan_hir_expr_drops(hir, cleanup, rhs, provided, seen, out);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => scan_hir_expr_drops(hir, cleanup, e, provided, seen, out),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                scan_hir_expr_drops(hir, cleanup, e, provided, seen, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            scan_hir_expr_drops(hir, cleanup, value, provided, seen, out);
            scan_hir_expr_drops(hir, cleanup, count, provided, seen, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    scan_hir_expr_drops(hir, cleanup, inner, provided, seen, out);
                }
            }
        }
        HirExprKind::ComptimeFor { body, .. } => {
            scan_hir_block_drops(hir, cleanup, body, provided, seen, out);
        }
        HirExprKind::When { cond, then_branch, else_branch, .. } => {
            let (take_then, take_else) = super::effects::reachable_when_arms(hir, expr.span, cond);
            if take_then {
                scan_hir_block_drops(hir, cleanup, then_branch, provided, seen, out);
            }
            if take_else {
                if let Some(other) = else_branch {
                    scan_hir_expr_drops(hir, cleanup, other, provided, seen, out);
                }
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_hir_expr_drops(hir, cleanup, s, provided, seen, out);
            }
            if let Some(e) = end {
                scan_hir_expr_drops(hir, cleanup, e, provided, seen, out);
            }
        }
        HirExprKind::MapLit(pairs) => {
            for (k, v) in pairs {
                scan_hir_expr_drops(hir, cleanup, k, provided, seen, out);
                scan_hir_expr_drops(hir, cleanup, v, provided, seen, out);
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                scan_hir_expr_drops(hir, cleanup, &a.value, provided, seen, out);
            }
        }
        HirExprKind::Assert { cond, message } => {
            scan_hir_expr_drops(hir, cleanup, cond, provided, seen, out);
            if let Some(m) = message {
                scan_hir_expr_drops(hir, cleanup, m, provided, seen, out);
            }
        }
        _ => {}
    }
}
