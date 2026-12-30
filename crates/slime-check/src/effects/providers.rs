//! L06 effect type parameters, user-declared capability provider conformance,
//! and static capability-grant narrowing checks.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirModule, HirStmtKind, HirType,
    HirTypeKind, Resolution,
};

use super::super::Checker;
use super::inference::parse_cap_binding;
use crate::ty::Ty;

/// Returns the set of generic parameter names on `f` that are used as effect-row
/// parameters inside `uses { E }` on `f` itself or on any callback parameter type.
pub(crate) fn effect_param_names(f: &HirFn) -> BTreeSet<String> {
    if f.generics.is_empty() {
        return BTreeSet::new();
    }
    let generic_names: BTreeSet<&str> = f.generics.iter().map(|g| g.name.as_str()).collect();
    let mut out = BTreeSet::new();
    for cap in &f.needs {
        if generic_names.contains(cap.as_str()) {
            out.insert(cap.clone());
        }
    }
    for p in &f.params {
        if let Some(ty) = &p.ty {
            collect_type_effect_params(ty, &generic_names, &mut out);
        }
    }
    if let Some(ret) = &f.ret {
        collect_type_effect_params(ret, &generic_names, &mut out);
    }
    out
}

fn collect_type_effect_params(
    ty: &HirType,
    generic_names: &BTreeSet<&str>,
    out: &mut BTreeSet<String>,
) {
    match &ty.kind {
        HirTypeKind::Fn { params, ret, needs } => {
            for cap in needs {
                if generic_names.contains(cap.as_str()) {
                    out.insert(cap.clone());
                }
            }
            for (_, p) in params {
                collect_type_effect_params(p, generic_names, out);
            }
            collect_type_effect_params(ret, generic_names, out);
        }
        HirTypeKind::Tuple(ts) => {
            for t in ts {
                collect_type_effect_params(t, generic_names, out);
            }
        }
        HirTypeKind::Array { elem, .. }
        | HirTypeKind::Slice(elem) => collect_type_effect_params(elem, generic_names, out),
        HirTypeKind::Named { args, .. } => {
            for a in args {
                collect_type_effect_params(a, generic_names, out);
            }
        }
        _ => {}
    }
}

/// Maps each effect-row parameter name used in `callee_fn.needs` to the concrete
/// capability names supplied by the callback arguments at a call site.
pub(crate) fn instantiate_effect_params(
    checker: &Checker<'_>,
    callee_fn: &HirFn,
    args: &[HirCallArg],
) -> (Vec<String>, bool) {
    let eff_params = effect_param_names(callee_fn);
    if eff_params.is_empty() {
        return (callee_fn.needs.clone(), false);
    }
    let mut bindings: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (idx, p) in callee_fn.params.iter().enumerate() {
        let Some(pty) = &p.ty else { continue };
        let HirTypeKind::Fn { needs: param_needs, .. } = &pty.kind else {
            continue;
        };
        let bound_vars: Vec<&str> = param_needs
            .iter()
            .filter(|n| eff_params.contains(n.as_str()))
            .map(String::as_str)
            .collect();
        if bound_vars.is_empty() {
            continue;
        }
        let Some(arg) = args.get(idx) else { continue };
        let actual_caps = expr_callable_caps(checker, &arg.value);
        let fixed_in_param: BTreeSet<&str> = param_needs
            .iter()
            .filter(|n| !eff_params.contains(n.as_str()))
            .map(String::as_str)
            .collect();
        for var in bound_vars {
            let entry = bindings.entry(var.to_owned()).or_default();
            for cap in &actual_caps {
                if !fixed_in_param.contains(cap.as_str()) {
                    entry.insert(cap.clone());
                }
            }
        }
    }
    let mut out = Vec::new();
    for cap in &callee_fn.needs {
        if eff_params.contains(cap) {
            if let Some(inst) = bindings.get(cap) {
                for c in inst {
                    if !out.contains(c) {
                        out.push(c.clone());
                    }
                }
            }
        } else if !out.contains(cap) {
            out.push(cap.clone());
        }
    }
    (out, true)
}

/// Returns the capability set required to invoke a callable expression.
pub(crate) fn expr_callable_caps(checker: &Checker<'_>, expr: &HirExpr) -> BTreeSet<String> {
    let mut caps = BTreeSet::new();
    let mut visited = HashSet::new();
    collect_callable_caps(checker, expr, &mut caps, &mut visited);
    caps
}

