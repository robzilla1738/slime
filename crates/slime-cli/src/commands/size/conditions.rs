//! Condition-level byte attribution for `slime size --ledger --source ...`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use slime_diagnostics::FileId;
use slime_interop::ByteLedger;
use slime_pkg::Manifest;
use slime_syntax::ast::{Block, Expr, ExprKind, ItemKind};
use slime_syntax::targets::{lookup_target_profile, parse_cond_expr, parse_when_attr, TargetContext};

use crate::commands::json_escape;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConditionLedgerEntry {
    pub(super) item: String,
    pub(super) kind: &'static str,
    pub(super) condition: String,
    pub(super) active: bool,
    pub(super) linked_bytes: u64,
}

fn collect_expr_conditions(
    owner: &str,
    expr: &Expr,
    ctx: &TargetContext,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    match &expr.kind {
        ExprKind::When {
            cond,
            then_branch,
            else_branch,
        } => {
            if let Ok(parsed) = parse_cond_expr(cond) {
                let active = parsed.eval(ctx);
                out.push(ConditionLedgerEntry {
                    item: owner.to_owned(),
                    kind: "when_expr",
                    condition: parsed.format_cond(),
                    active,
                    linked_bytes: 0,
                });
            }
            collect_block_conditions(owner, then_branch, ctx, out);
            if let Some(other) = else_branch {
                collect_expr_conditions(owner, other, ctx, out);
            }
        }
        ExprKind::Block(b)
        | ExprKind::Loop { body: b, .. }
        | ExprKind::ComptimeFor { body: b, .. }
        | ExprKind::Provide { body: b, .. } => collect_block_conditions(owner, b, ctx, out),
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_block_conditions(owner, then_branch, ctx, out);
            if let Some(eb) = else_branch {
                match eb {
                    slime_syntax::ast::ElseBranch::Block(b) => {
                        collect_block_conditions(owner, b, ctx, out);
                    }
                    slime_syntax::ast::ElseBranch::If(inner) => {
                        collect_expr_conditions(owner, inner, ctx, out);
                    }
                }
            }
        }
        ExprKind::While { body, .. } | ExprKind::For { body, .. } => {
            collect_block_conditions(owner, body, ctx, out);
        }
        ExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_expr_conditions(owner, &arm.body, ctx, out);
            }
        }
        ExprKind::Closure { body, .. } => collect_expr_conditions(owner, body, ctx, out),
        _ => {}
    }
}

fn collect_block_conditions(
    owner: &str,
    block: &Block,
    ctx: &TargetContext,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            slime_syntax::ast::StmtKind::Let { init, .. } => {
                collect_expr_conditions(owner, init, ctx, out);
            }
            slime_syntax::ast::StmtKind::Assign { value, .. } => {
                collect_expr_conditions(owner, value, ctx, out);
            }
            slime_syntax::ast::StmtKind::Expr { expr, .. } => {
                collect_expr_conditions(owner, expr, ctx, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_conditions(owner, tail, ctx, out);
    }
}

fn matched_bytes(ledger: &ByteLedger, symbol: &str, active: bool) -> u64 {
    if !active {
        return 0;
    }
    ledger
        .entries
        .iter()
        .filter(|e| {
            let clean = e
                .consumer
                .strip_prefix("__slime_cgu_")
                .unwrap_or(&e.consumer)
                .trim_start_matches('_');
            e.consumer == symbol
                || clean == symbol
                || e.consumer.ends_with(&format!("__{symbol}"))
                || e.consumer.ends_with(&format!("_{symbol}"))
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
    let feat_set: BTreeSet<String> = features.iter().cloned().collect();
    let ctx = TargetContext::from_profile(profile, feat_set);

    let mut entries = Vec::new();
    for entry_path in source_paths {
        let text = fs::read_to_string(&entry_path)
            .map_err(|e| format!("failed to read `{}`: {e}", entry_path.display()))?;
        let edition = Manifest::source_edition(&entry_path)?;
        let parsed = slime_syntax::parse_with_edition(FileId(0), &text, edition);
        for item in &parsed.module.items {
            let (item_name, kind, body) = match &item.kind {
                ItemKind::Fn(f) => (f.name.name.clone(), "fn", f.body.as_ref()),
                ItemKind::Struct(s) => (s.name.name.clone(), "struct", None),
                ItemKind::Enum(e) => (e.name.name.clone(), "enum", None),
                ItemKind::Const(c) => (c.name.name.clone(), "const", None),
                ItemKind::TypeAlias(t) => (t.name.name.clone(), "type", None),
                ItemKind::Extern(ext) => {
                    let outer_when = item
                        .attrs
                        .iter()
                        .find(|a| a.name.name == "when")
                        .and_then(|a| parse_when_attr(a).ok());
                    for sub in &ext.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            let inner_when = sub
                                .attrs
                                .iter()
                                .find(|a| a.name.name == "when")
                                .and_then(|a| parse_when_attr(a).ok());
                            let cond = match (&outer_when, inner_when) {
                                (Some(a), Some(b)) => {
                                    Some(slime_syntax::targets::TargetCond::conjoin(a.clone(), b))
                                }
                                (Some(a), None) => Some(a.clone()),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            };
                            if let Some(c) = cond {
                                let active = c.eval(&ctx);
                                entries.push(ConditionLedgerEntry {
                                    item: f.name.name.clone(),
                                    kind: "extern",
                                    condition: c.format_cond(),
                                    active,
                                    linked_bytes: matched_bytes(ledger, &f.name.name, active),
                                });
                            }
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(attr) = item.attrs.iter().find(|a| a.name.name == "when") {
                if let Ok(cond) = parse_when_attr(attr) {
                    let active = cond.eval(&ctx);
                    entries.push(ConditionLedgerEntry {
                        item: item_name.clone(),
                        kind,
                        condition: cond.format_cond(),
                        active,
                        linked_bytes: matched_bytes(ledger, &item_name, active),
                    });
                }
            }
            if let Some(b) = body {
                collect_block_conditions(&item_name, b, &ctx, &mut entries);
            }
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
        let _ = write!(
            chunk,
            "{{\"item\":\"{}\",\"kind\":\"{}\",\"condition\":\"{}\",\"active\":{},\"linked_bytes\":{}}}",
            json_escape(&c.item),
            c.kind,
            json_escape(&c.condition),
            c.active,
            c.linked_bytes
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
        println!(
            "  [{state:<8}] {:<8} {:<24} {:>8} B  when {}",
            c.kind, c.item, c.linked_bytes, c.condition
        );
    }
}
