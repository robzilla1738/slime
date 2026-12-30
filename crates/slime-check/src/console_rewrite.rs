//! Edition 0.5 rewriter inserting `uses { Console }` on public functions that
//! transitively invoke `print`, `println`, `dbg`, or `Console.*`.

use slime_diagnostics::{FileId, Span};
use slime_syntax::ast::{Item, ItemKind};
use slime_syntax::Edition;

/// One idempotent source replacement produced by [`rewrite_console_uses`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleRewriteEdit {
    /// Byte span in the original source to replace.
    pub span: Span,
    /// Replacement text.
    pub replacement: String,
    /// Name of the updated public function.
    pub fn_name: String,
}

/// Rewrites `source` so every non-`main` `pub fn` that transitively performs
/// console output declares `Console` in its `uses { ... }` clause.
///
/// Uses Slime's real parser, HIR lowering, and capability inference (never text
/// regexes). Calling it again on the returned string yields zero edits.
pub fn rewrite_console_uses(source: &str, edition: Edition) -> (String, Vec<ConsoleRewriteEdit>) {
    let parsed = slime_syntax::parse_with_edition(FileId(0), source, edition);
    if parsed.diagnostics.has_errors() {
        return (source.to_owned(), Vec::new());
    }
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return (source.to_owned(), Vec::new());
    }
    let console_fns = console_reaching_fns(&hir);
    let mut edits = Vec::new();
    collect_edits(&parsed.module.items, source, &hir, &console_fns, &mut edits);
    if edits.is_empty() {
        return (source.to_owned(), edits);
    }
    edits.sort_by_key(|e| (e.span.start, e.span.end));
    let mut out = source.to_owned();
    for edit in edits.iter().rev() {
        let start = edit.span.start as usize;
        let end = edit.span.end as usize;
        if start <= end && end <= out.len() {
            out.replace_range(start..end, &edit.replacement);
        }
    }
    (out, edits)
}

