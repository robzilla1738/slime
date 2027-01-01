//! Condition-level byte attribution for `slime size --ledger --source ...`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use slime_diagnostics::FileId;
use slime_interop::ByteLedger;
use slime_pkg::{Manifest, TargetKind};
use slime_syntax::ast::{
    Block, ElseBranch, Expr, ExprKind, FormatPart, Item, ItemKind, StmtKind,
};
use slime_syntax::targets::{
    lookup_target_profile, parse_cond_expr, parse_when_attr, TargetCond, TargetContext,
    TargetKindName,
};

use crate::commands::json_escape;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConditionLedgerEntry {
    pub(super) item: String,
    pub(super) kind: &'static str,
    pub(super) condition: String,
    pub(super) active: bool,
    /// `Some(0)` when inactive; `Some(bytes)` for active items and inline `when`
    /// expressions attributed from `ByteLedger` symbol sizes.
    pub(super) linked_bytes: Option<u64>,
}

fn conjoin_opt(outer: Option<&TargetCond>, inner: Option<TargetCond>) -> Option<TargetCond> {
    match (outer, inner) {
        (Some(a), Some(b)) => Some(TargetCond::conjoin(a.clone(), b)),
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn item_when(attrs: &[slime_syntax::ast::Attribute]) -> Option<TargetCond> {
    attrs
        .iter()
        .filter(|a| a.name.name == "when")
        .filter_map(|a| parse_when_attr(a).ok())
        .reduce(TargetCond::conjoin)
}

fn collect_active_callees(expr: &Expr, ctx: &TargetContext, out: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Call { callee, args, .. } => {
            if let ExprKind::Path(p) = &callee.kind {
                if let Some(last) = p.segments.last() {
                    out.insert(last.ident.name.clone());
                }
            }
            collect_active_callees(callee, ctx, out);
            for a in args {
                collect_active_callees(&a.value, ctx, out);
            }
        }
        ExprKind::MethodCall {
            base, method, args, ..
        } => {
            out.insert(method.name.clone());
            collect_active_callees(base, ctx, out);
            for a in args {
                collect_active_callees(&a.value, ctx, out);
            }
        }
        ExprKind::When {
            cond,
            then_branch,
            else_branch,
        } => {
            let take_then = parse_cond_expr(cond).map(|c| c.eval(ctx)).unwrap_or(true);
            if take_then {
                collect_active_block_callees(then_branch, ctx, out);
            } else if let Some(other) = else_branch {
                collect_active_callees(other, ctx, out);
            }
        }
        ExprKind::Tuple(items) | ExprKind::Array(items) => {
            for item in items {
                collect_active_callees(item, ctx, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_active_callees(value, ctx, out);
            collect_active_callees(count, ctx, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_active_callees(&e.key, ctx, out);
                collect_active_callees(&e.value, ctx, out);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    collect_active_callees(v, ctx, out);
                }
            }
            if let Some(r) = rest {
                collect_active_callees(r, ctx, out);
            }
        }
        ExprKind::EnumShorthand { args, .. } => {
            if let Some(args) = args {
                for a in args {
                    collect_active_callees(&a.value, ctx, out);
                }
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. }
        | ExprKind::Yield { value: inner }
        | ExprKind::Closure { body: inner, .. } => {
            collect_active_callees(inner, ctx, out);
        }
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_active_callees(lhs, ctx, out);
            collect_active_callees(rhs, ctx, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_active_callees(s, ctx, out);
            }
            if let Some(e) = end {
                collect_active_callees(e, ctx, out);
            }
        }
        ExprKind::Block(b)
        | ExprKind::Loop { body: b, .. }
        | ExprKind::ComptimeFor { body: b, .. } => {
            collect_active_block_callees(b, ctx, out);
        }
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_active_callees(p, ctx, out);
            }
            collect_active_block_callees(body, ctx, out);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_active_callees(cond, ctx, out);
            collect_active_block_callees(then_branch, ctx, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => collect_active_block_callees(b, ctx, out),
                    ElseBranch::If(inner) => collect_active_callees(inner, ctx, out),
                }
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_active_callees(scrutinee, ctx, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_active_callees(g, ctx, out);
                }
                collect_active_callees(&arm.body, ctx, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_active_callees(iter, ctx, out);
            collect_active_block_callees(body, ctx, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_active_callees(cond, ctx, out);
            collect_active_block_callees(body, ctx, out);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_active_callees(v, ctx, out);
            }
        }
        ExprKind::Assert { cond, message } => {
            collect_active_callees(cond, ctx, out);
            if let Some(m) = message {
                collect_active_callees(m, ctx, out);
            }
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr { expr: inner, .. } = part {
                    collect_active_callees(inner, ctx, out);
                }
            }
        }
        ExprKind::Literal(_) | ExprKind::Path(_) | ExprKind::Continue { .. } | ExprKind::Error => {}
    }
}

