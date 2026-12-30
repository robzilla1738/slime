//! Package Trust Card generation and transitive capability / `trusted` sandbox enforcement.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use slime_diagnostics::Diagnostic;
use slime_hir::{HirItem, HirModule};
use slime_syntax::ast::{Item, ItemKind};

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
}

impl TrustCard {
    /// Formats a concise human-readable Trust Card summary.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Package Trust Card: {}@{}", self.name, self.version);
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
        format!(
            r#"{{"schema_version":1,"name":"{}","version":"{}","trusted":{},"direct_capabilities":[{}],"transitive_capabilities":[{}],"trusted_modules":[{}],"extern_c_symbols":{},"links":[{}],"forall_test_count":{},"source_bytes":{},"mir_instructions":{mir}}}"#,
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
/// module slice into `pkg`. Nested `ItemKind::Mod` blocks are visited when `Unit::resolve` recurses.
pub(crate) fn record_items_stats(pkg: &mut ResolvedPackage, items: &[Item]) {
    let record_fn = |pkg: &mut ResolvedPackage, item: &Item| {
        if let ItemKind::Fn(f) = &item.kind {
            if let Some(needs) = &f.needs {
                let generic_names: BTreeSet<&str> = f
                    .generics
                    .iter()
                    .filter_map(|g| match g {
                        slime_syntax::ast::GenericParam::Type { name, .. } => {
                            Some(name.name.as_str())
                        }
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
    };
    for item in items {
        match &item.kind {
            ItemKind::Fn(_) => record_fn(pkg, item),
            ItemKind::Impl(imp) => {
                for sub in &imp.items {
                    record_fn(pkg, sub);
                }
            }
            ItemKind::Trait(tr) => {
                for sub in &tr.items {
                    record_fn(pkg, sub);
                }
            }
            ItemKind::Extern(ext) => {
                pkg.extern_c_symbols += ext.items.len();
                for sub in &ext.items {
                    record_fn(pkg, sub);
                }
            }
            ItemKind::Test(t) if !t.params.is_empty() => {
                pkg.forall_test_count += 1;
            }
            _ => {}
        }
    }
}

/// Enforces explicit capability and `trusted` grants on every dependency edge in `graph`.
///
/// Dependencies are pure (`capabilities = []`, `allow_trusted = false`) by default. If a direct
/// or transitive dependency uses a capability or declares `trusted = true` without its parent
/// granting it in `slime.toml`, returns an actionable `E0221` diagnostic.
pub fn verify_package_permissions(graph: &PackageGraph, hir: Option<&HirModule>) -> Vec<Diagnostic> {
    let mut pkg_direct_caps: std::collections::BTreeMap<String, BTreeSet<String>> = graph
        .packages
        .iter()
        .map(|(k, p)| (k.clone(), p.direct_capabilities.clone()))
        .collect();

    // Fold exact HIR `needs` clauses into each owning package (in case lowered items add any).
    if let Some(hir) = hir {
        for item in &hir.items {
            if let HirItem::Fn(def_id) | HirItem::ExternFn(def_id) = item {
                if let Some(f) = hir.fns.get(def_id) {
                    if let Some(owner) = owner_for_symbol(graph, &f.name) {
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

    let mut transitive_caps: std::collections::BTreeMap<String, BTreeSet<String>> =
        std::collections::BTreeMap::new();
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
            let declared_trusted = pkg
                .manifest
                .package
                .as_ref()
                .is_some_and(|m| m.trusted);
            if pkg.extern_c_symbols > 0 && !declared_trusted {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "undeclared foreign code in package `{pkg_name}`: declares {} `extern \"c\"` symbol(s) without `trusted = true`",
                        pkg.extern_c_symbols
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "audit the foreign declarations, then set `trusted = true` under `[package]` in `{}/slime.toml`",
                        pkg.root.display()
                    )),
                );
            }
            if let Some(meta) = &pkg.manifest.package {
                if !meta.links.is_empty() && !meta.trusted {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "native library linking in package `{pkg_name}` requires `trusted = true` (links = [{}])",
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
                diagnostics.push(
                    Diagnostic::error(format!(
                        "capability escalation in dependency `{dep_alias}` (`{dep_pkg_name}`): requires [{}], not granted by `{parent_name}`",
                        missing.join(", ")
                    ))
                    .with_code("E0221")
                    .with_help(format!(
                        "grant explicitly in `{}/slime.toml` under `[dependencies.{dep_alias}]`: capabilities = [{cap_list}]",
                        parent.root.display()
                    )),
                );
            }

            if let Some(dep_pkg) = graph.packages.get(dep_pkg_name) {
                let declared_trusted = dep_pkg
                    .manifest
                    .package
                    .as_ref()
                    .is_some_and(|m| m.trusted);
                if dep_pkg.extern_c_symbols > 0 && !declared_trusted {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "undeclared foreign code in dependency `{dep_alias}` (`{dep_pkg_name}`): declares {} `extern \"c\"` symbol(s) without `trusted = true`",
                            dep_pkg.extern_c_symbols
                        ))
                        .with_code("E0221")
                        .with_help(format!(
                            "set `trusted = true` in `{}/slime.toml` and `allow_trusted = true` under `[dependencies.{dep_alias}]` in `{}/slime.toml`",
                            dep_pkg.root.display(),
                            parent.root.display()
                        )),
                    );
                }
            }
            let trusted_mods = graph.trusted_closure(dep_pkg_name);
            if !trusted_mods.is_empty() && !spec.allow_trusted {
                let list: Vec<&str> = trusted_mods.iter().map(String::as_str).collect();
                diagnostics.push(
                    Diagnostic::error(format!(
                        "trusted escalation in dependency `{dep_alias}` (`{dep_pkg_name}`): declares `trusted = true` in [{}], not granted by `{parent_name}`",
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
    diagnostics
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
