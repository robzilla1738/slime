//! T11 capability inference: private helpers infer transitive `uses { ... }` automatically,
//! while `pub fn` package boundaries require explicit `uses { ... }` with a machine-applicable
//! `slime fix` suggestion.

use std::collections::{BTreeSet, HashMap};

use slime_diagnostics::{Applicability, Diagnostic, Span, Suggestion};
use slime_hir::{DefId, HirBlock, HirExpr, HirExprKind, HirFn, HirModule, HirStmtKind, Resolution};

/// Computes the transitive capability set inferred for every function in `hir`.
pub(super) fn infer_private_uses(hir: &HirModule) -> HashMap<DefId, BTreeSet<String>> {
    let mut caps: HashMap<DefId, BTreeSet<String>> = HashMap::new();
    let mut edges: HashMap<DefId, Vec<DefId>> = HashMap::new();
    for (&did, f) in &hir.fns {
        let mut direct: BTreeSet<String> = f.needs.iter().cloned().collect();
        let mut callees = Vec::new();
        if let Some(body) = &f.body {
            scan_block_caps(body, &mut direct, &mut callees, &BTreeSet::new());
        }
        caps.insert(did, direct);
        edges.insert(did, callees);
    }
    // Fixed-point propagation across the intra-module call graph.
    loop {
        let mut changed = false;
        let ids: Vec<DefId> = edges.keys().copied().collect();
        for did in ids {
            let mut add = BTreeSet::new();
            for callee in &edges[&did] {
                if let Some(cc) = caps.get(callee) {
                    add.extend(cc.iter().cloned());
                }
            }
            if let Some(cur) = caps.get_mut(&did) {
                for c in add {
                    if cur.insert(c) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    caps
}

fn scan_block_caps(
    block: &HirBlock,
    direct: &mut BTreeSet<String>,
    callees: &mut Vec<DefId>,
    provided: &BTreeSet<String>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { init, else_branch, .. } => {
                scan_expr_caps(init, direct, callees, provided);
                if let Some(eb) = else_branch {
                    scan_block_caps(eb, direct, callees, provided);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                scan_expr_caps(target, direct, callees, provided);
                scan_expr_caps(value, direct, callees, provided);
            }
            HirStmtKind::Expr { expr: e, .. } => scan_expr_caps(e, direct, callees, provided),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        scan_expr_caps(tail, direct, callees, provided);
    }
}

fn scan_expr_caps(
    expr: &HirExpr,
    direct: &mut BTreeSet<String>,
    callees: &mut Vec<DefId>,
    provided: &BTreeSet<String>,
) {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind {
                callees.push(*did);
            } else {
                scan_expr_caps(callee, direct, callees, provided);
            }
            for a in args {
                scan_expr_caps(&a.value, direct, callees, provided);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            if let HirExprKind::Path { segments, res: Resolution::Builtin(_), .. } = &base.kind {
                if let Some(name) = segments.first() {
                    if is_builtin_cap(name) && !provided.contains(name) {
                        direct.insert(name.clone());
                    }
                }
            } else {
                scan_expr_caps(base, direct, callees, provided);
            }
            for a in args {
                scan_expr_caps(&a.value, direct, callees, provided);
            }
        }
        HirExprKind::Provide { providers, body } => {
            let mut inner_prov = provided.clone();
            for p in providers {
                if let Some((cap, val)) = parse_cap_binding(p) {
                    inner_prov.insert(cap.to_owned());
                    scan_expr_caps(val, direct, callees, provided);
                } else {
                    if let HirExprKind::Path { segments, .. } = &p.kind {
                        if let Some(name) = segments.first() {
                            inner_prov.insert(name.clone());
                        }
                    }
                    scan_expr_caps(p, direct, callees, provided);
                }
            }
            scan_block_caps(body, direct, callees, &inner_prov);
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => scan_block_caps(b, direct, callees, provided),
        HirExprKind::If { cond, then_branch, else_branch } => {
            scan_expr_caps(cond, direct, callees, provided);
            scan_block_caps(then_branch, direct, callees, provided);
            if let Some(eb) = else_branch {
                scan_expr_caps(eb, direct, callees, provided);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            scan_expr_caps(cond, direct, callees, provided);
            scan_block_caps(body, direct, callees, provided);
        }
        HirExprKind::For { iter, body, .. } => {
            scan_expr_caps(iter, direct, callees, provided);
            scan_block_caps(body, direct, callees, provided);
        }
        HirExprKind::Match { scrutinee, arms } => {
            scan_expr_caps(scrutinee, direct, callees, provided);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_caps(g, direct, callees, provided);
                }
                scan_expr_caps(&arm.body, direct, callees, provided);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            scan_expr_caps(lhs, direct, callees, provided);
            scan_expr_caps(rhs, direct, callees, provided);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break(Some(e)) => scan_expr_caps(e, direct, callees, provided),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                scan_expr_caps(e, direct, callees, provided);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                scan_expr_caps(e, direct, callees, provided);
            }
            if let Some(r) = rest {
                scan_expr_caps(r, direct, callees, provided);
            }
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    scan_expr_caps(inner, direct, callees, provided);
                }
            }
        }
        HirExprKind::ComptimeFor { body, .. } => scan_block_caps(body, direct, callees, provided),
        HirExprKind::FieldProject { base, .. } => scan_expr_caps(base, direct, callees, provided),
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_caps(s, direct, callees, provided);
            }
            if let Some(e) = end {
                scan_expr_caps(e, direct, callees, provided);
            }
        }
        _ => {}
    }
}

fn is_builtin_cap(name: &str) -> bool {
    matches!(
        name,
        "Clock" | "Input" | "Window" | "Audio" | "Gpu" | "Fs" | "Net" | "Random" | "Env" | "Args"
            | "Console" | "Replay" | "Physics" | "Nav" | "Alloc"
    )
}

/// Extracts `(cap_name, provider_expr)` from a contextual `with { Cap: expr }` / `Cap: dyn expr` entry.
pub(super) fn parse_cap_binding(expr: &HirExpr) -> Option<(&str, &HirExpr)> {
    if let HirExprKind::Call { callee, args, .. } = &expr.kind {
        if args.len() == 1 {
            if let Some(lbl) = args[0].label.as_deref() {
                if matches!(lbl, "provide" | "provide_dyn") {
                    if let HirExprKind::Path { segments, .. } = &callee.kind {
                        if let Some(cap) = segments.first() {
                            return Some((cap.as_str(), &args[0].value));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Builds a machine-applicable `E0315` diagnostic suggesting inserting `uses { Cap }` on a `pub fn`.
pub(super) fn missing_pub_cap_diagnostic(f: &HirFn, cap: &str, call_span: Span) -> Diagnostic {
    let mut diag = Diagnostic::error(format!(
        "public function `{}` requires explicit `uses {{ {cap} }}` at package boundary",
        f.name
    ))
    .with_code("E0315")
    .with_primary(call_span, format!("requires capability `{cap}`"))
    .with_help(format!("add `uses {{ {cap} }}` to `pub fn {}`", f.name));
    if let Some(body) = &f.body {
        if f.needs.is_empty() {
            let insert_at = Span::new(body.span.file, body.span.start, body.span.start);
            diag = diag.with_suggestion(Suggestion {
                span: insert_at,
                replacement: format!("uses {{ {cap} }} "),
                message: format!("insert `uses {{ {cap} }}`"),
                applicability: Applicability::MachineApplicable,
            });
        }
    }
    diag
}
