//! Collect method-call names syntactically for transitive standard-library ownership.

use std::collections::BTreeSet;

use slime_syntax::ast::*;

pub(crate) fn collect_method_names_in_item(item: &Item, out: &mut BTreeSet<String>) {
    match &item.kind {
        ItemKind::Mod(m) => {
            if let Some(items) = &m.body {
                for sub in items {
                    collect_method_names_in_item(sub, out);
                }
            }
        }
        ItemKind::Fn(f) => {
            if let Some(body) = &f.body {
                collect_method_names_in_block(body, out);
            }
        }
        ItemKind::Impl(imp) => {
            for sub in &imp.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Trait(tr) => {
            for sub in &tr.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Const(c) => {
            if let Some(val) = &c.value {
                collect_method_names_in_expr(val, out);
            }
        }
        ItemKind::Test(t) => collect_method_names_in_block(&t.body, out),
        ItemKind::Use(_)
        | ItemKind::Struct(_)
        | ItemKind::Enum(_)
        | ItemKind::Capability(_)
        | ItemKind::TypeAlias(_)
        | ItemKind::Extern(_)
        | ItemKind::Error(_) => {}
    }
}

pub(crate) fn collect_method_names_in_block(block: &Block, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let { init, else_branch, .. } => {
                collect_method_names_in_expr(init, out);
                if let Some(eb) = else_branch {
                    collect_method_names_in_block(eb, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_method_names_in_expr(target, out);
                collect_method_names_in_expr(value, out);
            }
            StmtKind::Expr { expr, .. } => collect_method_names_in_expr(expr, out),
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_method_names_in_expr(body, out);
            }
            StmtKind::Item(item) => collect_method_names_in_item(item, out),
            StmtKind::WorkgroupVar { .. } | StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_method_names_in_expr(tail, out);
    }
}

pub(crate) fn collect_method_names_in_expr(expr: &Expr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::MethodCall { base, method, args, .. } => {
            out.insert(method.name.clone());
            collect_method_names_in_expr(base, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_method_names_in_expr(callee, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_method_names_in_expr(value, out);
            collect_method_names_in_expr(count, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_method_names_in_expr(&e.key, out);
                collect_method_names_in_expr(&e.value, out);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    collect_method_names_in_expr(v, out);
                }
            }
            if let Some(r) = rest {
                collect_method_names_in_expr(r, out);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. } => collect_method_names_in_expr(inner, out),
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_method_names_in_expr(lhs, out);
            collect_method_names_in_expr(rhs, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_method_names_in_expr(s, out);
            }
            if let Some(e) = end {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::Index { base, index } => {
            collect_method_names_in_expr(base, out);
            collect_method_names_in_expr(index, out);
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b } | ExprKind::ComptimeFor { body: b, .. } => {
            collect_method_names_in_block(b, out);
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(then_branch, out);
            match else_branch {
                Some(slime_syntax::ast::ElseBranch::Block(b)) => collect_method_names_in_block(b, out),
                Some(slime_syntax::ast::ElseBranch::If(e)) => collect_method_names_in_expr(e, out),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_method_names_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_method_names_in_expr(g, out);
                }
                collect_method_names_in_expr(&arm.body, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_method_names_in_expr(iter, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::Break { value } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_method_names_in_expr(v, out);
            }
        }
        ExprKind::Assert { cond, message } => {
            collect_method_names_in_expr(cond, out);
            if let Some(m) = message {
                collect_method_names_in_expr(m, out);
            }
        }
        ExprKind::Closure { body, .. } => collect_method_names_in_expr(body, out),
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_method_names_in_expr(p, out);
            }
            collect_method_names_in_block(body, out);
        }
        ExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_syntax::ast::FormatPart::Expr { expr, .. } = p {
                    collect_method_names_in_expr(expr, out);
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::Path(_)
        | ExprKind::EnumShorthand { args: None, .. }
        | ExprKind::Continue
        | ExprKind::Error => {}
    }
}