fn collect_callable_caps(
    checker: &Checker<'_>,
    expr: &HirExpr,
    out: &mut BTreeSet<String>,
    visited: &mut HashSet<DefId>,
) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } => {
            if !visited.insert(*did) {
                return;
            }
            if let Some(f) = checker.hir.fns.get(did) {
                let eff_params = effect_param_names(f);
                for c in &f.needs {
                    if !eff_params.contains(c) {
                        out.insert(c.clone());
                    }
                }
                if !f.vis.is_pub() {
                    if let Some(inf) = checker.inferred_caps.get(did) {
                        for c in inf {
                            if !eff_params.contains(c) {
                                out.insert(c.clone());
                            }
                        }
                    }
                }
            }
        }
        HirExprKind::TypeApply { expr: inner, .. } => {
            collect_callable_caps(checker, inner, out, visited);
        }
        HirExprKind::Closure { body, .. } => {
            let scan = super::suspension::scan_expr_effects(checker, body);
            out.extend(scan.caps);
        }
        _ => {
            if let Some(ty) = checker.expr_types.get(&expr.id) {
                if let Ty::Fn { needs, .. } = checker.tctx.resolve(ty) {
                    out.extend(needs);
                }
            }
        }
    }
}

/// Validates every `with { Cap: provider } { body }` binding across the module:
/// - user-declared capability providers must define every required operation with a matching signature
/// - built-in capability providers must match the capability type (not arbitrary values)
/// - nested `Fs` grants may only narrow (never widen `ro -> rw` or escape root with `..`/absolute paths)
pub(crate) fn check_module_providers(checker: &mut Checker<'_>) {
    let mut diags = Vec::new();
    let fns: Vec<&HirFn> = checker.hir.fns.values().collect();
    for f in fns {
        if let Some(body) = &f.body {
            let mut scope = GrantScope::default();
            check_block_providers(checker, body, &mut scope, &mut diags);
        }
    }
    for t in &checker.hir.tests {
        let mut scope = GrantScope::default();
        check_block_providers(checker, &t.body, &mut scope, &mut diags);
    }
    checker.diagnostics.extend(diags);
}

#[derive(Clone, Default)]
struct GrantScope {
    fs_readonly: Option<bool>,
}

