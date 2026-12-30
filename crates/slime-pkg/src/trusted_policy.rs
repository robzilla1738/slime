//! Workspace trust-boundary counting, `[workspace] forbid_trusted` / `max_trusted`
//! policy enforcement, and machine-checkable `@slime-obligation(...)` verification.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::FileId;
use slime_syntax::ast::{
    Block, ElseBranch, Expr, ExprKind, FnItem, FormatPart, GenericArg, GenericParam, Item,
    ItemKind, StmtKind, TypeExpr, TypeKind, WherePredicate,
};
use slime_syntax::{parse_with_edition, Edition};

use crate::{resolve_package_graph, verify_package_permissions, Manifest, TargetKind};

/// Schema version for `slime verify --json` reports.
pub const TRUST_VERIFY_SCHEMA_VERSION: u32 = 1;

/// Machine-checkable verification status of one trusted-primitive obligation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationStatus {
    /// Verified against an actual source assertion (e.g. matching `_Static_assert`).
    Proven,
    /// Valid standalone obligation clause not yet AST-bound to a code assertion.
    DeclaredValid,
    /// Backed by a valid runtime precondition and a real definition witness in target.
    RuntimeChecked,
    /// Missing witness or witness not found in the verified target.
    Unproven,
    /// Contradictory, malformed, duplicate-key, or violated obligation clause.
    Failed,
}

impl ObligationStatus {
    /// Canonical lowercase label used in human and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::DeclaredValid => "declared_valid",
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
    /// Obligations matched against a real source assertion.
    pub proven_count: usize,
    /// Valid standalone declared obligation clauses.
    pub declared_valid_count: usize,
    /// Obligations backed by valid target definition witnesses.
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
    /// Total obligations matched against a real source assertion.
    pub proven_count: usize,
    /// Total valid standalone declared obligation clauses.
    pub declared_valid_count: usize,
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
/// package directory, `slime.toml`, or workspace root (virtual or non-virtual).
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

        // Verify both root package (when non-virtual) and every declared workspace member.
        let mut raw_roots: Vec<PathBuf> = Vec::new();
        if manifest.package.is_some() {
            raw_roots.push(root_dir.to_path_buf());
        }
        for member in &manifest.workspace_members {
            raw_roots.push(root_dir.join(member));
        }
        let mut seen_roots: BTreeSet<PathBuf> = BTreeSet::new();
        let mut roots: Vec<PathBuf> = Vec::new();
        for r in raw_roots {
            let key = fs::canonicalize(&r).unwrap_or_else(|_| r.clone());
            if seen_roots.insert(key) {
                roots.push(r);
            }
        }

        let root_canon = fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
        let child_member_dirs: Vec<PathBuf> = manifest
            .workspace_members
            .iter()
            .map(|m| {
                let p = root_dir.join(m);
                fs::canonicalize(&p).unwrap_or(p)
            })
            .filter(|m| m != &root_canon)
            .collect();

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
                let rp_canon = fs::canonicalize(&rp.root).unwrap_or_else(|_| rp.root.clone());
                let in_child_member = |p: &Path| {
                    rp_canon == root_canon
                        && !child_member_dirs.is_empty()
                        && {
                            let pc = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                            child_member_dirs.iter().any(|m| pc.starts_with(m))
                        }
                };
                let declared_trusted = rp.manifest.package.as_ref().is_some_and(|m| m.trusted);
                let links = rp
                    .manifest
                    .package
                    .as_ref()
                    .map(|m| m.links.clone())
                    .unwrap_or_default();
                let mut witnesses = BTreeSet::new();
                let mut static_sizes = BTreeSet::new();
                let mut raw_obs = Vec::new();
                let mut extern_c = 0usize;
                let mut raw_ptrs = 0usize;
                let mut trusted_attrs = 0usize;
                let mut native_input_count = 0usize;

