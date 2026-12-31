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
    /// `Some(0)` when inactive, `Some(bytes)` for active items matched by symbol,
    /// and `None` for active inline `when` expressions whose bytes live inside the
    /// enclosing function.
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

fn collect_expr_conditions(
    owner: &str,
    expr: &Expr,
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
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
                out.push(ConditionLedgerEntry {
                    item: owner.to_owned(),
                    kind: "when_expr",
                    condition: c.format_cond(),
                    active,
                    linked_bytes: if active { None } else { Some(0) },
                });
            }
            collect_block_conditions(owner, then_branch, combined.as_ref(), ctx, out);
            if let Some(other) = else_branch {
                let else_outer = match parsed {
                    Some(p) => conjoin_opt(outer_cond, Some(p.negate())),
                    None => outer_cond.cloned(),
                };
                collect_expr_conditions(owner, other, else_outer.as_ref(), ctx, out);
            }
        }
        ExprKind::Literal(_) | ExprKind::Path(_) | ExprKind::Continue { .. } | ExprKind::Error => {}
        ExprKind::EnumShorthand { args, .. } => {
            if let Some(args) = args {
                for a in args {
                    collect_expr_conditions(owner, &a.value, outer_cond, ctx, out);
                }
            }
        }
        ExprKind::Tuple(items) | ExprKind::Array(items) => {
            for item in items {
                collect_expr_conditions(owner, item, outer_cond, ctx, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_expr_conditions(owner, value, outer_cond, ctx, out);
            collect_expr_conditions(owner, count, outer_cond, ctx, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_expr_conditions(owner, &e.key, outer_cond, ctx, out);
                collect_expr_conditions(owner, &e.value, outer_cond, ctx, out);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    collect_expr_conditions(owner, v, outer_cond, ctx, out);
                }
            }
            if let Some(r) = rest {
                collect_expr_conditions(owner, r, outer_cond, ctx, out);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. }
        | ExprKind::Yield { value: inner }
        | ExprKind::Closure { body: inner, .. } => {
            collect_expr_conditions(owner, inner, outer_cond, ctx, out);
        }
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Index { base: lhs, index: rhs } => {
            collect_expr_conditions(owner, lhs, outer_cond, ctx, out);
            collect_expr_conditions(owner, rhs, outer_cond, ctx, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_conditions(owner, s, outer_cond, ctx, out);
            }
            if let Some(e) = end {
                collect_expr_conditions(owner, e, outer_cond, ctx, out);
            }
        }
        ExprKind::MethodCall { base, args, .. } => {
            collect_expr_conditions(owner, base, outer_cond, ctx, out);
            for a in args {
                collect_expr_conditions(owner, &a.value, outer_cond, ctx, out);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_expr_conditions(owner, callee, outer_cond, ctx, out);
            for a in args {
                collect_expr_conditions(owner, &a.value, outer_cond, ctx, out);
            }
        }
        ExprKind::Block(b)
        | ExprKind::Loop { body: b, .. }
        | ExprKind::ComptimeFor { body: b, .. } => {
            collect_block_conditions(owner, b, outer_cond, ctx, out);
        }
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_conditions(owner, p, outer_cond, ctx, out);
            }
            collect_block_conditions(owner, body, outer_cond, ctx, out);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, out);
            collect_block_conditions(owner, then_branch, outer_cond, ctx, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => {
                        collect_block_conditions(owner, b, outer_cond, ctx, out);
                    }
                    ElseBranch::If(inner) => {
                        collect_expr_conditions(owner, inner, outer_cond, ctx, out);
                    }
                }
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_conditions(owner, scrutinee, outer_cond, ctx, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_conditions(owner, g, outer_cond, ctx, out);
                }
                collect_expr_conditions(owner, &arm.body, outer_cond, ctx, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_expr_conditions(owner, iter, outer_cond, ctx, out);
            collect_block_conditions(owner, body, outer_cond, ctx, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, out);
            collect_block_conditions(owner, body, outer_cond, ctx, out);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_expr_conditions(owner, v, outer_cond, ctx, out);
            }
        }
        ExprKind::Assert { cond, message } => {
            collect_expr_conditions(owner, cond, outer_cond, ctx, out);
            if let Some(m) = message {
                collect_expr_conditions(owner, m, outer_cond, ctx, out);
            }
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr { expr: inner, .. } = part {
                    collect_expr_conditions(owner, inner, outer_cond, ctx, out);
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
    out: &mut Vec<ConditionLedgerEntry>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let {
                init, else_branch, ..
            } => {
                collect_expr_conditions(owner, init, outer_cond, ctx, out);
                if let Some(eb) = else_branch {
                    collect_block_conditions(owner, eb, outer_cond, ctx, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_expr_conditions(owner, target, outer_cond, ctx, out);
                collect_expr_conditions(owner, value, outer_cond, ctx, out);
            }
            StmtKind::Expr { expr, .. } => {
                collect_expr_conditions(owner, expr, outer_cond, ctx, out);
            }
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_expr_conditions(owner, body, outer_cond, ctx, out);
            }
            StmtKind::Item(item) => {
                collect_item_conditions(item, outer_cond, ctx, None, out);
            }
            StmtKind::WorkgroupVar { .. } | StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_conditions(owner, tail, outer_cond, ctx, out);
    }
}

fn collect_item_conditions(
    item: &Item,
    outer_cond: Option<&TargetCond>,
    ctx: &TargetContext,
    ledger: Option<&ByteLedger>,
    out: &mut Vec<ConditionLedgerEntry>,
) {
    let combined = conjoin_opt(outer_cond, item_when(&item.attrs));
    match &item.kind {
        ItemKind::Mod(m) => {
            if let Some(ref c) = combined {
                out.push(ConditionLedgerEntry {
                    item: m.name.name.clone(),
                    kind: "mod",
                    condition: c.format_cond(),
                    active: c.eval(ctx),
                    linked_bytes: if c.eval(ctx) { None } else { Some(0) },
                });
            }
            if let Some(items) = &m.body {
                for sub in items {
                    collect_item_conditions(sub, combined.as_ref(), ctx, ledger, out);
                }
            }
        }
        ItemKind::Impl(imp) => {
            for sub in &imp.items {
                collect_item_conditions(sub, combined.as_ref(), ctx, ledger, out);
            }
        }
        ItemKind::Extern(ext) => {
            for sub in &ext.items {
                if let ItemKind::Fn(f) = &sub.kind {
                    if let Some(c) = conjoin_opt(combined.as_ref(), item_when(&sub.attrs)) {
                        let active = c.eval(ctx);
                        let bytes = if active {
                            ledger.map(|bl| matched_bytes(bl, &f.name.name, true))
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
                    ledger.map(|bl| matched_bytes(bl, &f.name.name, true))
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
                collect_block_conditions(&f.name.name, body, combined.as_ref(), ctx, out);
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
                        ledger.map(|bl| matched_bytes(bl, &s.name.name, true))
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
                        ledger.map(|bl| matched_bytes(bl, &e.name.name, true))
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
                    linked_bytes: if active { None } else { Some(0) },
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
                        ledger.map(|bl| matched_bytes(bl, &cn.name.name, true))
                    } else {
                        Some(0)
                    },
                });
            }
            if let Some(val) = &cn.value {
                collect_expr_conditions(&cn.name.name, val, combined.as_ref(), ctx, out);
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
                    linked_bytes: if active { None } else { Some(0) },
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
                    linked_bytes: if active { None } else { Some(0) },
                });
            }
            collect_block_conditions(&t.name, &t.body, combined.as_ref(), ctx, out);
        }
        ItemKind::Use(_) | ItemKind::Capability(_) | ItemKind::Error(_) => {}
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
                || clean.ends_with(&format!("__{symbol}"))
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
            slime_pkg::resolve_enabled_features(&manifest, target_kind, features)
                .map_err(|diags| {
                    diags
                        .into_iter()
                        .map(|d| d.message)
                        .collect::<Vec<_>>()
                        .join("; ")
                })?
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
            entries.push(ConditionLedgerEntry {
                item: entry_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("<module>")
                    .to_owned(),
                kind: "module",
                condition: c.format_cond(),
                active,
                linked_bytes: if active { None } else { Some(0) },
            });
        }
        for item in &parsed.module.items {
            collect_item_conditions(item, mod_cond.as_ref(), &ctx, Some(ledger), &mut entries);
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
}
