//! Package Trust Card generation and transitive capability / `trusted` sandbox enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{HirItem, HirModule};
use slime_syntax::ast::{
    Block, ElseBranch, Expr, ExprKind, FormatPart, GenericArg, GenericParam, Item, ItemKind, Stmt,
    StmtKind, TypeExpr, TypeKind, WherePredicate,
};

use crate::{
    compile_package, CompilePkgOptions, CompiledPackage, PackageGraph, ResolvedPackage, TargetKind,
};

/// Summarized security & footprint profile of a Slime package (direct and transitive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustCard {
    /// Canonical package name.
    pub name: String,
    /// Package semantic version.
    pub version: String,
    /// Whether this package declares `[package] trusted = true`.
    pub trusted: bool,
    /// Capabilities declared directly by non-test items in this package.
    pub direct_capabilities: Vec<String>,
    /// Union of capabilities required by this package and its transitive dependencies.
    pub transitive_capabilities: Vec<String>,
    /// Package names in the closure declaring `trusted = true`.
    pub trusted_modules: Vec<String>,
    /// Count of `extern "c"` declarations inside this package.
    pub extern_c_symbols: usize,
    /// Native link libraries declared across this package and its transitive dependencies.
    pub links: Vec<String>,
    /// Count of `test ... (forall ...)` property tests inside this package.
    pub forall_test_count: usize,
    /// Total source bytes across the package entry and loaded submodule `.slime` files.
    pub source_bytes: usize,
    /// Lowered MIR statement count (populated when compiled through MIR).
    pub mir_instructions: Option<usize>,
    /// Optional `[package] license` declaration.
    pub license: Option<String>,
    /// Direct and transitive `[package] host_tools` declarations.
    pub host_tools: Vec<String>,
    /// Number of native source/header/object/archive input files inside this package.
    pub native_input_count: usize,
    /// Digest over sorted native input files inside this package, if any exist.
    pub native_inputs_sha256: Option<String>,
    /// Optional registry owner public key for provenance display.
    pub owner_pubkey: Option<String>,
}

impl TrustCard {
    /// Returns `true` when this package or its transitive closure contains foreign code
    /// (`trusted = true`, `extern "c"`, native `links`, or native input files).
    pub fn is_foreign(&self) -> bool {
        self.trusted
            || self.extern_c_symbols > 0
            || !self.links.is_empty()
            || self.native_input_count > 0
            || !self.trusted_modules.is_empty()
    }

    /// Formats a concise human-readable Trust Card summary.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Package Trust Card: {}@{}", self.name, self.version);
        if self.is_foreign() {
            let _ = writeln!(
                out,
                "  WARNING: UNRESTRICTED FOREIGN CODE — may perform any action outside the Slime capability sandbox"
            );
        }
        if let Some(license) = &self.license {
            let _ = writeln!(out, "  license: {license}");
        }
        if let Some(owner) = &self.owner_pubkey {
            let _ = writeln!(out, "  owner_pubkey: {owner}");
        }
        let _ = writeln!(
            out,
            "  trusted: {} (closure: [{}])",
            self.trusted,
            self.trusted_modules.join(", ")
        );
        let _ = writeln!(
            out,
            "  capabilities (direct): [{}]",
            self.direct_capabilities.join(", ")
        );
        let _ = writeln!(
            out,
            "  capabilities (transitive): [{}]",
            self.transitive_capabilities.join(", ")
        );
        let _ = writeln!(out, "  extern \"c\" symbols: {}", self.extern_c_symbols);
        let _ = writeln!(out, "  links: [{}]", self.links.join(", "));
        if !self.host_tools.is_empty() {
            let _ = writeln!(out, "  host_tools: [{}]", self.host_tools.join(", "));
        }
        if self.native_input_count > 0 {
            let digest = self.native_inputs_sha256.as_deref().unwrap_or("none");
            let _ = writeln!(
                out,
                "  native inputs: {} (sha256: {digest})",
                self.native_input_count
            );
        }
        let _ = writeln!(out, "  forall property tests: {}", self.forall_test_count);
        let _ = writeln!(out, "  source bytes: {}", self.source_bytes);
        if let Some(mir) = self.mir_instructions {
            let _ = writeln!(out, "  mir instructions: {mir}");
        }
        out
    }

    /// Formats a deterministic JSON representation (`schema_version: 1`).
    pub fn to_json(&self) -> String {
        let mir = match self.mir_instructions {
            Some(n) => n.to_string(),
            None => "null".to_owned(),
        };
        let mut extra = String::new();
        if self.is_foreign() {
            extra.push_str(",\"unrestricted_foreign\":true");
        }
        if let Some(license) = &self.license {
            let _ = write!(extra, ",\"license\":\"{}\"", json_escape(license));
        }
        if !self.host_tools.is_empty() {
            let _ = write!(extra, ",\"host_tools\":[{}]", json_list(&self.host_tools));
        }
        if self.native_input_count > 0 {
            let _ = write!(extra, ",\"native_input_count\":{}", self.native_input_count);
            if let Some(digest) = &self.native_inputs_sha256 {
                let _ = write!(
                    extra,
                    ",\"native_inputs_sha256\":\"{}\"",
                    json_escape(digest)
                );
            }
        }
        format!(
            r#"{{"schema_version":1,"name":"{}","version":"{}","trusted":{},"direct_capabilities":[{}],"transitive_capabilities":[{}],"trusted_modules":[{}],"extern_c_symbols":{},"links":[{}],"forall_test_count":{},"source_bytes":{},"mir_instructions":{mir}{extra}}}"#,
            json_escape(&self.name),
            json_escape(&self.version),
            self.trusted,
            json_list(&self.direct_capabilities),
            json_list(&self.transitive_capabilities),
            json_list(&self.trusted_modules),
            self.extern_c_symbols,
            json_list(&self.links),
            self.forall_test_count,
            self.source_bytes,
        )
    }
}