fn console_reaching_fns(hir: &slime_hir::HirModule) -> std::collections::HashSet<slime_hir::DefId> {
    use std::collections::{HashMap, HashSet};
    use slime_hir::{BuiltinSym, DefId, HirBlock, HirExpr, HirExprKind, HirStmtKind, Resolution};

    fn scan_block(
        block: &HirBlock,
        provided_console: bool,
        direct: &mut bool,
        callees: &mut Vec<DefId>,
    ) {
        for s in &block.stmts {
            match &s.kind {
                HirStmtKind::Let { init, else_branch, .. } => {
                    scan_expr(init, provided_console, direct, callees);
                    if let Some(eb) = else_branch {
                        scan_block(eb, provided_console, direct, callees);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    scan_expr(target, provided_console, direct, callees);
                    scan_expr(value, provided_console, direct, callees);
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => {
                    scan_expr(expr, provided_console, direct, callees);
                }
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            scan_expr(tail, provided_console, direct, callees);
        }
    }

    fn scan_expr(
        expr: &HirExpr,
        provided_console: bool,
        direct: &mut bool,
        callees: &mut Vec<DefId>,
    ) {
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path {
                    res:
                        Resolution::Builtin(
                            BuiltinSym::FnPrint | BuiltinSym::FnPrintln | BuiltinSym::FnDbg,
                        ),
                    ..
                } = &callee.kind
                {
                    if !provided_console {
                        *direct = true;
                    }
                } else if let HirExprKind::Path {
                    res: Resolution::Def(did),
                    ..
                } = &callee.kind
                {
                    if !provided_console {
                        callees.push(*did);
                    }
                } else {
                    scan_expr(callee, provided_console, direct, callees);
                }
                for a in args {
                    scan_expr(&a.value, provided_console, direct, callees);
                }
            }
            HirExprKind::MethodCall { base, args, .. } => {
                if let HirExprKind::Path {
                    res: Resolution::Builtin(BuiltinSym::CapConsole),
                    ..
                } = &base.kind
                {
                    if !provided_console {
                        *direct = true;
                    }
                } else {
                    scan_expr(base, provided_console, direct, callees);
                }
                for a in args {
                    scan_expr(&a.value, provided_console, direct, callees);
                }
            }
            HirExprKind::Provide { providers, body } => {
                let mut inner_provided = provided_console;
                for p in providers {
                    if let Some((cap, val)) = parse_cap_binding_local(p) {
                        scan_expr(val, inner_provided, direct, callees);
                        if cap == "Console" {
                            inner_provided = true;
                        }
                    } else {
                        scan_expr(p, inner_provided, direct, callees);
                        if extract_provider_cap_local(p).as_deref() == Some("Console") {
                            inner_provided = true;
                        }
                    }
                }
                scan_block(body, inner_provided, direct, callees);
            }
            HirExprKind::Block(b) | HirExprKind::Loop(b) => {
                scan_block(b, provided_console, direct, callees);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                scan_expr(cond, provided_console, direct, callees);
                scan_block(then_branch, provided_console, direct, callees);
                if let Some(eb) = else_branch {
                    scan_expr(eb, provided_console, direct, callees);
                }
            }
            HirExprKind::While { cond, body } => {
                scan_expr(cond, provided_console, direct, callees);
                scan_block(body, provided_console, direct, callees);
            }
            HirExprKind::For { iter, body, .. } => {
                scan_expr(iter, provided_console, direct, callees);
                scan_block(body, provided_console, direct, callees);
            }
            HirExprKind::Match { scrutinee, arms } => {
                scan_expr(scrutinee, provided_console, direct, callees);
                for a in arms {
                    if let Some(g) = &a.guard {
                        scan_expr(g, provided_console, direct, callees);
                    }
                    scan_expr(&a.body, provided_console, direct, callees);
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                scan_expr(lhs, provided_console, direct, callees);
                scan_expr(rhs, provided_console, direct, callees);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Closure { body: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break(Some(e)) => scan_expr(e, provided_console, direct, callees),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    scan_expr(e, provided_console, direct, callees);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    scan_expr(e, provided_console, direct, callees);
                }
                if let Some(r) = rest {
                    scan_expr(r, provided_console, direct, callees);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        scan_expr(inner, provided_console, direct, callees);
                    }
                }
            }
            _ => {}
        }
    }

    let mut callers: HashMap<DefId, Vec<DefId>> = HashMap::new();
    let mut dirty = HashSet::new();
    let mut stack = Vec::new();
    for (&did, f) in &hir.fns {
        let mut direct = f.needs.iter().any(|c| c == "Console");
        let mut callees = Vec::new();
        if let Some(body) = &f.body {
            scan_block(body, false, &mut direct, &mut callees);
        }
        for c in callees {
            callers.entry(c).or_default().push(did);
        }
        if direct && dirty.insert(did) {
            stack.push(did);
        }
    }
    while let Some(callee) = stack.pop() {
        if let Some(cs) = callers.get(&callee) {
            for &caller in cs {
                if dirty.insert(caller) {
                    stack.push(caller);
                }
            }
        }
    }
    dirty
}

fn parse_cap_binding_local(expr: &slime_hir::HirExpr) -> Option<(&str, &slime_hir::HirExpr)> {
    if let slime_hir::HirExprKind::Call { callee, args, .. } = &expr.kind {
        if args.len() == 1
            && matches!(args[0].label.as_deref(), Some("provide" | "provide_dyn"))
        {
            if let slime_hir::HirExprKind::Path { segments, .. } = &callee.kind {
                return segments.first().map(|cap| (cap.as_str(), &args[0].value));
            }
        }
    }
    None
}

fn extract_provider_cap_local(expr: &slime_hir::HirExpr) -> Option<String> {
    match &expr.kind {
        slime_hir::HirExprKind::Field { base, .. }
        | slime_hir::HirExprKind::MethodCall { base, .. } => extract_provider_cap_local(base),
        slime_hir::HirExprKind::Path {
            res: slime_hir::Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        slime_hir::HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

fn collect_edits(
    items: &[Item],
    source: &str,
    hir: &slime_hir::HirModule,
    console_fns: &std::collections::HashSet<slime_hir::DefId>,
    edits: &mut Vec<ConsoleRewriteEdit>,
) {
    for item in items {
        match &item.kind {
            ItemKind::Fn(f) => {
                if !matches!(item.vis, slime_syntax::ast::Visibility::Public(_))
                    || f.name.name == "main"
                    || f.body.is_none()
                {
                    continue;
                }
                let Some((&def_id, hfn)) = hir.fns.iter().find(|(_, hf)| {
                    hf.name == f.name.name && hf.span.start == item.span.start
                }) else {
                    continue;
                };
                if hfn.needs.iter().any(|c| c == "Console") {
                    continue;
                }
                if !console_fns.contains(&def_id) {
                    continue;
                }
                if let Some(needs) = &f.needs {
                    let close = needs.span.end.saturating_sub(1);
                    let prefix = source
                        .get(..close as usize)
                        .unwrap_or("")
                        .trim_end();
                    let insert_at = if needs.capabilities.is_empty() {
                        needs.span.start + "uses {".len() as u32
                    } else {
                        prefix.len() as u32
                    };
                    let replacement = if needs.capabilities.is_empty() {
                        " Console ".to_owned()
                    } else if prefix.ends_with(',') {
                        " Console".to_owned()
                    } else {
                        ", Console".to_owned()
                    };
                    let end_at = if needs.capabilities.is_empty() {
                        close
                    } else {
                        insert_at
                    };
                    edits.push(ConsoleRewriteEdit {
                        span: Span::new(FileId(0), insert_at, end_at),
                        replacement,
                        fn_name: f.name.name.clone(),
                    });
                } else if let Some(body) = &f.body {
                    edits.push(ConsoleRewriteEdit {
                        span: Span::new(FileId(0), body.span.start, body.span.start),
                        replacement: "uses { Console } ".to_owned(),
                        fn_name: f.name.name.clone(),
                    });
                }
            }
            ItemKind::Impl(imp) => {
                collect_edits(&imp.items, source, hir, console_fns, edits);
            }
            _ => {}
        }
    }
}
