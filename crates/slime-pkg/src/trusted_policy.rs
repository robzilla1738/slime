//! Workspace trust-boundary counting, `[workspace] forbid_trusted` / `max_trusted`
//! policy enforcement, and machine-checkable `@slime-obligation(...)` verification.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::FileId;
use slime_syntax::ast::{Block, ElseBranch, Expr, ExprKind, GenericArg, Item, ItemKind, StmtKind, TypeExpr, TypeKind};
use slime_syntax::{parse_with_edition, Edition};

use crate::{resolve_package_graph, verify_package_permissions, Manifest, TargetKind};

/// Schema version for `slime verify --json` reports.
pub const TRUST_VERIFY_SCHEMA_VERSION: u32 = 1;

/// Machine-checkable verification status of one trusted-primitive obligation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationStatus {
    /// Discharged statically from the declared obligation expression.
    Proven,
    /// Backed by a valid runtime precondition and a witness found in the target.
    RuntimeChecked,
    /// Missing witness, missing expression, or unverified assumption.
    Unproven,
    /// Contradictory, malformed, or violated obligation clause.
    Failed,
}

impl ObligationStatus {
    /// Canonical lowercase label used in human and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::RuntimeChecked => "runtime_checked",
            Self::Unproven => "unproven",
            Self::Failed => "failed",
        }
    }
}

/// One parsed and checked `@slime-obligation(...)` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustObligation {
    /// Obligation identifier declared in `id="..."`.
    pub id: String,
    /// Owning package or file stem.
    pub package: String,
    /// Package-relative source path.
    pub file: String,
    /// 1-based source line number.
    pub line: usize,
    /// Obligation category (e.g. `alignment`, `atomic_ordering`, `dma_handoff`).
    pub kind: String,
    /// Machine-checkable expression string.
    pub expr: String,
    /// Declared witness test or function name, if any.
    pub witness: String,
    /// Verification outcome.
    pub status: ObligationStatus,
    /// Short explanation of the outcome.
    pub detail: String,
}

/// Per-package trust-boundary counts and obligation results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageTrustSummary {
    /// Canonical package or file name.
    pub name: String,
    /// Whether `trusted = true` (or `@!trusted` for standalone files) is declared.
    pub trusted: bool,
    /// Count of `extern "c"` declarations.
    pub extern_c_count: usize,
    /// Count of `Ptr<T>` / `MutPtr<T>` raw pointer type uses.
    pub raw_ptr_count: usize,
    /// Count of `@!trusted` module attributes.
    pub trusted_attr_count: usize,
    /// Count of native source/header/object/archive input files.
    pub native_input_count: usize,
    /// Native link libraries declared in `[package] links`.
    pub links: Vec<String>,
    /// Verified obligations found in this package.
    pub obligations: Vec<TrustObligation>,
    /// Obligations discharged statically.
    pub proven_count: usize,
    /// Obligations backed by valid target witnesses.
    pub runtime_checked_count: usize,
    /// Obligations lacking a valid witness.
    pub unproven_count: usize,
    /// Malformed or violated obligations.
    pub failed_count: usize,
}

/// Complete `slime verify` report across a file, package, or workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTrustReport {
    /// Always [`TRUST_VERIFY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// True when `[workspace] forbid_trusted = true` or `--forbid-trusted` is active.
    pub workspace_forbid_trusted: bool,
    /// Optional `[workspace] max_trusted = N` cap.
    pub workspace_max_trusted: Option<usize>,
    /// Number of packages introducing any trusted or foreign boundary.
    pub total_trusted_packages: usize,
    /// Total `extern "c"` declarations across verified packages.
    pub total_extern_c: usize,
    /// Total raw pointer type uses across verified packages.
    pub total_raw_ptrs: usize,
    /// Total `@!trusted` module attributes across verified packages.
    pub total_trusted_attrs: usize,
    /// Total parsed obligations.
    pub total_obligations: usize,
    /// Total statically proven obligations.
    pub proven_count: usize,
    /// Total witness-backed runtime-checked obligations.
    pub runtime_checked_count: usize,
    /// Total unproven obligations.
    pub unproven_count: usize,
    /// Total failed obligations.
    pub failed_count: usize,
    /// Policy violations (`E0221`) detected across the graph.
    pub violations: Vec<String>,
    /// Per-package summaries.
    pub packages: Vec<PackageTrustSummary>,
}

/// Options controlling `verify_trust_path`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrustVerifyOptions {
    /// Fail when any obligation has status `Unproven`.
    pub strict: bool,
    /// Force `forbid_trusted` even when no workspace manifest declares it.
    pub forbid_trusted: bool,
}