                for (file_path, src) in rp.source_snapshot() {
                    if in_child_member(file_path) {
                        continue;
                    }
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
                    if in_child_member(&full) {
                        continue;
                    }
                    native_input_count += 1;
                    if let Ok(text) = fs::read_to_string(&full) {
                        collect_c_witnesses(&text, &mut witnesses);
                        collect_static_assert_sizes(&text, &mut static_sizes);
                        parse_obligation_comments(&text, &rp.name, rel, &mut raw_obs);
                    }
                }
                let obligations = check_obligations(raw_obs, &witnesses, &static_sizes);
                let summary = build_pkg_summary(
                    rp.name.clone(),
                    declared_trusted,
                    extern_c,
                    raw_ptrs,
                    trusted_attrs,
                    native_input_count,
                    links,
                    obligations,
                );
                if summary.trusted_attr_count > 0 && !declared_trusted {
                    push_violation(format!(
                        "[E0221] package `{}` uses `@!trusted` without `trusted = true` in slime.toml",
                        summary.name
                    ));
                }
                if (summary.extern_c_count > 0 || summary.raw_ptr_count > 0) && !declared_trusted {
                    push_violation(format!(
                        "[E0221] package `{}` introduces `extern \"c\"` or raw pointers without `trusted = true`",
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
        let ext = abs.extension().and_then(|e| e.to_str()).unwrap_or("");
        let mut witnesses = BTreeSet::new();
        let mut static_sizes = BTreeSet::new();
        let mut raw_obs = Vec::new();
        let mut extern_c = 0usize;
        let mut raw_ptrs = 0usize;
        let mut trusted_attrs = 0usize;
        let is_c = matches!(ext, "c" | "h" | "cc" | "cpp" | "hpp");
        if is_c {
            collect_c_witnesses(&text, &mut witnesses);
            collect_static_assert_sizes(&text, &mut static_sizes);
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
        let obligations = check_obligations(raw_obs, &witnesses, &static_sizes);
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
    let mut declared_valid_count = 0usize;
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
        declared_valid_count += pkg.declared_valid_count;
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
        declared_valid_count,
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
    let mut declared_valid_count = 0usize;
    let mut runtime_checked_count = 0usize;
    let mut unproven_count = 0usize;
    let mut failed_count = 0usize;
    for ob in &obligations {
        match ob.status {
            ObligationStatus::Proven => proven_count += 1,
            ObligationStatus::DeclaredValid => declared_valid_count += 1,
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
        declared_valid_count,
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

fn scan_generic_arg(arg: &GenericArg, stats: &mut SourceStats) {
    match arg {
        GenericArg::Type(t) => scan_type(t, stats),
        GenericArg::Const(e) => scan_expr(e, stats),
    }
}

fn scan_generic_params(params: &[GenericParam], stats: &mut SourceStats) {
    for gp in params {
        match gp {
            GenericParam::Type { bounds, default, .. } => {
                bounds.iter().for_each(|b| scan_type(b, stats));
                if let Some(d) = default {
                    scan_type(d, stats);
                }
            }
            GenericParam::Const { ty, default, .. } => {
                scan_type(ty, stats);
                if let Some(d) = default {
                    scan_expr(d, stats);
                }
            }
        }
    }
}

fn scan_where_preds(preds: &[WherePredicate], stats: &mut SourceStats) {
    for wp in preds {
        match wp {
            WherePredicate::TypeBound { ty, bounds, .. } => {
                scan_type(ty, stats);
                bounds.iter().for_each(|b| scan_type(b, stats));
            }
            WherePredicate::Refinement { expr, .. } => scan_expr(expr, stats),
        }
    }
}

fn scan_type(ty: &TypeExpr, stats: &mut SourceStats) {
    match &ty.kind {
        TypeKind::Path(path) => {
            for seg in &path.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    stats.raw_ptrs += 1;
                }
                for g in &seg.generics {
                    scan_generic_arg(g, stats);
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
        TypeKind::Refined { base, predicate } => {
            scan_type(base, stats);
            scan_expr(predicate, stats);
        }
        TypeKind::Attributed { inner, .. } => scan_type(inner, stats),
        TypeKind::Infer | TypeKind::Error => {}
    }
}

fn scan_fn_item(f: &FnItem, stats: &mut SourceStats) {
    scan_generic_params(&f.generics, stats);
    for p in &f.params {
        if let Some(ty) = &p.ty {
            scan_type(ty, stats);
        }
        if let Some(r) = &p.refinement {
            scan_expr(r, stats);
        }
        if let Some(d) = &p.default {
            scan_expr(d, stats);
        }
    }
    if let Some(ret) = &f.ret {
        scan_type(ret, stats);
    }
    if let Some(wc) = &f.where_clause {
        scan_where_preds(&wc.predicates, stats);
    }
    if let Some(body) = &f.body {
        scan_block(body, stats);
    }
}

fn scan_item(item: &Item, stats: &mut SourceStats) {
    match &item.kind {
        ItemKind::Mod(m) => {
            if let Some(body) = &m.body {
                body.iter().for_each(|sub| scan_item(sub, stats));
            }
        }
        ItemKind::Use(_) | ItemKind::Error(_) => {}
        ItemKind::Fn(f) => scan_fn_item(f, stats),
        ItemKind::Struct(s) => {
            scan_generic_params(&s.generics, stats);
            if let Some(wc) = &s.where_clause {
                scan_where_preds(&wc.predicates, stats);
            }
            match &s.body {
                slime_syntax::ast::StructBody::Named(fields) => {
                    for f in fields {
                        scan_type(&f.ty, stats);
                        if let Some(d) = &f.default {
                            scan_expr(d, stats);
                        }
                    }
                }
                slime_syntax::ast::StructBody::Tuple(fields) => {
                    fields.iter().for_each(|f| scan_type(&f.ty, stats));
                }
                slime_syntax::ast::StructBody::Unit => {}
            }
        }
        ItemKind::Enum(e) => {
            scan_generic_params(&e.generics, stats);
            if let Some(wc) = &e.where_clause {
                scan_where_preds(&wc.predicates, stats);
            }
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
        ItemKind::Trait(tr) => {
            scan_generic_params(&tr.generics, stats);
            tr.items.iter().for_each(|sub| scan_item(sub, stats));
        }
        ItemKind::Impl(im) => {
            scan_generic_params(&im.generics, stats);
            if let Some(tr) = &im.trait_ref {
                scan_type(tr, stats);
            }
            scan_type(&im.target, stats);
            if let Some(wc) = &im.where_clause {
                scan_where_preds(&wc.predicates, stats);
            }
            im.items.iter().for_each(|sub| scan_item(sub, stats));
        }
        ItemKind::Capability(cap) => {
            cap.items.iter().for_each(|sub| scan_item(sub, stats));
        }
        ItemKind::TypeAlias(t) => {
            scan_generic_params(&t.generics, stats);
            if let Some(ty) = &t.ty {
                scan_type(ty, stats);
            }
        }
        ItemKind::Const(c) => {
            scan_type(&c.ty, stats);
            if let Some(v) = &c.value {
                scan_expr(v, stats);
            }
        }
        ItemKind::Extern(ext) => {
            stats.extern_c += ext.items.len();
            ext.items.iter().for_each(|sub| scan_item(sub, stats));
        }
        ItemKind::Test(t) => {
            for p in &t.params {
                scan_type(&p.ty, stats);
            }
            scan_block(&t.body, stats);
        }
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
            StmtKind::WorkgroupVar { ty, .. } => scan_type(ty, stats),
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => scan_expr(body, stats),
            StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        scan_expr(tail, stats);
    }
}

fn scan_expr(expr: &Expr, stats: &mut SourceStats) {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Continue { .. } | ExprKind::Error => {}
        ExprKind::Path(p) => {
            for seg in &p.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    stats.raw_ptrs += 1;
                }
                seg.generics.iter().for_each(|g| scan_generic_arg(g, stats));
            }
        }
        ExprKind::EnumShorthand { args, .. } => {
            if let Some(a) = args {
                a.iter().for_each(|arg| scan_expr(&arg.value, stats));
            }
        }
        ExprKind::Tuple(elems) | ExprKind::Array(elems) => {
            elems.iter().for_each(|e| scan_expr(e, stats));
        }
        ExprKind::ArrayRepeat { value, count } => {
            scan_expr(value, stats);
            scan_expr(count, stats);
        }
        ExprKind::MapLit(entries) => {
            for entry in entries {
                scan_expr(&entry.key, stats);
                scan_expr(&entry.value, stats);
            }
        }
        ExprKind::StructLit { path, fields, rest } => {
            for seg in &path.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    stats.raw_ptrs += 1;
                }
                seg.generics.iter().for_each(|g| scan_generic_arg(g, stats));
            }
            for f in fields {
                if let Some(v) = &f.value {
                    scan_expr(v, stats);
                }
            }
            if let Some(r) = rest {
                scan_expr(r, stats);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::Yield { value: inner } => scan_expr(inner, stats),
        ExprKind::Binary { lhs, rhs, .. } => {
            scan_expr(lhs, stats);
            scan_expr(rhs, stats);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr(s, stats);
            }
            if let Some(e) = end {
                scan_expr(e, stats);
            }
        }
        ExprKind::MethodCall { base, turbofish, args, .. } => {
            scan_expr(base, stats);
            turbofish.iter().for_each(|g| scan_generic_arg(g, stats));
            args.iter().for_each(|a| scan_expr(&a.value, stats));
        }
        ExprKind::TypeApply { expr: base, args } => {
            scan_expr(base, stats);
            args.iter().for_each(|g| scan_generic_arg(g, stats));
        }
        ExprKind::Call { callee, turbofish, args } => {
            scan_expr(callee, stats);
            turbofish.iter().for_each(|g| scan_generic_arg(g, stats));
            args.iter().for_each(|a| scan_expr(&a.value, stats));
        }
        ExprKind::Index { base, index } => {
            scan_expr(base, stats);
            scan_expr(index, stats);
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
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                scan_expr(v, stats);
            }
        }
        ExprKind::Assert { cond, message } => {
            scan_expr(cond, stats);
            if let Some(m) = message {
                scan_expr(m, stats);
            }
        }
        ExprKind::Closure { params, ret, body } => {
            for p in params {
                if let Some(ty) = &p.ty {
                    scan_type(ty, stats);
                }
            }
            if let Some(r) = ret {
                scan_type(r, stats);
            }
            scan_expr(body, stats);
        }
        ExprKind::Provide { providers, body } => {
            providers.iter().for_each(|p| scan_expr(p, stats));
            scan_block(body, stats);
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr { expr: inner, .. } = part {
                    scan_expr(inner, stats);
                }
            }
        }
        ExprKind::ComptimeFor { target, body, .. } => {
            scan_type(target, stats);
            scan_block(body, stats);
        }
        ExprKind::When {
            then_branch,
            else_branch,
            ..
        } => {
            scan_block(then_branch, stats);
            if let Some(other) = else_branch {
                scan_expr(other, stats);
            }
        }
    }
}

/// Strips `//` and `/* ... */` comments (supporting nesting when `nested` is true)
/// while preserving string literals and newlines.
fn strip_comments(src: &str, nested: bool) -> String {
    let mut out = String::with_capacity(src.len());
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_line = false;
    let mut in_str = false;
    let mut in_chr = false;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if in_line {
            if c == '\n' {
                in_line = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if nested && c == '/' && next == Some('*') {
                block_depth += 1;
                i += 2;
                continue;
            }
            if c == '*' && next == Some('/') {
                block_depth -= 1;
                i += 2;
                continue;
            }
            if c == '\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_str {
            out.push(c);
            if c == '\\' && next.is_some() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if in_chr {
            out.push(c);
            if c == '\\' && next.is_some() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '\'' {
                in_chr = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && next == Some('/') {
            in_line = true;
            i += 2;
            continue;
        }
        if c == '/' && next == Some('*') {
            block_depth = 1;
            i += 2;
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == '\'' {
            in_chr = true;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn collect_slime_witnesses(src: &str, out: &mut BTreeSet<String>) {
    let clean = strip_comments(src, true);
    for line in clean.lines() {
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

/// Collects only C function definitions (signature followed by `{`, never prototypes `;` or calls).
fn collect_c_witnesses(src: &str, out: &mut BTreeSet<String>) {
    let clean = strip_comments(src, false);
    let chars: Vec<char> = clean.chars().collect();
    let mut brace_depth = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '{' => {
                if brace_depth == 0 {
                    // Inspect text immediately preceding `{` back to previous `;` or `}` or start.
                    let mut start = i;
                    while start > 0 && chars[start - 1] != ';' && chars[start - 1] != '}' {
                        start -= 1;
                    }
                    let header: String = chars[start..i].iter().collect();
                    let header = header.trim();
                    if let Some(close_idx) = header.rfind(')') {
                        let tail = header[close_idx + 1..].trim();
                        let is_def_tail = tail.is_empty() || tail.starts_with("const") || tail.starts_with("noexcept");
                        if is_def_tail && !header.starts_with('#') {
                            let mut depth = 0usize;
                            let mut open_idx = None;
                            for (pos, ch) in header[..=close_idx].char_indices().rev() {
                                if ch == ')' {
                                    depth += 1;
                                } else if ch == '(' {
                                    depth -= 1;
                                    if depth == 0 {
                                        open_idx = Some(pos);
                                        break;
                                    }
                                }
                            }
                            if let Some(op) = open_idx {
                                let before = header[..op].trim();
                                if let Some(name) = before
                                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                                    .next_back()
                                {
                                    if !name.is_empty()
                                        && !matches!(name, "if" | "for" | "while" | "switch" | "return" | "sizeof" | "struct" | "enum" | "union")
                                    {
                                        out.insert(name.to_owned());
                                    }
                                }
                            }
                        }
                    }
                }
                brace_depth += 1;
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
}

/// Extracts exact `sizeof(...) == N` values asserted by `_Static_assert` / `static_assert`.
fn collect_static_assert_sizes(src: &str, out: &mut BTreeSet<u64>) {
    let clean = strip_comments(src, false);
    for needle in ["_Static_assert(", "static_assert("] {
        let mut rest = clean.as_str();
        while let Some(pos) = rest.find(needle) {
            let after = &rest[pos + needle.len()..];
            let mut depth = 1usize;
            let mut end = None;
            let bytes = after.as_bytes();
            let mut j = 0usize;
            while j < bytes.len() {
                match bytes[j] {
                    b'"' | b'\'' => {
                        let q = bytes[j];
                        j += 1;
                        while j < bytes.len() {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                j += 2;
                                continue;
                            }
                            if bytes[j] == q {
                                j += 1;
                                break;
                            }
                            j += 1;
                        }
                        continue;
                    }
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if let Some(end_idx) = end {
                let expr = &after[..end_idx];
                if let Some(eq) = expr.find("==") {
                    if expr[..eq].contains("sizeof(") {
                        let rhs = expr[eq + 2..].split(',').next().unwrap_or("").trim();
                        let digits: String = rhs.chars().take_while(|c| c.is_ascii_digit()).collect();
                        if let Ok(n) = digits.parse::<u64>() {
                            out.insert(n);
                        }
                    }
                }
                rest = &after[end_idx + 1..];
            } else {
                break;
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

/// Extracts `@slime-obligation(...)` annotations from full-line and trailing inline
/// comments (`// ...` and `/* ... */`) while ignoring string literals.
fn parse_obligation_comments(src: &str, pkg: &str, file: &str, out: &mut Vec<RawObligation>) {
    const MARKER: &str = "@slime-obligation(";
    let mut in_block = false;
    for (idx, line) in src.lines().enumerate() {
        let mut comment_spans: Vec<&str> = Vec::new();
        let bytes = line.as_bytes();
        let mut i = 0usize;
        let mut in_str = false;
        while i < bytes.len() {
            if in_block {
                let start = i;
                if let Some(rel) = line[i..].find("*/") {
                    comment_spans.push(&line[start..i + rel]);
                    i += rel + 2;
                    in_block = false;
                } else {
                    comment_spans.push(&line[start..]);
                    break;
                }
                continue;
            }
            let b = bytes[i];
            if in_str {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    in_str = false;
                }
                i += 1;
                continue;
            }
            if b == b'"' {
                in_str = true;
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                comment_spans.push(&line[i + 2..]);
                break;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                i += 2;
                in_block = true;
                continue;
            }
            i += 1;
        }

        for chunk in comment_spans {
            let mut rest = chunk;
            while let Some(pos) = rest.find(MARKER) {
                let after = &rest[pos + MARKER.len()..];
                let Some(end) = find_closing_paren(after) else {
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
                    break;
                };
                let body = &after[..end];
                match parse_kv_pairs(body) {
                    Ok(kvs) => {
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
                    Err(err) => out.push(RawObligation {
                        package: pkg.to_owned(),
                        file: file.to_owned(),
                        line: idx + 1,
                        id: format!("line_{}", idx + 1),
                        kind: "unknown".to_owned(),
                        expr: String::new(),
                        witness: String::new(),
                        parse_error: Some(err),
                    }),
                }
                rest = &after[end + 1..];
            }
        }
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

fn parse_kv_pairs(body: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut chars = body.chars().peekable();
    loop {
        while chars
            .peek()
            .is_some_and(|c| c.is_whitespace() || *c == ',')
        {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                key.push(c);
                chars.next();
            } else {
                break;
            }
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if key.is_empty() || chars.next() != Some('=') {
            return Err(format!("malformed `@slime-obligation` key near `{key}`"));
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let val = if chars.peek() == Some(&'"') {
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let Some(esc) = chars.next() else {
                        return Err(format!("unterminated escape in `@slime-obligation` key `{key}`"));
                    };
                    s.push(esc);
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    s.push(c);
                }
            }
            if !closed {
                return Err(format!("unterminated quote in `@slime-obligation` key `{key}`"));
            }
            s
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                s.push(c);
                chars.next();
            }
            s.trim().to_owned()
        };
        if out.insert(key.clone(), val).is_some() {
            return Err(format!("duplicate key `{key}` in `@slime-obligation`"));
        }
    }
    Ok(out)
}

fn check_obligations(
    raws: Vec<RawObligation>,
    witnesses: &BTreeSet<String>,
    static_sizes: &BTreeSet<u64>,
) -> Vec<TrustObligation> {
    raws.into_iter()
        .map(|r| {
            let (status, detail) = if let Some(err) = r.parse_error {
                (ObligationStatus::Failed, err)
            } else {
                evaluate_obligation(&r.kind, &r.expr, &r.witness, witnesses, static_sizes)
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

fn parse_expr_kvs(expr: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for part in expr.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some((k, v)) = p.split_once('=') else {
            return Err(format!("expected `key=value` in `{p}`"));
        };
        let key = k.trim().to_owned();
        if map.insert(key.clone(), v.trim().to_owned()).is_some() {
            return Err(format!("duplicate key `{key}` in obligation expr"));
        }
    }
    Ok(map)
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
    static_sizes: &BTreeSet<u64>,
) -> (ObligationStatus, String) {
    if expr.trim().is_empty() {
        return (ObligationStatus::Failed, "empty obligation expression".to_owned());
    }
    match kind {
        "alignment" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed alignment expr `{expr}`"));
            };
            let Some(a) = kvs.get("align").and_then(|v| v.parse::<u64>().ok()) else {
                return (ObligationStatus::Failed, "expected `align=<u64>`".to_owned());
            };
            if a > 0 && a.is_power_of_two() {
                (ObligationStatus::DeclaredValid, format!("declared alignment {a} is a valid power of two (not AST-bound)"))
            } else {
                (ObligationStatus::Failed, format!("alignment {a} is not a non-zero power of two"))
            }
        }
        "atomic_ordering" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed atomic_ordering expr `{expr}`"));
            };
            let op = kvs.get("op").map(String::as_str).unwrap_or("");
            let order = kvs.get("order").map(String::as_str).unwrap_or("");
            let failure = kvs.get("failure").map(String::as_str);
            let ok = match op {
                "load" => order_valid_load(order),
                "store" => order_valid_store(order),
                "rmw" | "fence" => order_rank(order).is_some(),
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
                (ObligationStatus::DeclaredValid, format!("declared C11 memory order valid for `{op}` (not AST-bound)"))
            } else {
                (ObligationStatus::Failed, format!("invalid C11 memory ordering `{expr}`"))
            }
        }
        "disjoint" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed disjoint expr `{expr}`"));
            };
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
                (ObligationStatus::DeclaredValid, format!("declared ranges [{}..{}) and [{}..{}) are disjoint (not AST-bound)", a.0, a.1, b.0, b.1))
            } else {
                (ObligationStatus::Failed, format!("ranges [{}..{}) and [{}..{}) overlap", a.0, a.1, b.0, b.1))
            }
        }
        "bitfield" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed bitfield expr `{expr}`"));
            };
            let (Some(shift), Some(width), Some(bits)) = (
                kvs.get("shift").and_then(|v| v.parse::<u32>().ok()),
                kvs.get("width").and_then(|v| v.parse::<u32>().ok()),
                kvs.get("bits").and_then(|v| v.parse::<u32>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `shift=S,width=W,bits=B`".to_owned());
            };
            if width >= 1 && bits <= 64 && width <= bits && shift.checked_add(width).is_some_and(|end| end <= bits) {
                (ObligationStatus::DeclaredValid, format!("declared bitfield [{shift}..{}) fits in {bits}-bit word (not AST-bound)", shift + width))
            } else {
                (ObligationStatus::Failed, format!("bitfield shift={shift} width={width} overflows {bits}-bit word"))
            }
        }
        "exact_layout" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed exact_layout expr `{expr}`"));
            };
            let (Some(size), Some(align)) = (
                kvs.get("size").and_then(|v| v.parse::<u64>().ok()),
                kvs.get("align").and_then(|v| v.parse::<u64>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `size=S,align=A`".to_owned());
            };
            if !(align > 0 && align.is_power_of_two() && size % align == 0) {
                (ObligationStatus::Failed, format!("size {size} is invalid for alignment {align}"))
            } else if static_sizes.contains(&size) {
                (ObligationStatus::Proven, format!("size {size} (align {align}) matched `_Static_assert`"))
            } else {
                (ObligationStatus::DeclaredValid, format!("declared size {size} is aligned to {align} (no matching `_Static_assert`)"))
            }
        }
        "dma_handoff" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed dma_handoff expr `{expr}`"));
            };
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
                (ObligationStatus::DeclaredValid, format!("declared DMA transition {from} -> {to} is legal (not AST-bound)"))
            } else {
                (ObligationStatus::Failed, format!("illegal DMA transition {from} -> {to}"))
            }
        }
        "union_tag" => {
            let Ok(kvs) = parse_expr_kvs(expr) else {
                return (ObligationStatus::Failed, format!("malformed union_tag expr `{expr}`"));
            };
            let (Some(tags), Some(covered)) = (
                kvs.get("tags").and_then(|v| v.parse::<u64>().ok()),
                kvs.get("covered").and_then(|v| v.parse::<u64>().ok()),
            ) else {
                return (ObligationStatus::Failed, "expected `tags=N,covered=M`".to_owned());
            };
            if tags >= 1 && covered == tags {
                (ObligationStatus::DeclaredValid, format!("declared {covered}/{tags} union tags covered (not AST-bound)"))
            } else {
                (ObligationStatus::Failed, format!("union tags covered {covered}/{tags}"))
            }
        }
        "init" | "provenance" | "pinning" | "allocator_id" | "volatile" | "inline_asm" | "ffi_boundary" => {
            if witness.trim().is_empty() {
                (ObligationStatus::Unproven, "runtime-checked obligation requires a witness".to_owned())
            } else if witnesses.contains(witness) {
                (ObligationStatus::RuntimeChecked, format!("backed by definition witness `{witness}`"))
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
        "Counts: extern_c={} raw_ptrs={} trusted_attrs={} obligations={} (proven={}, declared_valid={}, runtime_checked={}, unproven={}, failed={})",
        report.total_extern_c,
        report.total_raw_ptrs,
        report.total_trusted_attrs,
        report.total_obligations,
        report.proven_count,
        report.declared_valid_count,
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
        "  \"declared_valid_count\": {},",
        report.declared_valid_count
    );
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
            "      \"declared_valid_count\": {},",
            pkg.declared_valid_count
        );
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