/// Records direct `uses` capabilities, `extern "c"` declarations, and `forall` tests from one
/// module slice into `pkg`, including nested blocks, modules, capabilities, and local items.
pub(crate) fn record_items_stats(pkg: &mut ResolvedPackage, items: &[Item]) {
    for item in items {
        record_item(pkg, item);
    }
}

fn record_fn_caps(pkg: &mut ResolvedPackage, f: &slime_syntax::ast::FnItem) {
    if let Some(needs) = &f.needs {
        let generic_names: BTreeSet<&str> = f
            .generics
            .iter()
            .filter_map(|g| match g {
                slime_syntax::ast::GenericParam::Type { name, .. } => Some(name.name.as_str()),
                slime_syntax::ast::GenericParam::Const { .. } => None,
            })
            .collect();
        for cap in &needs.capabilities {
            let cap_name = cap
                .segments
                .iter()
                .map(|s| s.ident.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if cap.segments.len() == 1 && generic_names.contains(cap_name.as_str()) {
                continue;
            }
            pkg.direct_capabilities.insert(cap_name);
        }
    }
}

fn record_generic_arg(pkg: &mut ResolvedPackage, arg: &GenericArg) {
    match arg {
        GenericArg::Type(t) => record_type(pkg, t),
        GenericArg::Const(e) => record_expr(pkg, e),
    }
}

fn record_generic_params(pkg: &mut ResolvedPackage, params: &[GenericParam]) {
    for gp in params {
        match gp {
            GenericParam::Type { bounds, default, .. } => {
                bounds.iter().for_each(|b| record_type(pkg, b));
                if let Some(d) = default {
                    record_type(pkg, d);
                }
            }
            GenericParam::Const { ty, default, .. } => {
                record_type(pkg, ty);
                if let Some(d) = default {
                    record_expr(pkg, d);
                }
            }
        }
    }
}

fn record_where_preds(pkg: &mut ResolvedPackage, preds: &[WherePredicate]) {
    for wp in preds {
        match wp {
            WherePredicate::TypeBound { ty, bounds, .. } => {
                record_type(pkg, ty);
                bounds.iter().for_each(|b| record_type(pkg, b));
            }
            WherePredicate::Refinement { expr, .. } => record_expr(pkg, expr),
        }
    }
}

fn record_type(pkg: &mut ResolvedPackage, ty: &TypeExpr) {
    match &ty.kind {
        TypeKind::Path(path) => {
            for seg in &path.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    pkg.raw_ptr_uses += 1;
                }
                for g in &seg.generics {
                    record_generic_arg(pkg, g);
                }
            }
        }
        TypeKind::Tuple(elems) => {
            for e in elems {
                record_type(pkg, e);
            }
        }
        TypeKind::Array { elem, .. } | TypeKind::Slice(elem) => record_type(pkg, elem),
        TypeKind::Fn { params, ret, .. } => {
            for p in params {
                record_type(pkg, &p.ty);
            }
            if let Some(r) = ret {
                record_type(pkg, r);
            }
        }
        TypeKind::Refined { base, predicate } => {
            record_type(pkg, base);
            record_expr(pkg, predicate);
        }
        TypeKind::Attributed { inner, .. } => record_type(pkg, inner),
        TypeKind::Infer | TypeKind::Error => {}
    }
}

