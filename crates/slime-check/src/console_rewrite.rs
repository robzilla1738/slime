//! Edition 0.5 rewriter inserting `uses { Console }` on public functions that
//! transitively invoke `print`, `println`, `dbg`, or `Console.*` (including
//! through method calls, generic `TypeApply`, local aliases, closures, and
//! `comptime for` blocks).

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{FileId, Span};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirExpr, HirExprKind, HirModule, HirPatternKind, HirStmtKind,
    LocalId, Resolution,
};
use slime_syntax::ast::{Item, ItemKind};
use slime_syntax::Edition;

use crate::ty::Ty;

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
/// Uses Slime's real parser, HIR lowering, type checker, and effect graph (never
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
    let checked = crate::check_module(&hir);
    let console_fns = console_reaching_fns(&hir, &checked);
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

#[derive(Clone)]
enum LocalCallee<'a> {
    Def(DefId),
    Closure(&'a HirExpr),
}

struct ConsoleScan<'a> {
    hir: &'a HirModule,
    checked: &'a crate::CheckResult,
    locals: HashMap<LocalId, Vec<LocalCallee<'a>>>,
    direct: bool,
    callees: Vec<DefId>,
}

impl<'a> ConsoleScan<'a> {
    fn resolve_callees(&self, expr: &'a HirExpr) -> Vec<LocalCallee<'a>> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } => vec![LocalCallee::Def(*did)],
            HirExprKind::Path {
                res: Resolution::Local(lid),
                ..
            } => self.locals.get(lid).cloned().unwrap_or_default(),
            HirExprKind::TypeApply { expr: inner, .. } => self.resolve_callees(inner),
            HirExprKind::Closure { .. } => vec![LocalCallee::Closure(expr)],
            HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => b
                .tail
                .as_deref()
                .map_or_else(Vec::new, |t| self.resolve_callees(t)),
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                let mut out = then_branch
                    .tail
                    .as_deref()
                    .map_or_else(Vec::new, |t| self.resolve_callees(t));
                if let Some(eb) = else_branch {
                    out.extend(self.resolve_callees(eb));
                }
                out
            }
            HirExprKind::Match { arms, .. } => {
                let mut out = Vec::new();
                for arm in arms {
                    out.extend(self.resolve_callees(&arm.body));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    fn block(&mut self, block: &'a HirBlock, provided_console: bool) {
        for s in &block.stmts {
            match &s.kind {
                HirStmtKind::Let {
                    pattern,
                    init,
                    else_branch,
                    ..
                } => {
                    self.expr(init, provided_console);
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        let c = self.resolve_callees(init);
                        if !c.is_empty() {
                            self.locals.insert(*local, c);
                        }
                    }
                    if let Some(eb) = else_branch {
                        self.block(eb, provided_console);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.expr(target, provided_console);
                    self.expr(value, provided_console);
                    if let HirExprKind::Path {
                        res: Resolution::Local(lid),
                        ..
                    } = &target.kind
                    {
                        let c = self.resolve_callees(value);
                        if !c.is_empty() {
                            self.locals.entry(*lid).or_default().extend(c);
                        }
                    }
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.expr(expr, provided_console),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, provided_console);
        }
    }

    fn expr(&mut self, expr: &'a HirExpr, provided_console: bool) {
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
                        self.direct = true;
                    }
                } else {
                    let targets = self.resolve_callees(callee);
                    if targets.is_empty() {
                        self.expr(callee, provided_console);
                    } else {
                        for t in targets {
                            match t {
                                LocalCallee::Def(did) => {
                                    if !provided_console {
                                        self.callees.push(did);
                                    }
                                }
                                LocalCallee::Closure(cl) => {
                                    if let HirExprKind::Closure { body, .. } = &cl.kind {
                                        self.expr(body, provided_console);
                                    }
                                }
                            }
                        }
                    }
                }
                for a in args {
                    self.expr(&a.value, provided_console);
                }
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } => {
                if let HirExprKind::Path {
                    res: Resolution::Builtin(BuiltinSym::CapConsole),
                    ..
                } = &base.kind
                {
                    if !provided_console {
                        self.direct = true;
                    }
                } else {
                    self.expr(base, provided_console);
                    if !provided_console {
                        if let Some(Ty::Named(did, _)) = self.checked.expr_types.get(&base.id) {
                            if let Some(mid) = self
                                .hir
                                .inherent_methods
                                .get(&(*did, method.clone()))
                                .copied()
                                .or_else(|| {
                                    self.hir
                                        .trait_impl_methods
                                        .get(&(*did, method.clone()))
                                        .map(|&(_, m)| m)
                                })
                                .or_else(|| {
                                    self.hir
                                        .all_trait_impl_methods
                                        .get(&(*did, method.clone()))
                                        .and_then(|c| c.first().map(|m| m.fn_id))
                                })
                            {
                                self.callees.push(mid);
                            }
                        }
                    }
                }
                for a in args {
                    self.expr(&a.value, provided_console);
                }
            }
            HirExprKind::Provide { providers, body } => {
                let mut inner_provided = provided_console;
                // Evaluate every provider expression against the outer scope first.
                for p in providers {
                    if let Some((cap, val)) = parse_cap_binding_local(p) {
                        self.expr(val, provided_console);
                        if cap == "Console" {
                            inner_provided = true;
                        }
                    } else {
                        self.expr(p, provided_console);
                        if extract_provider_cap_local(p).as_deref() == Some("Console") {
                            inner_provided = true;
                        }
                    }
                }
                self.block(body, inner_provided);
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } | HirExprKind::ComptimeFor { body: b, .. } => {
                self.block(b, provided_console);
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.block(then_branch, provided_console);
                if let Some(other) = else_branch {
                    self.expr(other, provided_console);
                }
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, provided_console);
                self.block(then_branch, provided_console);
                if let Some(eb) = else_branch {
                    self.expr(eb, provided_console);
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.expr(cond, provided_console);
                self.block(body, provided_console);
            }
            HirExprKind::For { iter, body, .. } => {
                self.expr(iter, provided_console);
                self.block(body, provided_console);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee, provided_console);
                for a in arms {
                    if let Some(g) = &a.guard {
                        self.expr(g, provided_console);
                    }
                    self.expr(&a.body, provided_console);
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                self.expr(lhs, provided_console);
                self.expr(rhs, provided_console);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Closure { body: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => self.expr(e, provided_console),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.expr(e, provided_console);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.expr(e, provided_console);
                }
                if let Some(r) = rest {
                    self.expr(r, provided_console);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.expr(inner, provided_console);
                    }
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.expr(value, provided_console);
                self.expr(count, provided_console);
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.expr(k, provided_console);
                    self.expr(v, provided_console);
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.expr(cond, provided_console);
                if let Some(m) = message {
                    self.expr(m, provided_console);
                }
            }
            _ => {}
        }
    }
}