impl WorkspaceTrustReport {
    /// Returns `true` when policy checks and obligations pass under `strict`.
    pub fn passed(&self, strict: bool) -> bool {
        self.violations.is_empty()
            && self.failed_count == 0
            && (!strict || self.unproven_count == 0)
    }
}

/// Verifies trust boundaries, counts, workspace bans, and obligations for a file,
/// package directory, `slime.toml`, or virtual workspace root.
pub fn verify_trust_path(
    target: &Path,
    opts: TrustVerifyOptions,
) -> Result<WorkspaceTrustReport, String> {
    if !target.exists() {
        return Err(format!("path does not exist: {}", target.display()));
    }
    let abs = std::path::absolute(target).map_err(|e| e.to_string())?;
    let (mut forbid_trusted, mut max_trusted) = find_enclosing_workspace_policy(&abs)?;
    if opts.forbid_trusted {
        forbid_trusted = true;
    }

    let mut pkg_map: BTreeMap<String, PackageTrustSummary> = BTreeMap::new();
    let mut violations: Vec<String> = Vec::new();
    let mut seen_violation_keys: BTreeSet<String> = BTreeSet::new();
    let mut push_violation = |msg: String| {
        if seen_violation_keys.insert(msg.clone()) {
            violations.push(msg);
        }
    };

    let manifest_path = if abs.is_dir() {
        let m = abs.join("slime.toml");
        m.is_file().then_some(m)
    } else if abs.file_name().is_some_and(|n| n == "slime.toml") {
        Some(abs.clone())
    } else {
        None
    };

    if let Some(mpath) = manifest_path {
        let root_dir = mpath.parent().unwrap_or_else(|| Path::new("."));
        let manifest = Manifest::load(&mpath)?;
        if manifest.workspace_forbid_trusted {
            forbid_trusted = true;
        }
        if let Some(cap) = manifest.workspace_max_trusted {
            max_trusted = Some(max_trusted.map_or(cap, |prev| prev.min(cap)));
        }

        let roots: Vec<PathBuf> = if !manifest.workspace_members.is_empty() && manifest.package.is_none() {
            manifest
                .workspace_members
                .iter()
                .map(|m| root_dir.join(m))
                .collect()
        } else {
            vec![root_dir.to_path_buf()]
        };

        for pkg_root in roots {
            let graph = resolve_package_graph(&pkg_root, TargetKind::Native).map_err(|diags| {
                diags
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
            for d in verify_package_permissions(&graph, None) {
                push_violation(format!(
                    "[{}] {}",
                    d.code.as_ref().map_or("E0221", |c| c.0),
                    d.message
                ));
            }
            for pkg_name in &graph.topo_order {
                let rp = &graph.packages[pkg_name];
                let declared_trusted = rp.manifest.package.as_ref().is_some_and(|m| m.trusted);
                let links = rp
                    .manifest
                    .package
                    .as_ref()
                    .map(|m| m.links.clone())
                    .unwrap_or_default();
                let mut witnesses = BTreeSet::new();
                let mut raw_obs = Vec::new();
                let mut extern_c = 0usize;
                let mut raw_ptrs = 0usize;
                let mut trusted_attrs = 0usize;

                for (file_path, src) in rp.source_snapshot() {
                    let display = file_path
                        .strip_prefix(&rp.root)
                        .unwrap_or(file_path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    collect_slime_witnesses(src, &mut witnesses);
                    let stats = scan_slime_source(src, rp.edition());
                    extern_c += stats.extern_c;
                    raw_ptrs += stats.raw_ptrs;
                    trusted_attrs += stats.trusted_attrs;
                    parse_obligation_comments(src, &rp.name, &display, &mut raw_obs);
                }
                for rel in rp.native_inputs.keys() {
                    let full = rp.root.join(rel);
                    if let Ok(text) = fs::read_to_string(&full) {
                        collect_c_witnesses(&text, &mut witnesses);
                        parse_obligation_comments(&text, &rp.name, rel, &mut raw_obs);
                    }
                }
                let obligations = check_obligations(raw_obs, &witnesses);
                let summary = build_pkg_summary(
                    rp.name.clone(),
                    declared_trusted,
                    extern_c,
                    raw_ptrs,
                    trusted_attrs,
                    rp.native_inputs.len(),
                    links,
                    obligations,
                );
                if summary.trusted_attr_count > 0 && !declared_trusted {
                    push_violation(format!(
                        "[E0221] package `{}` uses `@!trusted` without `trusted = true` in slime.toml",
                        summary.name
                    ));
                }
                pkg_map.insert(summary.name.clone(), summary);
            }
        }
    } else {
        let text = fs::read_to_string(&abs)
            .map_err(|e| format!("failed to read {}: {e}", abs.display()))?;
        let display = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| abs.to_string_lossy().into_owned());
        let name = abs
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        let ext = abs
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let mut witnesses = BTreeSet::new();
        let mut raw_obs = Vec::new();
        let mut extern_c = 0usize;
        let mut raw_ptrs = 0usize;
        let mut trusted_attrs = 0usize;
        let is_c = matches!(ext, "c" | "h" | "cc" | "cpp" | "hpp");
        if is_c {
            collect_c_witnesses(&text, &mut witnesses);
            parse_obligation_comments(&text, &name, &display, &mut raw_obs);
        } else {
            let edition = Manifest::source_edition(&abs)?;
            collect_slime_witnesses(&text, &mut witnesses);
            let stats = scan_slime_source(&text, edition);
            extern_c = stats.extern_c;
            raw_ptrs = stats.raw_ptrs;
            trusted_attrs = stats.trusted_attrs;
            parse_obligation_comments(&text, &name, &display, &mut raw_obs);
        }
        let obligations = check_obligations(raw_obs, &witnesses);
        let declared_trusted = trusted_attrs > 0;
        if (extern_c > 0 || raw_ptrs > 0) && !declared_trusted {
            push_violation(format!(
                "[E0221] file `{display}` introduces `extern \"c\"` or raw pointers without `@!trusted`"
            ));
        }
        pkg_map.insert(
            name.clone(),
            build_pkg_summary(
                name,
                declared_trusted,
                extern_c,
                raw_ptrs,
                trusted_attrs,
                0,
                Vec::new(),
                obligations,
            ),
        );
    }

    let packages: Vec<PackageTrustSummary> = pkg_map.into_values().collect();
    let mut total_trusted_packages = 0usize;
    let mut total_extern_c = 0usize;
    let mut total_raw_ptrs = 0usize;
    let mut total_trusted_attrs = 0usize;
    let mut total_obligations = 0usize;
    let mut proven_count = 0usize;
    let mut runtime_checked_count = 0usize;
    let mut unproven_count = 0usize;
    let mut failed_count = 0usize;

    for pkg in &packages {
        let has_boundary = pkg.trusted
            || pkg.extern_c_count > 0
            || pkg.raw_ptr_count > 0
            || pkg.trusted_attr_count > 0
            || pkg.native_input_count > 0
            || !pkg.links.is_empty();
        if has_boundary {
            total_trusted_packages += 1;
            if forbid_trusted {
                push_violation(format!(
                    "[E0221] package `{}` violates `[workspace] forbid_trusted = true` (trusted={}, extern_c={}, raw_ptrs={}, trusted_attrs={}, native_inputs={}, links={})",
                    pkg.name,
                    pkg.trusted,
                    pkg.extern_c_count,
                    pkg.raw_ptr_count,
                    pkg.trusted_attr_count,
                    pkg.native_input_count,
                    pkg.links.len()
                ));
            }
        }
        total_extern_c += pkg.extern_c_count;
        total_raw_ptrs += pkg.raw_ptr_count;
        total_trusted_attrs += pkg.trusted_attr_count;
        total_obligations += pkg.obligations.len();
        proven_count += pkg.proven_count;
        runtime_checked_count += pkg.runtime_checked_count;
        unproven_count += pkg.unproven_count;
        failed_count += pkg.failed_count;
    }

    if let Some(cap) = max_trusted {
        if total_trusted_packages > cap {
            push_violation(format!(
                "[E0221] trusted package count {total_trusted_packages} exceeds `[workspace] max_trusted = {cap}`"
            ));
        }
    }

    Ok(WorkspaceTrustReport {
        schema_version: TRUST_VERIFY_SCHEMA_VERSION,
        workspace_forbid_trusted: forbid_trusted,
        workspace_max_trusted: max_trusted,
        total_trusted_packages,
        total_extern_c,
        total_raw_ptrs,
        total_trusted_attrs,
        total_obligations,
        proven_count,
        runtime_checked_count,
        unproven_count,
        failed_count,
        violations,
        packages,
    })
}

fn find_enclosing_workspace_policy(start: &Path) -> Result<(bool, Option<usize>), String> {
    let mut forbid = false;
    let mut max_cap: Option<usize> = None;
    let base = if start.is_dir() {
        start
    } else {
        start.parent().unwrap_or(start)
    };
    for dir in base.ancestors() {
        let toml = dir.join("slime.toml");
        if toml.is_file() {
            let m = Manifest::load(&toml)?;
            if m.workspace_forbid_trusted {
                forbid = true;
            }
            if let Some(cap) = m.workspace_max_trusted {
                max_cap = Some(max_cap.map_or(cap, |prev| prev.min(cap)));
            }
            if !m.workspace_members.is_empty() && m.package.is_none() {
                break;
            }
        }
    }
    Ok((forbid, max_cap))
}

#[allow(clippy::too_many_arguments)]
fn build_pkg_summary(
    name: String,
    trusted: bool,
    extern_c_count: usize,
    raw_ptr_count: usize,
    trusted_attr_count: usize,
    native_input_count: usize,
    links: Vec<String>,
    obligations: Vec<TrustObligation>,
) -> PackageTrustSummary {
    let mut proven_count = 0usize;
    let mut runtime_checked_count = 0usize;
    let mut unproven_count = 0usize;
    let mut failed_count = 0usize;
    for ob in &obligations {
        match ob.status {
            ObligationStatus::Proven => proven_count += 1,
            ObligationStatus::RuntimeChecked => runtime_checked_count += 1,
            ObligationStatus::Unproven => unproven_count += 1,
            ObligationStatus::Failed => failed_count += 1,
        }
    }
    PackageTrustSummary {
        name,
        trusted,
        extern_c_count,
        raw_ptr_count,
        trusted_attr_count,
        native_input_count,
        links,
        obligations,
        proven_count,
        runtime_checked_count,
        unproven_count,
        failed_count,
    }
}

struct SourceStats {
    extern_c: usize,
    raw_ptrs: usize,
    trusted_attrs: usize,
}

fn scan_slime_source(src: &str, edition: Edition) -> SourceStats {
    let parsed = parse_with_edition(FileId(0), src, edition);
    let mut stats = SourceStats {
        extern_c: 0,
        raw_ptrs: 0,
        trusted_attrs: parsed
            .module
            .attrs
            .iter()
            .filter(|a| a.name.name == "trusted")
            .count(),
    };
    for item in &parsed.module.items {
        scan_item(item, &mut stats);
    }
    stats
}

fn scan_type(ty: &TypeExpr, stats: &mut SourceStats) {
    match &ty.kind {
        TypeKind::Path(path) => {
            for seg in &path.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    stats.raw_ptrs += 1;
                }
                for g in &seg.generics {
                    if let GenericArg::Type(inner) = g {
                        scan_type(inner, stats);
                    }
                }
            }
        }
        TypeKind::Tuple(elems) => elems.iter().for_each(|e| scan_type(e, stats)),
        TypeKind::Array { elem, .. } | TypeKind::Slice(elem) => scan_type(elem, stats),
        TypeKind::Fn { params, ret, .. } => {
            params.iter().for_each(|p| scan_type(&p.ty, stats));
            if let Some(r) = ret {
                scan_type(r, stats);
            }
        }
        TypeKind::Refined { base, .. } => scan_type(base, stats),
        TypeKind::Attributed { inner, .. } => scan_type(inner, stats),
        TypeKind::Infer | TypeKind::Error => {}
    }
}