fn check_block_providers(
    checker: &Checker<'_>,
    block: &HirBlock,
    scope: &mut GrantScope,
    diags: &mut Vec<Diagnostic>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                init, else_branch, ..
            } => {
                check_expr_providers(checker, init, scope, diags);
                if let Some(eb) = else_branch {
                    check_block_providers(checker, eb, scope, diags);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                check_expr_providers(checker, target, scope, diags);
                check_expr_providers(checker, value, scope, diags);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => {
                check_expr_providers(checker, expr, scope, diags);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        check_expr_providers(checker, tail, scope, diags);
    }
}

fn check_expr_providers(
    checker: &Checker<'_>,
    expr: &HirExpr,
    scope: &mut GrantScope,
    diags: &mut Vec<Diagnostic>,
) {
    match &expr.kind {
        HirExprKind::Provide { providers, body } => {
            let saved = scope.clone();
            for p in providers {
                if let Some((cap_name, val_expr)) = parse_cap_binding(p) {
                    check_expr_providers(checker, val_expr, scope, diags);
                    validate_cap_binding(checker, cap_name, val_expr, scope, diags);
                } else {
                    check_expr_providers(checker, p, scope, diags);
                    validate_direct_provider(checker, p, scope, diags);
                }
            }
            check_block_providers(checker, body, scope, diags);
            *scope = saved;
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => check_block_providers(checker, b, scope, diags),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            check_expr_providers(checker, cond, scope, diags);
            check_block_providers(checker, then_branch, scope, diags);
            if let Some(eb) = else_branch {
                check_expr_providers(checker, eb, scope, diags);
            }
        }
        HirExprKind::While { cond, body } => {
            check_expr_providers(checker, cond, scope, diags);
            check_block_providers(checker, body, scope, diags);
        }
        HirExprKind::For { iter, body, .. } => {
            check_expr_providers(checker, iter, scope, diags);
            check_block_providers(checker, body, scope, diags);
        }
        HirExprKind::Match { scrutinee, arms } => {
            check_expr_providers(checker, scrutinee, scope, diags);
            for a in arms {
                if let Some(g) = &a.guard {
                    check_expr_providers(checker, g, scope, diags);
                }
                check_expr_providers(checker, &a.body, scope, diags);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            check_expr_providers(checker, callee, scope, diags);
            for a in args {
                check_expr_providers(checker, &a.value, scope, diags);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            check_expr_providers(checker, base, scope, diags);
            for a in args {
                check_expr_providers(checker, &a.value, scope, diags);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            check_expr_providers(checker, lhs, scope, diags);
            check_expr_providers(checker, rhs, scope, diags);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break(Some(e)) => check_expr_providers(checker, e, scope, diags),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                check_expr_providers(checker, e, scope, diags);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                check_expr_providers(checker, e, scope, diags);
            }
            if let Some(r) = rest {
                check_expr_providers(checker, r, scope, diags);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            check_expr_providers(checker, value, scope, diags);
            check_expr_providers(checker, count, scope, diags);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                check_expr_providers(checker, k, scope, diags);
                check_expr_providers(checker, v, scope, diags);
            }
        }
        HirExprKind::Assert { cond, message } => {
            check_expr_providers(checker, cond, scope, diags);
            if let Some(m) = message {
                check_expr_providers(checker, m, scope, diags);
            }
        }
        _ => {}
    }
}

fn validate_direct_provider(
    _checker: &Checker<'_>,
    expr: &HirExpr,
    scope: &mut GrantScope,
    diags: &mut Vec<Diagnostic>,
) {
    if let HirExprKind::MethodCall {
        base, method, args, ..
    } = &expr.kind
    {
        if matches!(
            &base.kind,
            HirExprKind::Path { segments, .. } if segments.first().is_some_and(|s| s == "Fs")
        ) {
            check_fs_narrowing(method, args, expr.span, scope, diags);
        }
    }
}

fn validate_cap_binding(
    checker: &Checker<'_>,
    cap_name: &str,
    val_expr: &HirExpr,
    scope: &mut GrantScope,
    diags: &mut Vec<Diagnostic>,
) {
    if cap_name == "Fs" {
        if let HirExprKind::MethodCall { method, args, .. } = &val_expr.kind {
            check_fs_narrowing(method, args, val_expr.span, scope, diags);
        }
    }

    let Some(cdef) = checker.hir.capabilities.get(cap_name) else {
        if super::builtin_cap_spec(cap_name).is_some() {
            if let Some(ty) = checker.expr_types.get(&val_expr.id) {
                let resolved = checker.tctx.resolve(ty);
                if !matches!(
                    resolved,
                    Ty::Capability(_) | Ty::Error | Ty::Infer(_) | Ty::Named(..)
                ) {
                    diags.push(
                        Diagnostic::error(format!(
                            "invalid provider of type `{}` for built-in capability `{cap_name}`",
                            resolved.display(checker.hir)
                        ))
                        .with_code("E0315")
                        .with_primary(
                            val_expr.span,
                            format!("expected a `{cap_name}` provider"),
                        ),
                    );
                }
            }
        }
        return;
    };

    let Some(raw_ty) = checker.expr_types.get(&val_expr.id) else {
        return;
    };
    let resolved = checker.tctx.resolve(raw_ty);
    let provider_def = match resolved {
        Ty::Named(did, _) => Some(did),
        Ty::TypeRef(inner) => match checker.tctx.resolve(&inner) {
            Ty::Named(did, _) => Some(did),
            _ => None,
        },
        Ty::Capability(ref name) if name == cap_name => return,
        Ty::Error | Ty::Infer(_) => return,
        other => {
            diags.push(
                Diagnostic::error(format!(
                    "provider for capability `{cap_name}` must be a struct/enum implementing all operations, found `{}`",
                    other.display(checker.hir)
                ))
                .with_code("E0315")
                .with_primary(val_expr.span, format!("does not implement capability `{cap_name}`")),
            );
            return;
        }
    };
    let Some(pdef) = provider_def else { return };
    let ptype_name = checker
        .hir
        .def(pdef)
        .map_or("?", |d| d.name.as_str());

    let mut ops: Vec<(&str, DefId)> = cdef
        .ops
        .iter()
        .map(|(name, &id)| (name.as_str(), id))
        .collect();
    ops.sort_by_key(|(name, _)| *name);

    for (op_name, op_id) in ops {
        let Some(expected_sig) = checker.fn_sigs.get(&op_id) else {
            continue;
        };
        let impl_id = find_provider_method(checker.hir, pdef, op_name);
        let Some(impl_id) = impl_id else {
            diags.push(
                Diagnostic::error(format!(
                    "provider `{ptype_name}` does not implement operation `{cap_name}.{op_name}`"
                ))
                .with_code("E0310")
                .with_primary(val_expr.span, format!("missing method `{op_name}`"))
                .with_help(format!("implement `fn {op_name}(...)` in `impl {ptype_name}`")),
            );
            continue;
        };
        let Some(impl_sig) = checker.fn_sigs.get(&impl_id) else {
            continue;
        };
        let Some(impl_fn) = checker.hir.fns.get(&impl_id) else {
            continue;
        };
        let skip_self = usize::from(impl_fn.params.first().is_some_and(|p| p.is_self));
        let impl_params = &impl_sig.params[skip_self..];
        if impl_params.len() != expected_sig.params.len() {
            diags.push(
                Diagnostic::error(format!(
                    "provider method `{ptype_name}.{op_name}` expects {} argument(s), capability `{cap_name}.{op_name}` requires {}",
                    impl_params.len(),
                    expected_sig.params.len()
                ))
                .with_code("E0301")
                .with_primary(val_expr.span, "provider signature mismatch"),
            );
            continue;
        }
        for (idx, ((_, _, exp_ty, _, _), (_, _, got_ty, _, _))) in
            expected_sig.params.iter().zip(impl_params.iter()).enumerate()
        {
            if !tys_match(checker, exp_ty, got_ty) {
                diags.push(
                    Diagnostic::error(format!(
                        "provider method `{ptype_name}.{op_name}` parameter {} has type `{}`, capability `{cap_name}.{op_name}` requires `{}`",
                        idx + 1,
                        checker.tctx.resolve(got_ty).display(checker.hir),
                        checker.tctx.resolve(exp_ty).display(checker.hir),
                    ))
                    .with_code("E0301")
                    .with_primary(val_expr.span, "provider parameter type mismatch"),
                );
            }
        }
        if !tys_match(checker, &expected_sig.ret, &impl_sig.ret) {
            diags.push(
                Diagnostic::error(format!(
                    "provider method `{ptype_name}.{op_name}` returns `{}`, capability `{cap_name}.{op_name}` requires `{}`",
                    checker.tctx.resolve(&impl_sig.ret).display(checker.hir),
                    checker.tctx.resolve(&expected_sig.ret).display(checker.hir),
                ))
                .with_code("E0301")
                .with_primary(val_expr.span, "provider return type mismatch"),
            );
        }
    }
}

fn find_provider_method(hir: &HirModule, owner: DefId, name: &str) -> Option<DefId> {
    hir.inherent_methods
        .get(&(owner, name.to_owned()))
        .copied()
        .or_else(|| {
            hir.trait_impl_methods
                .get(&(owner, name.to_owned()))
                .map(|&(_, mid)| mid)
        })
}

fn tys_match(checker: &Checker<'_>, a: &Ty, b: &Ty) -> bool {
    let ra = checker.tctx.resolve(a);
    let rb = checker.tctx.resolve(b);
    if matches!(ra, Ty::Error | Ty::Infer(_)) || matches!(rb, Ty::Error | Ty::Infer(_)) {
        return true;
    }
    ra == rb
}

fn check_fs_narrowing(
    method: &str,
    args: &[HirCallArg],
    span: Span,
    scope: &mut GrantScope,
    diags: &mut Vec<Diagnostic>,
) {
    if !matches!(method, "rooted" | "read_only" | "narrow") {
        return;
    }
    if let Some(path_arg) = args.first() {
        if let HirExprKind::Literal(slime_syntax::ast::Literal::String(s)) = &path_arg.value.kind {
            if s.starts_with('/') || s.starts_with('\\') || s.split(['/', '\\']).any(|seg| seg == "..") {
                diags.push(
                    Diagnostic::error(format!(
                        "filesystem grant narrowing cannot escape parent root via `{s}`"
                    ))
                    .with_code("E0315")
                    .with_primary(path_arg.span, "path escapes parent Fs grant"),
                );
            }
        }
    }
    let requested_ro = if method == "read_only" {
        Some(true)
    } else {
        args.iter()
            .find(|a| a.label.as_deref() == Some("read_only") || a.label.as_deref() == Some("readonly"))
            .and_then(|a| match &a.value.kind {
                HirExprKind::Literal(slime_syntax::ast::Literal::Bool(b)) => Some(*b),
                _ => None,
            })
    };
    if let Some(ro) = requested_ro {
        if scope.fs_readonly == Some(true) && !ro {
            diags.push(
                Diagnostic::error("cannot widen read-only `Fs` grant to read-write")
                    .with_code("E0315")
                    .with_primary(span, "attempted privilege escalation on `Fs` grant"),
            );
        }
        scope.fs_readonly = Some(scope.fs_readonly.unwrap_or(false) || ro);
    }
}