fn record_item(pkg: &mut ResolvedPackage, item: &Item) {
    match &item.kind {
        ItemKind::Fn(f) => {
            record_fn_caps(pkg, f);
            record_generic_params(pkg, &f.generics);
            for p in &f.params {
                if let Some(ty) = &p.ty {
                    record_type(pkg, ty);
                }
                if let Some(r) = &p.refinement {
                    record_expr(pkg, r);
                }
                if let Some(def) = &p.default {
                    record_expr(pkg, def);
                }
            }
            if let Some(ret) = &f.ret {
                record_type(pkg, ret);
            }
            if let Some(wc) = &f.where_clause {
                record_where_preds(pkg, &wc.predicates);
            }
            if let Some(body) = &f.body {
                record_block(pkg, body);
            }
        }
        ItemKind::Struct(s) => {
            record_generic_params(pkg, &s.generics);
            if let Some(wc) = &s.where_clause {
                record_where_preds(pkg, &wc.predicates);
            }
            match &s.body {
                slime_syntax::ast::StructBody::Named(fields) => {
                    for field in fields {
                        record_type(pkg, &field.ty);
                        if let Some(def) = &field.default {
                            record_expr(pkg, def);
                        }
                    }
                }
                slime_syntax::ast::StructBody::Tuple(fields) => {
                    for field in fields {
                        record_type(pkg, &field.ty);
                    }
                }
                slime_syntax::ast::StructBody::Unit => {}
            }
        }
        ItemKind::Enum(e) => {
            record_generic_params(pkg, &e.generics);
            if let Some(wc) = &e.where_clause {
                record_where_preds(pkg, &wc.predicates);
            }
            for v in &e.variants {
                match &v.kind {
                    slime_syntax::ast::EnumVariantKind::Tuple(fields) => {
                        for f in fields {
                            record_type(pkg, &f.ty);
                        }
                    }
                    slime_syntax::ast::EnumVariantKind::Struct(fields) => {
                        for f in fields {
                            record_type(pkg, &f.ty);
                        }
                    }
                    slime_syntax::ast::EnumVariantKind::Unit => {}
                }
            }
        }
        ItemKind::TypeAlias(t) => {
            record_generic_params(pkg, &t.generics);
            if let Some(ty) = &t.ty {
                record_type(pkg, ty);
            }
        }
        ItemKind::Const(c) => {
            record_type(pkg, &c.ty);
            if let Some(val) = &c.value {
                record_expr(pkg, val);
            }
        }
        ItemKind::Impl(imp) => {
            record_generic_params(pkg, &imp.generics);
            if let Some(tr) = &imp.trait_ref {
                record_type(pkg, tr);
            }
            record_type(pkg, &imp.target);
            if let Some(wc) = &imp.where_clause {
                record_where_preds(pkg, &wc.predicates);
            }
            for sub in &imp.items {
                record_item(pkg, sub);
            }
        }
        ItemKind::Trait(tr) => {
            record_generic_params(pkg, &tr.generics);
            for sub in &tr.items {
                record_item(pkg, sub);
            }
        }
        ItemKind::Capability(cap) => {
            for sub in &cap.items {
                record_item(pkg, sub);
            }
        }
        ItemKind::Mod(m) => {
            if let Some(body) = &m.body {
                for sub in body {
                    record_item(pkg, sub);
                }
            }
        }
        ItemKind::Extern(ext) => {
            pkg.extern_c_symbols += ext.items.len();
            for sub in &ext.items {
                record_item(pkg, sub);
            }
        }
        ItemKind::Test(t) => {
            if !t.params.is_empty() {
                pkg.forall_test_count += 1;
            }
            for p in &t.params {
                record_type(pkg, &p.ty);
            }
            record_block(pkg, &t.body);
        }
        ItemKind::Use(_) | ItemKind::Error(_) => {}
    }
}

fn record_block(pkg: &mut ResolvedPackage, block: &Block) {
    for stmt in &block.stmts {
        record_stmt(pkg, stmt);
    }
    if let Some(tail) = &block.tail {
        record_expr(pkg, tail);
    }
}