fn collect_active_block_callees(block: &Block, ctx: &TargetContext, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let {
                init, else_branch, ..
            } => {
                collect_active_callees(init, ctx, out);
                if let Some(eb) = else_branch {
                    collect_active_block_callees(eb, ctx, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_active_callees(target, ctx, out);
                collect_active_callees(value, ctx, out);
            }
            StmtKind::Expr { expr, .. } => collect_active_callees(expr, ctx, out),
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_active_callees(body, ctx, out);
            }
            StmtKind::Item(_) | StmtKind::WorkgroupVar { .. } | StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_active_callees(tail, ctx, out);
    }
}

fn when_expr_bytes(
    owner: &str,
    then_branch: &Block,
    ctx: &TargetContext,
    ledger: &ByteLedger,
) -> u64 {
    let mut callees = BTreeSet::new();
    collect_active_block_callees(then_branch, ctx, &mut callees);
    let callee_sum: u64 = callees
        .iter()
        .map(|name| matched_bytes(ledger, name, true))
        .sum();
    if callee_sum > 0 {
        callee_sum
    } else {
        matched_bytes(ledger, owner, true)
    }
}

fn sum_item_bytes(
    items: &[Item],
    mod_path: &[&str],
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
    ledger: &ByteLedger,
) -> u64 {
    let mut total = 0u64;
    for sub in items {
        let combined = conjoin_opt(outer_cond, item_when(&sub.attrs));
        if let Some(ref c) = combined {
            if !c.eval(ctx) {
                continue;
            }
        }
        match &sub.kind {
            ItemKind::Mod(m) => {
                if let Some(body) = &m.body {
                    let mut child_path = Vec::with_capacity(mod_path.len() + 1);
                    child_path.extend_from_slice(mod_path);
                    child_path.push(m.name.name.as_str());
                    total = total.saturating_add(sum_item_bytes(
                        body,
                        &child_path,
                        combined.as_ref(),
                        ctx,
                        ledger,
                    ));
                }
            }
            ItemKind::Impl(imp) => {
                total = total.saturating_add(sum_item_bytes(
                    &imp.items,
                    mod_path,
                    combined.as_ref(),
                    ctx,
                    ledger,
                ));
            }
            ItemKind::Extern(ext) => {
                total = total.saturating_add(sum_item_bytes(
                    &ext.items,
                    mod_path,
                    combined.as_ref(),
                    ctx,
                    ledger,
                ));
            }
            ItemKind::Fn(f) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &f.name.name, true))
            }
            ItemKind::Struct(s) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &s.name.name, true))
            }
            ItemKind::Enum(e) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &e.name.name, true))
            }
            ItemKind::Trait(t) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &t.name.name, true))
            }
            ItemKind::Const(cn) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &cn.name.name, true))
            }
            ItemKind::TypeAlias(ta) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &ta.name.name, true))
            }
            ItemKind::Test(t) => {
                total = total.saturating_add(matched_bytes_scoped(ledger, mod_path, &t.name, true))
            }
            ItemKind::Use(_) | ItemKind::Capability(_) | ItemKind::Error(_) => {}
        }
    }
    total
}