fn scan_item(item: &Item, stats: &mut SourceStats) {
    match &item.kind {
        ItemKind::Fn(f) => {
            for p in &f.params {
                if let Some(ty) = &p.ty {
                    scan_type(ty, stats);
                }
            }
            if let Some(ret) = &f.ret {
                scan_type(ret, stats);
            }
            if let Some(body) = &f.body {
                scan_block(body, stats);
            }
        }
        ItemKind::Extern(ext) => {
            stats.extern_c += ext.items.len();
            for sub in &ext.items {
                scan_item(sub, stats);
            }
        }
        ItemKind::Mod(m) => {
            if let Some(body) = &m.body {
                for sub in body {
                    scan_item(sub, stats);
                }
            }
        }
        ItemKind::Impl(im) => {
            scan_type(&im.target, stats);
            for sub in &im.items {
                scan_item(sub, stats);
            }
        }
        ItemKind::Trait(tr) => {
            for sub in &tr.items {
                scan_item(sub, stats);
            }
        }
        ItemKind::Struct(s) => match &s.body {
            slime_syntax::ast::StructBody::Named(fields) => {
                fields.iter().for_each(|f| scan_type(&f.ty, stats));
            }
            slime_syntax::ast::StructBody::Tuple(fields) => {
                fields.iter().for_each(|f| scan_type(&f.ty, stats));
            }
            slime_syntax::ast::StructBody::Unit => {}
        },
        ItemKind::Enum(e) => {
            for v in &e.variants {
                match &v.kind {
                    slime_syntax::ast::EnumVariantKind::Tuple(fields) => {
                        fields.iter().for_each(|f| scan_type(&f.ty, stats));
                    }
                    slime_syntax::ast::EnumVariantKind::Struct(fields) => {
                        fields.iter().for_each(|f| scan_type(&f.ty, stats));
                    }
                    slime_syntax::ast::EnumVariantKind::Unit => {}
                }
            }
        }
        ItemKind::TypeAlias(t) => {
            if let Some(ty) = &t.ty {
                scan_type(ty, stats);
            }
        }
        ItemKind::Const(c) => scan_type(&c.ty, stats),
        ItemKind::Test(t) => scan_block(&t.body, stats),
        _ => {}
    }
}