fn record_stmt(pkg: &mut ResolvedPackage, stmt: &Stmt) {
    match &stmt.kind {
        StmtKind::Item(item) => record_item(pkg, item),
        StmtKind::Let {
            ty,
            init,
            else_branch,
            ..
        } => {
            if let Some(t) = ty {
                record_type(pkg, t);
            }
            record_expr(pkg, init);
            if let Some(eb) = else_branch {
                record_block(pkg, eb);
            }
        }
        StmtKind::Assign { target, value, .. } => {
            record_expr(pkg, target);
            record_expr(pkg, value);
        }
        StmtKind::WorkgroupVar { ty, .. } => record_type(pkg, ty),
        StmtKind::Expr { expr, .. } => record_expr(pkg, expr),
        StmtKind::Defer { body } | StmtKind::ErrDefer { body } => record_expr(pkg, body),
        StmtKind::Empty => {}
    }
}

fn record_expr(pkg: &mut ResolvedPackage, expr: &Expr) {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Continue { .. } | ExprKind::Error => {}
        ExprKind::Path(p) => {
            for seg in &p.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    pkg.raw_ptr_uses += 1;
                }
                seg.generics.iter().for_each(|g| record_generic_arg(pkg, g));
            }
        }
        ExprKind::EnumShorthand { args, .. } => {
            if let Some(a) = args {
                a.iter().for_each(|arg| record_expr(pkg, &arg.value));
            }
        }
        ExprKind::Tuple(elems) | ExprKind::Array(elems) => {
            elems.iter().for_each(|e| record_expr(pkg, e));
        }
        ExprKind::ArrayRepeat { value, count } => {
            record_expr(pkg, value);
            record_expr(pkg, count);
        }
        ExprKind::MapLit(entries) => {
            for entry in entries {
                record_expr(pkg, &entry.key);
                record_expr(pkg, &entry.value);
            }
        }
        ExprKind::StructLit { path, fields, rest } => {
            for seg in &path.segments {
                if matches!(seg.ident.name.as_str(), "Ptr" | "MutPtr") {
                    pkg.raw_ptr_uses += 1;
                }
                seg.generics.iter().for_each(|g| record_generic_arg(pkg, g));
            }
            for f in fields {
                if let Some(v) = &f.value {
                    record_expr(pkg, v);
                }
            }
            if let Some(r) = rest {
                record_expr(pkg, r);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::Yield { value: inner } => record_expr(pkg, inner),
        ExprKind::Binary { lhs, rhs, .. } => {
            record_expr(pkg, lhs);
            record_expr(pkg, rhs);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                record_expr(pkg, s);
            }
            if let Some(e) = end {
                record_expr(pkg, e);
            }
        }
        ExprKind::MethodCall { base, turbofish, args, .. } => {
            record_expr(pkg, base);
            turbofish.iter().for_each(|g| record_generic_arg(pkg, g));
            args.iter().for_each(|a| record_expr(pkg, &a.value));
        }
        ExprKind::TypeApply { expr: base, args } => {
            record_expr(pkg, base);
            args.iter().for_each(|g| record_generic_arg(pkg, g));
        }
        ExprKind::Call { callee, turbofish, args } => {
            record_expr(pkg, callee);
            turbofish.iter().for_each(|g| record_generic_arg(pkg, g));
            args.iter().for_each(|a| record_expr(pkg, &a.value));
        }
        ExprKind::Index { base, index } => {
            record_expr(pkg, base);
            record_expr(pkg, index);
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => record_block(pkg, b),
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            record_expr(pkg, cond);
            record_block(pkg, then_branch);
            match else_branch {
                Some(ElseBranch::Block(b)) => record_block(pkg, b),
                Some(ElseBranch::If(e)) => record_expr(pkg, e),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            record_expr(pkg, scrutinee);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    record_expr(pkg, g);
                }
                record_expr(pkg, &arm.body);
            }
        }
        ExprKind::For { iter, body, .. } => {
            record_expr(pkg, iter);
            record_block(pkg, body);
        }
        ExprKind::While { cond, body, .. } => {
            record_expr(pkg, cond);
            record_block(pkg, body);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                record_expr(pkg, v);
            }
        }
        ExprKind::Assert { cond, message } => {
            record_expr(pkg, cond);
            if let Some(m) = message {
                record_expr(pkg, m);
            }
        }
        ExprKind::Closure { params, ret, body } => {
            for p in params {
                if let Some(ty) = &p.ty {
                    record_type(pkg, ty);
                }
            }
            if let Some(r) = ret {
                record_type(pkg, r);
            }
            record_expr(pkg, body);
        }
        ExprKind::Provide { providers, body } => {
            providers.iter().for_each(|p| record_expr(pkg, p));
            record_block(pkg, body);
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr { expr: inner, .. } = part {
                    record_expr(pkg, inner);
                }
            }
        }
        ExprKind::ComptimeFor { target, body, .. } => {
            record_type(pkg, target);
            record_block(pkg, body);
        }
        ExprKind::When {
            then_branch,
            else_branch,
            ..
        } => {
            record_block(pkg, then_branch);
            if let Some(other) = else_branch {
                record_expr(pkg, other);
            }
        }
    }
}