fn collect_expr_conditions(
    owner: &str,
    expr: &Expr,
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
    ledger: Option<&ByteLedger>,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    match &expr.kind {
        ExprKind::When {
            cond,
            then_branch,
            else_branch,
        } => {
            let parsed = parse_cond_expr(cond).ok();
            let combined = conjoin_opt(outer_cond, parsed.clone());
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                let bytes = if active {
                    ledger.map(|bl| when_expr_bytes(owner, then_branch, ctx, bl))
                } else {
                    Some(0)
                };
                out.push(ConditionLedgerEntry {
                    item: owner.to_owned(),
                    kind: "when_expr",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: bytes,
                });
            }
            collect_block_conditions(owner, then_branch, combined.as_ref(), ctx, ledger, out);
            if let Some(other) = else_branch {
                let else_outer = match parsed {
                    Some(p) => conjoin_opt(outer_cond, Some(p.negate())),
                    None => outer_cond.cloned(),
                };
                collect_expr_conditions(owner, other, else_outer.as_ref(), ctx, ledger, out);
            }
        }
        ExprKind::Literal(_) | ExprKind::Path(_) | ExprKind::Continue { .. } | ExprKind::Error => {}
        ExprKind::EnumShorthand { args, .. } => {
            if let Some(args) = args {
                for a in args {
                    collect_expr_conditions(owner, &a.value, outer_cond, ctx, ledger, out);
                }
            }
        }
        ExprKind::Tuple(items) | ExprKind::Array(items) => {
            for item in items {
                collect_expr_conditions(owner, item, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_expr_conditions(owner, value, outer_cond, ctx, ledger, out);
            collect_expr_conditions(owner, count, outer_cond, ctx, ledger, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_expr_conditions(owner, &e.key, outer_cond, ctx, ledger, out);
                collect_expr_conditions(owner, &e.value, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    collect_expr_conditions(owner, v, outer_cond, ctx, ledger, out);
                }
            }
            if let Some(r) = rest {
                collect_expr_conditions(owner, r, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. }
        | ExprKind::Yield { value: inner }
        | ExprKind::Closure { body: inner, .. } => {
            collect_expr_conditions(owner, inner, outer_cond, ctx, ledger, out);
        }
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_conditions(owner, lhs, outer_cond, ctx, ledger, out);
            collect_expr_conditions(owner, rhs, outer_cond, ctx, ledger, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_conditions(owner, s, outer_cond, ctx, ledger, out);
            }
            if let Some(e) = end {
                collect_expr_conditions(owner, e, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::MethodCall { base, args, .. } => {
            collect_expr_conditions(owner, base, outer_cond, ctx, ledger, out);
            for a in args {
                collect_expr_conditions(owner, &a.value, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_expr_conditions(owner, callee, outer_cond, ctx, ledger, out);
            for a in args {
                collect_expr_conditions(owner, &a.value, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::Block(b)
        | ExprKind::Loop { body: b, .. }
        | ExprKind::ComptimeFor { body: b, .. } => {
            collect_block_conditions(owner, b, outer_cond, ctx, ledger, out);
        }
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_conditions(owner, p, outer_cond, ctx, ledger, out);
            }
            collect_block_conditions(owner, body, outer_cond, ctx, ledger, out);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, ledger, out);
            collect_block_conditions(owner, then_branch, outer_cond, ctx, ledger, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => {
                        collect_block_conditions(owner, b, outer_cond, ctx, ledger, out);
                    }
                    ElseBranch::If(inner) => {
                        collect_expr_conditions(owner, inner, outer_cond, ctx, ledger, out);
                    }
                }
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_conditions(owner, scrutinee, outer_cond, ctx, ledger, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_conditions(owner, g, outer_cond, ctx, ledger, out);
                }
                collect_expr_conditions(owner, &arm.body, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_expr_conditions(owner, iter, outer_cond, ctx, ledger, out);
            collect_block_conditions(owner, body, outer_cond, ctx, ledger, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, ledger, out);
            collect_block_conditions(owner, body, outer_cond, ctx, ledger, out);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_expr_conditions(owner, v, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::Assert { cond, message } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, ledger, out);
            if let Some(m) = message {
                collect_expr_conditions(owner, m, outer_cond, ctx, ledger, out);
            }
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr { expr: inner, .. } = part {
                    collect_expr_conditions(owner, inner, outer_cond, ctx, ledger, out);
                }
            }
        }
    }
}

fn collect_block_conditions(
    owner: &str,
    block: &Block,
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
    ledger: Option<&ByteLedger>,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let {
                init, else_branch, ..
            } => {
                collect_expr_conditions(owner, init, outer_cond, ctx, ledger, out);
                if let Some(eb) = else_branch {
                    collect_block_conditions(owner, eb, outer_cond, ctx, ledger, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_expr_conditions(owner, target, outer_cond, ctx, ledger, out);
                collect_expr_conditions(owner, value, outer_cond, ctx, ledger, out);
            }
            StmtKind::Expr { expr, .. } => {
                collect_expr_conditions(owner, expr, outer_cond, ctx, ledger, out);
            }
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_expr_conditions(owner, body, outer_cond, ctx, ledger, out);
            }
            StmtKind::Item(item) => {
                collect_item_conditions(item, &[], outer_cond, ctx, ledger, out);
            }
            StmtKind::WorkgroupVar { .. } | StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_conditions(owner, tail, outer_cond, ctx, ledger, out);
    }
}

fn collect_item_conditions(
    item: &Item,
    mod_path: &[&str],
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
    ledger: Option<&ByteLedger>,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    let combined = conjoin_opt(outer_cond, item_when(&item.attrs));
    match &item.kind {
        ItemKind::Mod(m) => {
            let mut child_path = Vec::with_capacity(mod_path.len() + 1);
            child_path.extend_from_slice(mod_path);
            child_path.push(m.name.name.as_str());
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                let bytes = if active {
                    ledger.map(|bl| {
                        m.body
                            .as_deref()
                            .map(|items| sum_item_bytes(items, &child_path, Some(c), ctx, bl))
                            .unwrap_or(0)
                    })
                } else {
                    Some(0)
                };
                out.push(ConditionLedgerEntry {
                    item: m.name.name.clone(),
                    kind: "mod",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: bytes,
                });
            }
            if let Some(items) = &m.body {
                for sub in items {
                    collect_item_conditions(sub, &child_path, combined.as_ref(), ctx, ledger, out);
                }
            }
        }
        ItemKind::Impl(imp) => {
            for sub in &imp.items {
                collect_item_conditions(sub, mod_path, combined.as_ref(), ctx, ledger, out);
            }
        }
        ItemKind::Extern(ext) => {
            for sub in &ext.items {
                if let ItemKind::Fn(f) = &sub.kind {
                    if let Some(c) = conjoin_opt(combined.as_ref(), item_when(&sub.attrs)) {
                        let active = c.eval(ctx);
                        let bytes = if active {
                            ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &f.name.name, true))
                        } else {
                            Some(0)
                        };
                        out.push(ConditionLedgerEntry {
                            item: f.name.name.clone(),
                            kind: "extern",
                            condition: c.format_cond(),
                            active,
                            linked_bytes: bytes,
                        });
                    }
                }
            }
        }
        ItemKind::Fn(f) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                let bytes = if active {
                    ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &f.name.name, true))
                } else {
                    Some(0)
                };
                out.push(ConditionLedgerEntry {
                    item: f.name.name.clone(),
                    kind: "fn",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: bytes,
                });
            }
            if let Some(body) = &f.body {
                collect_block_conditions(&f.name.name, body, combined.as_ref(), ctx, ledger, out);
            }
        }
        ItemKind::Struct(s) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: s.name.name.clone(),
                    kind: "struct",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &s.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
        }
        ItemKind::Enum(e) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: e.name.name.clone(),
                    kind: "enum",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &e.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
        }
        ItemKind::Trait(t) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: t.name.name.clone(),
                    kind: "trait",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &t.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
        }
        ItemKind::Const(cn) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: cn.name.name.clone(),
                    kind: "const",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &cn.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
            if let Some(val) = &cn.value {
                collect_expr_conditions(&cn.name.name, val, combined.as_ref(), ctx, ledger, out);
            }
        }
        ItemKind::TypeAlias(ta) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: ta.name.name.clone(),
                    kind: "type",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &ta.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
        }
        ItemKind::Test(t) => {
            if let Some(ref c) = combined {
                let active = c.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: t.name.clone(),
                    kind: "test",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active {
                        ledger.map(|bl| matched_bytes_scoped(bl, mod_path, &t.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
            collect_block_conditions(&t.name, &t.body, combined.as_ref(), ctx, ledger, out);
        }
        ItemKind::Use(_) | ItemKind::Capability(_) | ItemKind::Error(_) => {}
    }
}

fn matches_mangled_module_path(clean: &str, mod_path: &[&str], symbol: &str) -> bool {
    let Some(mut rest) = clean.strip_prefix("module_") else {
        return false;
    };
    let mut segs = Vec::new();
    while !rest.is_empty() {
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return false;
        }
        let Ok(seg_len) = rest[..digits_len].parse::<usize>() else {
            return false;
        };
        let Some(after_us) = rest[digits_len..].strip_prefix('_') else {
            return false;
        };
        if seg_len > after_us.len() || !after_us.is_char_boundary(seg_len) {
            return false;
        }
        segs.push(&after_us[..seg_len]);
        let tail = &after_us[seg_len..];
        if tail.is_empty() {
            break;
        }
        let Some(next) = tail.strip_prefix('_') else {
            return false;
        };
        rest = next;
    }
    if segs.last().copied() != Some(symbol) {
        return false;
    }
    if mod_path.is_empty() {
        return true;
    }
    let prefix_end = segs.len() - 1;
    prefix_end >= mod_path.len() && &segs[prefix_end - mod_path.len()..prefix_end] == mod_path
}

fn matched_bytes(ledger: &ByteLedger, symbol: &str, active: bool) -> u64 {
    matched_bytes_scoped(ledger, &[], symbol, active)
}

fn matched_bytes_scoped(ledger: &ByteLedger, mod_path: &[&str], symbol: &str, active: bool) -> u64 {
    if !active {
        return 0;
    }
    let (joined_under, joined_dot) = if mod_path.is_empty() {
        (None, None)
    } else {
        (
            Some(format!("{}__{symbol}", mod_path.join("__"))),
            Some(format!("__mod.{}.{symbol}", mod_path.join("."))),
        )
    };
    ledger
        .entries
        .iter()
        .filter(|e| {
            let clean = e
                .consumer
                .strip_prefix("__slime_cgu_")
                .unwrap_or(&e.consumer)
                .trim_start_matches('_');
            if let (Some(ju), Some(jd)) = (&joined_under, &joined_dot) {
                e.consumer == *jd
                    || clean == *ju
                    || clean.ends_with(&format!("__{ju}"))
                    || matches_mangled_module_path(clean, mod_path, symbol)
            } else {
                e.consumer == symbol
                    || clean == symbol
                    || clean.ends_with(&format!("__{symbol}"))
                    || matches_mangled_module_path(clean, &[], symbol)
            }
        })
        .map(|e| e.linked_bytes)
        .sum()
}

pub(super) fn collect_condition_ledger(
    source_path: &str,
    target_triple: Option<&str>,
    features: &[String],
    ledger: &ByteLedger,
) -> Result<Vec<ConditionLedgerEntry>, String> {
    let path = Path::new(source_path);
    let source_paths = if path.is_dir() {
        slime_pkg::ResolvedPackage::source_paths(path)?
    } else {
        vec![path.to_path_buf()]
    };
    let profile = match target_triple {
        Some(raw) => lookup_target_profile(raw)
            .ok_or_else(|| format!("unknown target profile `{raw}`"))?,
        None if ledger.target == "wasm" => {
            lookup_target_profile("wasm32-browser").expect("wasm32-browser exists")
        }
        None => slime_syntax::targets::host_target_profile(),
    };
    let target_kind = if profile.kind() == TargetKindName::Web {
        TargetKind::Web
    } else {
        TargetKind::Native
    };
    let feat_set: BTreeSet<String> = if path.is_dir() {
        let manifest_path = path.join("slime.toml");
        if manifest_path.is_file() {
            let manifest = Manifest::load(&manifest_path)?;
            slime_pkg::resolve_enabled_features(&manifest, target_kind, features).map_err(
                |diags| {
                    diags
                        .into_iter()
                        .map(|d| d.message)
                        .collect::<Vec<_>>()
                        .join("; ")
                },
            )?
        } else {
            features.iter().cloned().collect()
        }
    } else {
        features.iter().cloned().collect()
    };
    let ctx = TargetContext::from_profile(profile, feat_set);

    let mut entries = Vec::new();
    for entry_path in source_paths {
        let text = fs::read_to_string(&entry_path)
            .map_err(|e| format!("failed to read `{}`: {e}", entry_path.display()))?;
        let edition = Manifest::source_edition(&entry_path)?;
        let parsed = slime_syntax::parse_with_edition(FileId(0), &text, edition);
        let mod_cond = item_when(&parsed.module.attrs);
        if let Some(ref c) = mod_cond {
            let active = c.eval(&ctx);
            let bytes = if active {
                Some(sum_item_bytes(&parsed.module.items, &[], Some(c), &ctx, ledger))
            } else {
                Some(0)
            };
            entries.push(ConditionLedgerEntry {
                item: entry_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("<module>")
                    .to_owned(),
                kind: "module",
                condition: c.format_cond(),
                active,
                linked_bytes: bytes,
            });
        }
        for item in &parsed.module.items {
            collect_item_conditions(item, &[], mod_cond.as_ref(), &ctx, Some(ledger), &mut entries);
        }
    }
    Ok(entries)
}

pub(super) fn append_conditions_json(base: &str, conditions: &[ConditionLedgerEntry]) -> String {
    let mut chunk = String::from(",\"conditions\":[");
    for (i, c) in conditions.iter().enumerate() {
        if i > 0 {
            chunk.push(',');
        }
        let bytes = match c.linked_bytes {
            Some(n) => n.to_string(),
            None => "null".to_owned(),
        };
        let _ = write!(
            chunk,
            "{{\"item\":\"{}\",\"kind\":\"{}\",\"condition\":\"{}\",\"active\":{},\"linked_bytes\":{bytes}}}",
            json_escape(&c.item),
            c.kind,
            json_escape(&c.condition),
            c.active,
        );
    }
    chunk.push(']');
    if let Some(prefix) = base.strip_suffix('}') {
        format!("{prefix}{chunk}}}")
    } else {
        base.to_owned()
    }
}

pub(super) fn print_conditions_human(conditions: &[ConditionLedgerEntry]) {
    if conditions.is_empty() {
        return;
    }
    println!("Conditions:");
    for c in conditions {
        let state = if c.active { "active" } else { "inactive" };
        let bytes = match c.linked_bytes {
            Some(n) => format!("{n:>8} B"),
            None => "  (in fn) ".to_owned(),
        };
        println!(
            "  [{state:<8}] {:<9} {:<24} {bytes}  when {}",
            c.kind, c.item, c.condition
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_when_conjoins_all_stacked_when_attributes() {
        let src = "@when(target.os == \"linux\")\n@when(feature(\"extra\"))\nfn f() {}\n";
        let parsed = slime_syntax::parse(FileId(0), src);
        let ItemKind::Fn(_) = &parsed.module.items[0].kind else {
            panic!("expected fn item");
        };
        let cond = item_when(&parsed.module.items[0].attrs).expect("stacked conds");
        let linux = lookup_target_profile("linux-x86_64-gnu").expect("linux");
        let mac = lookup_target_profile("macos-arm64").expect("mac");
        let extra: BTreeSet<String> = ["extra".to_owned()].into_iter().collect();

        assert!(cond.eval(&TargetContext::from_profile(linux, extra.clone())));
        assert!(!cond.eval(&TargetContext::from_profile(linux, BTreeSet::new())));
        assert!(!cond.eval(&TargetContext::from_profile(mac, extra)));
    }

    #[test]
    fn mangled_module_path_rejects_sibling_suffix_aliasing() {
        let entry = |consumer: &str, linked_bytes: u64| slime_interop::ByteLedgerEntry {
            target: "wasm32".to_owned(),
            section: "code".to_owned(),
            linked_bytes,
            attribution: "pkg".to_owned(),
            consumer: consumer.to_owned(),
            reason: "reachable code body".to_owned(),
        };
        let ledger = ByteLedger {
            artifact: "test.wasm".to_owned(),
            target: "wasm".to_owned(),
            raw_bytes: 0,
            gzip_bytes: None,
            unassigned_bytes: 0,
            entries: vec![
                entry("__slime_cgu_module_5_mod_a_6_helper", 120),
                entry("__slime_cgu_module_5_mod_b_6_helper", 900),
                entry("__slime_cgu_module_5_outer_5_mod_a_6_helper", 40),
                entry("__mod.mod_a.helper", 15),
                entry("helper", 77),
            ],
        };
        assert_eq!(matched_bytes_scoped(&ledger, &["mod_a"], "helper", true), 175);
        assert_eq!(matched_bytes_scoped(&ledger, &["mod_b"], "helper", true), 900);
        assert_eq!(
            matched_bytes_scoped(&ledger, &["outer", "mod_a"], "helper", true),
            40
        );
        assert_eq!(matched_bytes_scoped(&ledger, &["mod_c"], "helper", true), 0);
        assert_eq!(matched_bytes_scoped(&ledger, &["mod_a"], "helper", false), 0);
    }
}