fn scan_block(block: &Block, stats: &mut SourceStats) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Item(it) => scan_item(it, stats),
            StmtKind::Let { ty, init, else_branch, .. } => {
                if let Some(t) = ty {
                    scan_type(t, stats);
                }
                scan_expr(init, stats);
                if let Some(eb) = else_branch {
                    scan_block(eb, stats);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                scan_expr(target, stats);
                scan_expr(value, stats);
            }
            StmtKind::Expr { expr, .. } => scan_expr(expr, stats),
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => scan_expr(body, stats),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        scan_expr(tail, stats);
    }
}

fn scan_expr(expr: &Expr, stats: &mut SourceStats) {
    match &expr.kind {
        ExprKind::TypeApply { expr: base, args } => {
            scan_expr(base, stats);
            for a in args {
                if let GenericArg::Type(t) = a {
                    scan_type(t, stats);
                }
            }
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => scan_block(b, stats),
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            scan_expr(cond, stats);
            scan_block(then_branch, stats);
            match else_branch {
                Some(ElseBranch::Block(b)) => scan_block(b, stats),
                Some(ElseBranch::If(e)) => scan_expr(e, stats),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            scan_expr(scrutinee, stats);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr(g, stats);
                }
                scan_expr(&arm.body, stats);
            }
        }
        ExprKind::For { iter, body, .. } => {
            scan_expr(iter, stats);
            scan_block(body, stats);
        }
        ExprKind::While { cond, body, .. } => {
            scan_expr(cond, stats);
            scan_block(body, stats);
        }
        ExprKind::Closure { body, .. } => scan_expr(body, stats),
        ExprKind::Provide { providers, body } => {
            providers.iter().for_each(|p| scan_expr(p, stats));
            scan_block(body, stats);
        }
        _ => {}
    }
}