/// Enforces passive install, native-input declaration, explicit capability, `host_tools`,
/// `allow_links`, and `trusted` grants on every dependency edge in `graph`.
pub fn verify_package_permissions(graph: &PackageGraph, hir: Option<&HirModule>) -> Vec<Diagnostic> {
    verify_package_permissions_with_files(graph, hir, None)
}

/// Same as [`verify_package_permissions`] but uses exact `FileId -> package` ownership when
/// attributing HIR items (including unmangled `extern "c"` symbols).
pub(crate) fn verify_package_permissions_with_files(
    graph: &PackageGraph,
    hir: Option<&HirModule>,
    package_files: Option<&BTreeMap<String, BTreeSet<FileId>>>,
) -> Vec<Diagnostic> {
    let mut file_owners: BTreeMap<FileId, String> = BTreeMap::new();
    if let Some(files_map) = package_files {
        for (pkg_name, ids) in files_map {
            for id in ids {
                file_owners.insert(*id, pkg_name.clone());
            }
        }
    }

    let mut pkg_direct_caps: BTreeMap<String, BTreeSet<String>> = graph
        .packages
        .iter()
        .map(|(k, p)| (k.clone(), p.direct_capabilities.clone()))
        .collect();
    let mut pkg_extern_counts: BTreeMap<String, usize> = graph
        .packages
        .iter()
        .map(|(k, p)| (k.clone(), p.extern_c_symbols))
        .collect();
    let mut hir_extern_counts: BTreeMap<String, usize> = BTreeMap::new();

    // Fold exact HIR `needs` clauses and `ExternFn` declarations into each owning package.
    if let Some(hir) = hir {
        for item in &hir.items {
            if let HirItem::Fn(def_id) | HirItem::ExternFn(def_id) = item {
                if let Some(f) = hir.fns.get(def_id) {
                    let owner = file_owners
                        .get(&f.span.file)
                        .cloned()
                        .or_else(|| owner_for_symbol(graph, &f.name));
                    if let Some(owner) = owner {
                        if matches!(item, HirItem::ExternFn(_)) {
                            *hir_extern_counts.entry(owner.clone()).or_default() += 1;
                        }
                        let generic_names: BTreeSet<&str> = f
                            .generics
                            .iter()
                            .map(|g| g.name.as_str())
                            .collect();
                        let entry = pkg_direct_caps.entry(owner).or_default();
                        for cap in &f.needs {
                            if !generic_names.contains(cap.as_str()) {
                                entry.insert(cap.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    for (pkg, count) in hir_extern_counts {
        let entry = pkg_extern_counts.entry(pkg).or_default();
        if count > *entry {
            *entry = count;
        }
    }

    let mut transitive_caps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for pkg_name in &graph.topo_order {
        let mut caps = pkg_direct_caps.get(pkg_name).cloned().unwrap_or_default();
        if let Some(pkg) = graph.packages.get(pkg_name) {
            for dep_name in pkg.deps.values() {
                if let Some(dep_caps) = transitive_caps.get(dep_name) {
                    caps.extend(dep_caps.iter().cloned());
                }
            }
        }
        transitive_caps.insert(pkg_name.clone(), caps);
    }

    let mut diagnostics = Vec::new();
    for pkg_name in &graph.topo_order {
        if let Some(pkg) = graph.packages.get(pkg_name) {
            let is_dep = pkg_name != &graph.root_name;
            let dep_path = graph.dependency_path(pkg_name).join(" -> ");
            if is_dep && !pkg.install_actions.is_empty() {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "undeclared install action in dependency `{pkg_name}` ({dep_path}): [{}] (Slime installs are strictly passive)",
                        pkg.install_actions.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help("remove build scripts and install hooks from the package"),
                );
            }
            if is_dep && !pkg.symlinks.is_empty() {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "symlink not permitted in dependency `{pkg_name}` ({dep_path}): [{}]",
                        pkg.symlinks.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help("replace symlinks with regular package-local files"),
                );
            }
            let declared_trusted = pkg
                .manifest
                .package
                .as_ref()
                .is_some_and(|m| m.trusted);
            if is_dep && !pkg.native_inputs.is_empty() && !declared_trusted {
                let files: Vec<&str> = pkg.native_inputs.keys().map(String::as_str).collect();
                diagnostics.push(
                    Diagnostic::error(format!(
                        "undeclared native input in dependency `{pkg_name}` ({dep_path}): [{}] requires `trusted = true`",
                        files.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "audit the foreign inputs, then set `trusted = true` under `[package]` in `{}/slime.toml`",
                        pkg.root.display()
                    )),
                );
            }
            let extern_count = pkg_extern_counts.get(pkg_name).copied().unwrap_or(0);
            if extern_count > 0 && !declared_trusted {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "undeclared foreign code in package `{pkg_name}` ({dep_path}): declares {extern_count} `extern \"c\"` symbol(s) without `trusted = true`"
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "audit the foreign declarations, then set `trusted = true` under `[package]` in `{}/slime.toml`",
                        pkg.root.display()
                    )),
                );
            }
            if pkg.raw_ptr_uses > 0 && !declared_trusted {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "undeclared raw pointer type (`Ptr`/`MutPtr`) in package `{pkg_name}` ({dep_path}): used {} time(s) without `trusted = true`",
                        pkg.raw_ptr_uses
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "audit the pointer operations, then set `trusted = true` under `[package]` in `{}/slime.toml`",
                        pkg.root.display()
                    )),
                );
            }
            if let Some(meta) = &pkg.manifest.package {
                if !meta.links.is_empty() && !meta.trusted {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "native library linking in package `{pkg_name}` ({dep_path}) requires `trusted = true` (links = [{}])",
                            meta.links.join(", ")
                        ))
                        .with_code("E0221")
                        .with_help(format!(
                            "audit the foreign libraries, then set `trusted = true` under `[package]` in `{}/slime.toml`",
                            pkg.root.display()
                        )),
                    );
                }
            }
        }
    }
    for parent_name in &graph.topo_order {
        let Some(parent) = graph.packages.get(parent_name) else {
            continue;
        };
        let declared_deps = parent.manifest.deps_for_target(graph.target);
        for (dep_alias, dep_pkg_name) in &parent.deps {
            let Some(spec) = declared_deps.get(dep_alias) else {
                continue;
            };
            let allowed_caps: BTreeSet<&str> =
                spec.capabilities.iter().map(String::as_str).collect();
            let required = transitive_caps
                .get(dep_pkg_name)
                .cloned()
                .unwrap_or_default();
            let missing: Vec<&str> = required
                .iter()
                .map(String::as_str)
                .filter(|c| !allowed_caps.contains(c))
                .collect();
            if !missing.is_empty() {
                let cap_list = missing
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                let path = graph.dependency_path_via(parent_name, dep_pkg_name, |p| {
                    pkg_direct_caps
                        .get(&p.name)
                        .is_some_and(|cs| missing.iter().any(|m| cs.contains(*m)))
                });
                diagnostics.push(
                    Diagnostic::error(format!(
                        "capability escalation in dependency `{dep_alias}` (`{dep_pkg_name}`, path: {path}): requires [{}], not granted by `{parent_name}`",
                        missing.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "grant explicitly in `{}/slime.toml` under `[dependencies.{dep_alias}]`: capabilities = [{cap_list}]",
                        parent.root.display()
                    )),
                );
            }

            let allowed_tools: BTreeSet<&str> =
                spec.allow_host_tools.iter().map(String::as_str).collect();
            let required_tools = graph.transitive_host_tools(dep_pkg_name);
            let missing_tools: Vec<&str> = required_tools
                .iter()
                .map(String::as_str)
                .filter(|t| !allowed_tools.contains(t))
                .collect();
            if !missing_tools.is_empty() {
                let tool_list = missing_tools
                    .iter()
                    .map(|t| format!("\"{t}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                let path = graph.dependency_path_via(parent_name, dep_pkg_name, |p| {
                    p.manifest.package.as_ref().is_some_and(|m| {
                        missing_tools.iter().any(|t| m.host_tools.iter().any(|x| x == t))
                    })
                });
                diagnostics.push(
                    Diagnostic::error(format!(
                        "host_tools escalation in dependency `{dep_alias}` (`{dep_pkg_name}`, path: {path}): requires [{}], not granted by `{parent_name}`",
                        missing_tools.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "grant explicitly in `{}/slime.toml` under `[dependencies.{dep_alias}]`: allow_host_tools = [{tool_list}]",
                        parent.root.display()
                    )),
                );
            }

            if let Some(allow_links) = &spec.allow_links {
                let allowed_links: BTreeSet<&str> =
                    allow_links.iter().map(String::as_str).collect();
                let required_links = graph.transitive_links(dep_pkg_name);
                let missing_links: Vec<&str> = required_links
                    .iter()
                    .map(String::as_str)
                    .filter(|l| !allowed_links.contains(l))
                    .collect();
                if !missing_links.is_empty() {
                    let link_list = missing_links
                        .iter()
                        .map(|l| format!("\"{l}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let path = graph.dependency_path_via(parent_name, dep_pkg_name, |p| {
                        p.manifest.package.as_ref().is_some_and(|m| {
                            missing_links.iter().any(|l| m.links.iter().any(|x| x == l))
                        })
                    });
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "native link escalation in dependency `{dep_alias}` (`{dep_pkg_name}`, path: {path}): requires [{}], not allowed by `{parent_name}`",
                            missing_links.join(", ")
                        ))
                        .with_code("E0221")
                        .with_help(format!(
                            "allow explicitly in `{}/slime.toml` under `[dependencies.{dep_alias}]`: allow_links = [{link_list}]",
                            parent.root.display()
                        )),
                    );
                }
            }

            let mut trusted_mods = graph.trusted_closure(dep_pkg_name);
            for (mod_name, count) in &pkg_extern_counts {
                if *count > 0 && graph.dependency_path(mod_name).contains(dep_pkg_name) {
                    trusted_mods.insert(mod_name.clone());
                }
            }
            if !trusted_mods.is_empty() && !spec.allow_trusted {
                let list: Vec<&str> = trusted_mods.iter().map(String::as_str).collect();
                let path = graph.dependency_path_via(parent_name, dep_pkg_name, |p| {
                    trusted_mods.contains(&p.name)
                });
                diagnostics.push(
                    Diagnostic::error(format!(
                        "trusted escalation in dependency `{dep_alias}` (`{dep_pkg_name}`, path: {path}): declares foreign/trusted code in [{}], not granted by `{parent_name}` (UNRESTRICTED foreign code may perform any action)",
                        list.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "audit the foreign code, then set `allow_trusted = true` under `[dependencies.{dep_alias}]` in `{}/slime.toml`",
                        parent.root.display()
                    )),
                );
            }
        }
    }
    enforce_enclosing_workspace_trust_policy(graph, &pkg_extern_counts, &mut diagnostics);
    diagnostics
}