/// Returns every function definition in `hir` that transitively performs console output
/// (`print`, `println`, `dbg`, or `Console.*`) without a local `with { Console }` provider.
pub fn console_reaching_fns(hir: &HirModule, checked: &crate::CheckResult) -> HashSet<DefId> {
    let mut callers: HashMap<DefId, Vec<DefId>> = HashMap::new();
    let mut dirty = HashSet::new();
    let mut stack = Vec::new();
    for (&did, f) in &hir.fns {
        let mut scan = ConsoleScan {
            hir,
            checked,
            locals: HashMap::new(),
            direct: f.needs.iter().any(|c| c == "Console"),
            callees: Vec::new(),
        };
        if let Some(body) = &f.body {
            scan.block(body, false);
        }
        for c in scan.callees {
            callers.entry(c).or_default().push(did);
        }
        if scan.direct && dirty.insert(did) {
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

fn parse_cap_binding_local(expr: &HirExpr) -> Option<(&str, &HirExpr)> {
    if let HirExprKind::Call { callee, args, .. } = &expr.kind {
        if args.len() == 1
            && matches!(args[0].label.as_deref(), Some("provide" | "provide_dyn"))
        {
            if let HirExprKind::Path { segments, .. } = &callee.kind {
                return segments.first().map(|cap| (cap.as_str(), &args[0].value));
            }
        }
    }
    None
}

fn extract_provider_cap_local(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_provider_cap_local(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

fn collect_edits(
    items: &[Item],
    source: &str,
    hir: &HirModule,
    console_fns: &HashSet<DefId>,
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
                    hf.span.start == item.span.start && hf.span.end == item.span.end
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
                    let prefix = source.get(..close as usize).unwrap_or("").trim_end();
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
            ItemKind::Mod(m) => {
                if let Some(body) = &m.body {
                    collect_edits(body, source, hir, console_fns, edits);
                }
            }
            _ => {}
        }
    }
}