fn collect_slime_witnesses(src: &str, out: &mut BTreeSet<String>) {
    for line in src.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("pub fn ").or_else(|| t.strip_prefix("fn ")) {
            if let Some(name) = leading_ident(rest) {
                out.insert(name.to_owned());
            }
        } else if let Some(rest) = t.strip_prefix("test \"") {
            if let Some((name, _)) = rest.split_once('"') {
                out.insert(name.to_owned());
            }
        }
    }
}

fn collect_c_witnesses(src: &str, out: &mut BTreeSet<String>) {
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || t.starts_with('#') {
            continue;
        }
        if let Some(idx) = t.find('(') {
            let before = t[..idx].trim();
            if let Some(name) = before.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next_back() {
                if !name.is_empty()
                    && !matches!(name, "if" | "for" | "while" | "switch" | "return" | "sizeof")
                {
                    out.insert(name.to_owned());
                }
            }
        }
    }
}

fn leading_ident(s: &str) -> Option<&str> {
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or(s.len());
    (end > 0).then_some(&s[..end])
}

struct RawObligation {
    package: String,
    file: String,
    line: usize,
    id: String,
    kind: String,
    expr: String,
    witness: String,
    parse_error: Option<String>,
}

fn parse_obligation_comments(src: &str, pkg: &str, file: &str, out: &mut Vec<RawObligation>) {
    const MARKER: &str = "@slime-obligation(";
    for (idx, line) in src.lines().enumerate() {
        let trimmed = line.trim();
        let is_comment = trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*');
        if !is_comment {
            continue;
        }
        let Some(pos) = trimmed.find(MARKER) else {
            continue;
        };
        let rest = &trimmed[pos + MARKER.len()..];
        let Some(end) = find_closing_paren(rest) else {
            out.push(RawObligation {
                package: pkg.to_owned(),
                file: file.to_owned(),
                line: idx + 1,
                id: format!("line_{}", idx + 1),
                kind: "unknown".to_owned(),
                expr: String::new(),
                witness: String::new(),
                parse_error: Some("unterminated `@slime-obligation(...)` annotation".to_owned()),
            });
            continue;
        };
        let body = &rest[..end];
        let kvs = parse_kv_pairs(body);
        let id = kvs
            .get("id")
            .cloned()
            .unwrap_or_else(|| format!("line_{}", idx + 1));
        let kind = kvs.get("kind").cloned().unwrap_or_default();
        let expr = kvs.get("expr").cloned().unwrap_or_default();
        let witness = kvs.get("witness").cloned().unwrap_or_default();
        out.push(RawObligation {
            package: pkg.to_owned(),
            file: file.to_owned(),
            line: idx + 1,
            id,
            kind,
            expr,
            witness,
            parse_error: None,
        });
    }
}