fn enforce_enclosing_workspace_trust_policy(
    graph: &PackageGraph,
    pkg_extern_counts: &BTreeMap<String, usize>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(root_pkg) = graph.packages.get(&graph.root_name) else {
        return;
    };
    let mut forbid_trusted = false;
    let mut max_trusted: Option<usize> = None;
    for dir in root_pkg.root.ancestors() {
        let toml = dir.join("slime.toml");
        if !toml.is_file() {
            continue;
        }
        let Ok(manifest) = crate::Manifest::load(&toml) else {
            continue;
        };
        if manifest.workspace_forbid_trusted {
            forbid_trusted = true;
        }
        if let Some(cap) = manifest.workspace_max_trusted {
            max_trusted = Some(max_trusted.map_or(cap, |prev| prev.min(cap)));
        }
        if !manifest.workspace_members.is_empty() && manifest.package.is_none() {
            break;
        }
    }
    if !forbid_trusted && max_trusted.is_none() {
        return;
    }
    let mut trusted_count = 0usize;
    for pkg_name in &graph.topo_order {
        let Some(pkg) = graph.packages.get(pkg_name) else {
            continue;
        };
        let meta = pkg.manifest.package.as_ref();
        let declared_trusted = meta.is_some_and(|m| m.trusted);
        let links_len = meta.map_or(0, |m| m.links.len());
        let extern_count = pkg_extern_counts.get(pkg_name).copied().unwrap_or(0);
        let has_trusted_attr = pkg.source_snapshot().any(|(_, src)| {
            src.lines().any(|l| {
                let t = l.trim();
                t == "@!trusted" || t.starts_with("@!trusted ")
            })
        });
        let has_boundary = declared_trusted
            || extern_count > 0
            || pkg.raw_ptr_uses > 0
            || has_trusted_attr
            || !pkg.native_inputs.is_empty()
            || links_len > 0;
        if !has_boundary {
            continue;
        }
        trusted_count += 1;
        if forbid_trusted {
            diagnostics.push(
                Diagnostic::error(format!(
                    "package `{pkg_name}` violates `[workspace] forbid_trusted = true` (trusted={declared_trusted}, extern_c={extern_count}, raw_ptrs={}, trusted_attr={has_trusted_attr}, native_inputs={}, links={links_len})",
                    pkg.raw_ptr_uses,
                    pkg.native_inputs.len()
                ))
                .with_code("E0221")
                .with_help("remove trusted/foreign code or unset `forbid_trusted` in the workspace slime.toml"),
            );
        }
    }
    if let Some(cap) = max_trusted {
        if trusted_count > cap {
            diagnostics.push(
                Diagnostic::error(format!(
                    "trusted package count {trusted_count} exceeds `[workspace] max_trusted = {cap}`"
                ))
                .with_code("E0221")
                .with_help("reduce trusted dependencies or raise `max_trusted` in the workspace slime.toml"),
            );
        }
    }
}

fn owner_for_symbol(graph: &PackageGraph, sym: &str) -> Option<String> {
    if let Some(rest) = sym.strip_prefix("__pkg_") {
        // Choose the longest matching package key so names containing `__` (e.g. `my__pkg`) resolve safely.
        let best = graph
            .packages
            .keys()
            .filter(|pkg| {
                rest.strip_prefix(pkg.as_str())
                    .is_some_and(|tail| tail.starts_with("__"))
            })
            .max_by_key(|pkg| pkg.len());
        if let Some(pkg) = best {
            return Some(pkg.clone());
        }
    }
    if let Some(rest) = sym.strip_prefix("__module_") {
        if let Some((len_s, after)) = rest.split_once('_') {
            if let Ok(len) = len_s.parse::<usize>() {
                if let (Some(pkg), Some(b'_')) = (after.get(..len), after.as_bytes().get(len)) {
                    if graph.packages.contains_key(pkg) {
                        return Some(pkg.to_owned());
                    }
                }
            }
        }
    }
    Some(graph.root_name.clone())
}

/// Builds a [`TrustCard`] from a compiled package graph (including exact MIR instruction count).
pub fn compute_trust_card(compiled: &CompiledPackage, pkg_name: &str) -> Result<TrustCard, String> {
    let pkg = compiled
        .graph
        .packages
        .get(pkg_name)
        .ok_or_else(|| format!("package `{pkg_name}` not found in graph"))?;
    let mir_instructions = compiled
        .mir
        .functions
        .iter()
        .map(|f| f.blocks.iter().map(|b| b.stmts.len()).sum::<usize>())
        .sum();
    Ok(build_card_from_resolved(&compiled.graph, pkg, Some(mir_instructions)))
}