fn find_closing_paren(s: &str) -> Option<usize> {
    let mut in_quote = false;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quote {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if ch == ')' && !in_quote {
            return Some(i);
        }
    }
    None
}

fn parse_kv_pairs(body: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let key = body[k_start..i].to_owned();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut s = String::new();
            let mut esc = false;
            while i < bytes.len() {
                let c = bytes[i] as char;
                i += 1;
                if esc {
                    s.push(c);
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    break;
                } else {
                    s.push(c);
                }
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            body[v_start..i].trim().to_owned()
        };
        if !key.is_empty() {
            out.insert(key, val);
        }
    }
    out
}

fn check_obligations(raws: Vec<RawObligation>, witnesses: &BTreeSet<String>) -> Vec<TrustObligation> {
    raws.into_iter()
        .map(|r| {
            let (status, detail) = if let Some(err) = r.parse_error {
                (ObligationStatus::Failed, err)
            } else {
                evaluate_obligation(&r.kind, &r.expr, &r.witness, witnesses)
            };
            TrustObligation {
                id: r.id,
                package: r.package,
                file: r.file,
                line: r.line,
                kind: r.kind,
                expr: r.expr,
                witness: r.witness,
                status,
                detail,
            }
        })
        .collect()
}

fn parse_expr_kvs(expr: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for part in expr.split(',') {
        if let Some((k, v)) = part.split_once('=') {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    map
}

fn parse_range(raw: &str) -> Option<(u64, u64)> {
    let inner = raw.strip_prefix('[')?.strip_suffix(']')?;
    let (s, e) = inner.split_once("..")?;
    Some((s.trim().parse().ok()?, e.trim().parse().ok()?))
}

fn order_valid_load(o: &str) -> bool {
    matches!(o, "relaxed" | "acquire" | "seq_cst")
}

fn order_valid_store(o: &str) -> bool {
    matches!(o, "relaxed" | "release" | "seq_cst")
}

fn order_rank(o: &str) -> Option<u8> {
    match o {
        "relaxed" => Some(0),
        "acquire" | "release" => Some(1),
        "acq_rel" => Some(2),
        "seq_cst" => Some(3),
        _ => None,
    }
}

fn evaluate_obligation(
    kind: &str,
    expr: &str,
    witness: &str,
    witnesses: &BTreeSet<String>,
) -> (ObligationStatus, String) {
    if expr.trim().is_empty() {
        return (ObligationStatus::Failed, "empty obligation expression".to_owned());
    }
    let kvs = parse_expr_kvs(expr);
    match kind {
        "alignment" => {
            let Some(a) = kvs.get("align").and_then(|v| v.parse::<u64>().ok()) else {
                return (ObligationStatus::Failed, "expected `align=<u64>`".to_owned());
            };
            if a > 0 && a.is_power_of_two() {
                (ObligationStatus::Proven, format!("alignment {a} is a non-zero power of two"))
            } else {
                (ObligationStatus::Failed, format!("alignment {a} is not a non-zero power of two"))
            }
        }
        "atomic_ordering" => {
            let op = kvs.get("op").map(String::as_str).unwrap_or("");
            let order = kvs.get("order").map(String::as_str).unwrap_or("");
            let failure = kvs.get("failure").map(String::as_str);
            let ok = match op {
                "load" => order_valid_load(order),
                "store" => order_valid_store(order),
                "rmw" => order_rank(order).is_some(),
                "cas" => match (order_rank(order), failure) {
                    (Some(sr), Some(f)) => {
                        order_valid_load(f)
                            && !(order == "release" && f == "acquire")
                            && order_rank(f).is_some_and(|fr| fr <= sr)
                    }
                    _ => false,
                },
                _ => false,
            };
            if ok {
                (ObligationStatus::Proven, format!("valid C11 memory order for `{op}`"))
            } else {
                (ObligationStatus::Failed, format!("invalid C11 memory ordering `{expr}`"))
            }
        }
        "disjoint" => {
            let (Some(a), Some(b)) = (
                kvs.get("a").and_then(|v| parse_range(v)),
                kvs.get("b").and_then(|v| parse_range(v)),
            ) else {
                return (ObligationStatus::Failed, "expected `a=[s..e],b=[s..e]`".to_owned());
            };
            if a.1 < a.0 || b.1 < b.0 {
                return (ObligationStatus::Failed, "inverted byte range".to_owned());
            }
            if a.0 == a.1 || b.0 == b.1 || a.1 <= b.0 || b.1 <= a.0 {
                (ObligationStatus::Proven, format!("ranges [{}..{}) and [{}..{}) are disjoint", a.0, a.1, b.0, b.1))
            } else {
                (ObligationStatus::Failed, format!("ranges [{}..{}) and [{}..{}) overlap", a.0, a.1, b.0, b.1))
            }
        }
        "bitfield" => {
            let (Some(shift), Some(width), Some(bits)) = (
                kvs.get("shift").and_then(|v| v.parse::<u32>().ok()),
                kvs.get("width").and_then(|v| v.parse::<u32>().ok()),
                kvs.get("bits").and_then(|v| v.parse::<u32>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `shift=S,width=W,bits=B`".to_owned());
            };
            if width >= 1 && bits <= 64 && width <= bits && shift.checked_add(width).is_some_and(|end| end <= bits) {
                (ObligationStatus::Proven, format!("bitfield [{shift}..{}) fits in {bits}-bit word", shift + width))
            } else {
                (ObligationStatus::Failed, format!("bitfield shift={shift} width={width} overflows {bits}-bit word"))
            }
        }
        "exact_layout" => {
            let (Some(size), Some(align)) = (
                kvs.get("size").and_then(|v| v.parse::<u64>().ok()),
                kvs.get("align").and_then(|v| v.parse::<u64>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `size=S,align=A`".to_owned());
            };
            if align > 0 && align.is_power_of_two() && size % align == 0 {
                (ObligationStatus::Proven, format!("size {size} is aligned to {align}"))
            } else {
                (ObligationStatus::Failed, format!("size {size} is invalid for alignment {align}"))
            }
        }
        "dma_handoff" => {
            let from = kvs.get("from").map(String::as_str).unwrap_or("");
            let to = kvs.get("to").map(String::as_str).unwrap_or("");
            let valid = matches!(
                (from, to),
                ("IDLE", "CPU_OWNED")
                    | ("CPU_OWNED", "DEVICE_SUBMITTED")
                    | ("CPU_OWNED", "RECLAIMED")
                    | ("DEVICE_SUBMITTED", "DEVICE_COMPLETE")
                    | ("DEVICE_SUBMITTED", "DEVICE_CANCELLED")
                    | ("DEVICE_COMPLETE", "RECLAIMED")
                    | ("DEVICE_CANCELLED", "RECLAIMED")
                    | ("RECLAIMED", "CPU_OWNED")
            );
            if valid {
                (ObligationStatus::Proven, format!("legal DMA transition {from} -> {to}"))
            } else {
                (ObligationStatus::Failed, format!("illegal DMA transition {from} -> {to}"))
            }
        }
        "union_tag" => {
            let (Some(tags), Some(covered)) = (
                kvs.get("tags").and_then(|v| v.parse::<u64>().ok()),
                kvs.get("covered").and_then(|v| v.parse::<u64>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `tags=N,covered=M`".to_owned());
            };
            if tags >= 1 && covered == tags {
                (ObligationStatus::Proven, format!("all {tags} union tags covered"))
            } else {
                (ObligationStatus::Failed, format!("union tags covered {covered}/{tags}"))
            }
        }
        "init" | "provenance" | "pinning" | "allocator_id" | "volatile" | "inline_asm" | "ffi_boundary" => {
            if witness.trim().is_empty() {
                (ObligationStatus::Unproven, "runtime-checked obligation requires a witness".to_owned())
            } else if witnesses.contains(witness) {
                (ObligationStatus::RuntimeChecked, format!("backed by witness `{witness}`"))
            } else {
                (ObligationStatus::Unproven, format!("declared witness `{witness}` not found in target"))
            }
        }
        other => (ObligationStatus::Failed, format!("unknown obligation kind `{other}`")),
    }
}

/// Renders a human-readable `slime verify` report.
pub fn format_trust_verify_human(report: &WorkspaceTrustReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Slime Trust Verification (schema v{}, forbid_trusted={}, trusted_packages={})",
        report.schema_version, report.workspace_forbid_trusted, report.total_trusted_packages
    );
    let _ = writeln!(
        out,
        "Counts: extern_c={} raw_ptrs={} trusted_attrs={} obligations={} (proven={}, runtime_checked={}, unproven={}, failed={})",
        report.total_extern_c,
        report.total_raw_ptrs,
        report.total_trusted_attrs,
        report.total_obligations,
        report.proven_count,
        report.runtime_checked_count,
        report.unproven_count,
        report.failed_count
    );
    for pkg in &report.packages {
        let _ = writeln!(
            out,
            "  package {} (trusted={}, extern_c={}, raw_ptrs={}, trusted_attrs={}, obligations={})",
            pkg.name,
            pkg.trusted,
            pkg.extern_c_count,
            pkg.raw_ptr_count,
            pkg.trusted_attr_count,
            pkg.obligations.len()
        );
        for ob in &pkg.obligations {
            let _ = writeln!(
                out,
                "    [{}] {} ({}:{}) {}: {}",
                ob.status.as_str(),
                ob.id,
                ob.file,
                ob.line,
                ob.kind,
                ob.detail
            );
        }
    }
    for v in &report.violations {
        let _ = writeln!(out, "violation: {v}");
    }
    out
}

/// Renders a deterministic RFC 8259 JSON `slime verify --json` report.
pub fn format_trust_verify_json(report: &WorkspaceTrustReport) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"schema_version\": {},", report.schema_version);
    let _ = writeln!(
        out,
        "  \"workspace_forbid_trusted\": {},",
        report.workspace_forbid_trusted
    );
    match report.workspace_max_trusted {
        Some(n) => {
            let _ = writeln!(out, "  \"workspace_max_trusted\": {n},");
        }
        None => out.push_str("  \"workspace_max_trusted\": null,\n"),
    }
    let _ = writeln!(
        out,
        "  \"total_trusted_packages\": {},",
        report.total_trusted_packages
    );
    let _ = writeln!(out, "  \"total_extern_c\": {},", report.total_extern_c);
    let _ = writeln!(out, "  \"total_raw_ptrs\": {},", report.total_raw_ptrs);
    let _ = writeln!(
        out,
        "  \"total_trusted_attrs\": {},",
        report.total_trusted_attrs
    );
    let _ = writeln!(
        out,
        "  \"total_obligations\": {},",
        report.total_obligations
    );
    let _ = writeln!(out, "  \"proven_count\": {},", report.proven_count);
    let _ = writeln!(
        out,
        "  \"runtime_checked_count\": {},",
        report.runtime_checked_count
    );
    let _ = writeln!(out, "  \"unproven_count\": {},", report.unproven_count);
    let _ = writeln!(out, "  \"failed_count\": {},", report.failed_count);
    out.push_str("  \"violations\": [");
    for (i, v) in report.violations.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{}\"", json_escape(v));
    }
    out.push_str("],\n  \"packages\": [");
    for (pi, pkg) in report.packages.iter().enumerate() {
        if pi > 0 {
            out.push(',');
        }
        out.push_str("\n    {\n");
        let _ = writeln!(out, "      \"name\": \"{}\",", json_escape(&pkg.name));
        let _ = writeln!(out, "      \"trusted\": {},", pkg.trusted);
        let _ = writeln!(out, "      \"extern_c_count\": {},", pkg.extern_c_count);
        let _ = writeln!(out, "      \"raw_ptr_count\": {},", pkg.raw_ptr_count);
        let _ = writeln!(
            out,
            "      \"trusted_attr_count\": {},",
            pkg.trusted_attr_count
        );
        let _ = writeln!(
            out,
            "      \"native_input_count\": {},",
            pkg.native_input_count
        );
        out.push_str("      \"links\": [");
        for (li, l) in pkg.links.iter().enumerate() {
            if li > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "\"{}\"", json_escape(l));
        }
        out.push_str("],\n");
        let _ = writeln!(out, "      \"proven_count\": {},", pkg.proven_count);
        let _ = writeln!(
            out,
            "      \"runtime_checked_count\": {},",
            pkg.runtime_checked_count
        );
        let _ = writeln!(out, "      \"unproven_count\": {},", pkg.unproven_count);
        let _ = writeln!(out, "      \"failed_count\": {},", pkg.failed_count);
        out.push_str("      \"obligations\": [");
        for (oi, ob) in pkg.obligations.iter().enumerate() {
            if oi > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "\n        {{\"id\": \"{}\", \"file\": \"{}\", \"line\": {}, \"kind\": \"{}\", \"expr\": \"{}\", \"witness\": \"{}\", \"status\": \"{}\", \"detail\": \"{}\"}}",
                json_escape(&ob.id),
                json_escape(&ob.file),
                ob.line,
                json_escape(&ob.kind),
                json_escape(&ob.expr),
                json_escape(&ob.witness),
                ob.status.as_str(),
                json_escape(&ob.detail)
            );
        }
        if !pkg.obligations.is_empty() {
            out.push_str("\n      ");
        }
        out.push_str("]\n    }");
    }
    if !report.packages.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("]\n}\n");
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