/// Compiles `pkg_dir` and returns its root package [`TrustCard`].
pub fn compute_trust_card_from_dir(
    pkg_dir: &Path,
    target: TargetKind,
) -> Result<TrustCard, Vec<Diagnostic>> {
    let compiled = compile_package(
        pkg_dir,
        &CompilePkgOptions {
            target,
            offline: true,
            ..Default::default()
        },
    )?;
    compute_trust_card(&compiled, &compiled.graph.root_name)
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])
}

pub(crate) fn build_card_from_resolved(
    graph: &PackageGraph,
    pkg: &ResolvedPackage,
    mir_instructions: Option<usize>,
) -> TrustCard {
    let source_bytes =
        pkg.entry_source.len() + pkg.sources.values().map(String::len).sum::<usize>();
    let trusted = pkg.manifest.package.as_ref().is_some_and(|m| m.trusted);
    let mut links_set = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut stack = vec![pkg.name.clone()];
    while let Some(name) = stack.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if let Some(p) = graph.packages.get(&name) {
            if let Some(meta) = &p.manifest.package {
                for lib in &meta.links {
                    links_set.insert(lib.clone());
                }
            }
            for dep in p.deps.values() {
                stack.push(dep.clone());
            }
        }
    }
    let license = pkg
        .manifest
        .package
        .as_ref()
        .and_then(|m| m.license.clone());
    let host_tools = graph
        .transitive_host_tools(&pkg.name)
        .into_iter()
        .collect();
    let native_input_count = pkg.native_inputs.len();
    let native_inputs_sha256 = crate::hash::native_inputs_digest(&pkg.native_inputs);
    TrustCard {
        name: pkg.name.clone(),
        version: pkg.version.clone(),
        trusted,
        direct_capabilities: pkg.direct_capabilities.iter().cloned().collect(),
        transitive_capabilities: graph
            .transitive_capabilities(&pkg.name)
            .into_iter()
            .collect(),
        trusted_modules: graph.trusted_closure(&pkg.name).into_iter().collect(),
        extern_c_symbols: pkg.extern_c_symbols,
        links: links_set.into_iter().collect(),
        forall_test_count: pkg.forall_test_count,
        source_bytes,
        mir_instructions,
        license,
        host_tools,
        native_input_count,
        native_inputs_sha256,
        owner_pubkey: None,
    }
}

fn json_list(xs: &[String]) -> String {
    xs.iter()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .collect::<Vec<_>>()
        .join(",")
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
