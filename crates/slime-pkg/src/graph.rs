//! Dependency and module graph resolver supporting canonical package identities,
//! diamond unification, symlink canonicalization, target-specific dependencies,
//! shortest-path cycle detection, `use pkg.mod.{item as alias}` imports, and private-by-default
//! visibility enforcement.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::{Diagnostic, FileId};
use slime_syntax::ast::{Ident, ItemKind, UseSuffix};
use slime_syntax::parse;

use crate::hash::hash_sources;
use crate::lockfile::{LockedPackage, Lockfile, LOCKFILE_VERSION, TOOLCHAIN_VERSION};
use crate::manifest::{Manifest, TargetKind};

/// Resolved local package node inside a [`PackageGraph`].
#[derive(Clone, Debug)]
pub struct ResolvedPackage {
    /// Canonical package name from `slime.toml`.
    pub name: String,
    /// Package semantic version.
    pub version: String,
    /// Canonicalized filesystem root (symlinks resolved).
    pub root: PathBuf,
    /// Parsed `slime.toml` manifest.
    pub manifest: Manifest,
    /// Primary entry `.slime` file.
    pub entry_file: PathBuf,
    /// Exact entry bytes covered by the lockfile digest.
    pub entry_source: String,
    /// Deterministic SHA-256 content digest.
    pub sha256: String,
    /// Active dependencies (`dep_alias -> canonical_pkg_name`) for the selected target.
    pub deps: BTreeMap<String, String>,
    /// Publicly exported top-level item names declared in this package.
    pub public_items: BTreeSet<String>,
    /// Private top-level item names declared in this package.
    pub private_items: BTreeSet<String>,
    /// Parsed `use` import declarations in this package.
    pub imports: Vec<ImportDecl>,
}

/// Parsed Slime module import (`use dep.mod.{item as alias}` / `use dep.item`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportDecl {
    /// Source package/module prefix path (e.g. `["order_policy"]` or `["dep_a", "fmt"]`).
    pub path: Vec<String>,
    /// Imported symbol name (`"*"` for glob, otherwise item name).
    pub item: String,
    /// Local binding name (defaults to `item`, overridden by `as alias`).
    pub alias: String,
    /// Source line number (1-based).
    pub line: usize,
}

/// Topologically sorted, validated package dependency graph.
#[derive(Clone, Debug)]
pub struct PackageGraph {
    /// Target this graph was resolved for.
    pub target: TargetKind,
    /// Root package name.
    pub root_name: String,
    /// All resolved packages keyed by canonical name.
    pub packages: BTreeMap<String, ResolvedPackage>,
    /// Dependency-first topological order (`deps` appear before dependents).
    pub topo_order: Vec<String>,
}

impl PackageGraph {
    /// Builds a deterministic [`Lockfile`] from this resolved graph.
    pub fn to_lockfile(&self) -> Lockfile {
        let mut packages = Vec::with_capacity(self.packages.len());
        for pkg in self.packages.values() {
            let mut deps: Vec<String> = pkg.deps.values().cloned().collect();
            deps.sort();
            deps.dedup();
            packages.push(LockedPackage {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                source: format!("path:{}", pkg.root.file_name().unwrap_or_default().to_string_lossy()),
                sha256: pkg.sha256.clone(),
                dependencies: deps,
            });
        }
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Lockfile {
            lock_version: LOCKFILE_VERSION,
            toolchain: TOOLCHAIN_VERSION.to_owned(),
            target: self.target,
            packages,
        }
    }
}

/// Resolves a local package at `root_dir` for `target`, enforcing canonical symlink
/// deduplication (diamond unification), shortest-path cycle diagnostics, private-by-default
/// visibility (`E0210`), and import ambiguity rejection (`E0211`).
pub fn resolve_package_graph(
    root_dir: &Path,
    target: TargetKind,
) -> Result<PackageGraph, Vec<Diagnostic>> {
    resolve_with_replacement(root_dir, target, None)
}

pub(crate) fn resolve_with_replacement(
    root_dir: &Path,
    target: TargetKind,
    replacement: Option<(&Path, &Path)>,
) -> Result<PackageGraph, Vec<Diagnostic>> {
    let canonical_root = canonicalize_dir(root_dir).map_err(|msg| {
        vec![Diagnostic::error(msg).with_code("E0201")]
    })?;

    let mut packages: BTreeMap<String, ResolvedPackage> = BTreeMap::new();
    let mut path_to_name: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let resolver = Resolver {
        replacement,
        vendor_root: canonical_root.join(".slime/vendor"),
        target,
    };
    let root_name = load_recursive(
        &canonical_root,
        &resolver,
        &mut packages,
        &mut path_to_name,
        &mut edges,
        &mut diagnostics,
    )?;

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    // Shortest-path cycle detection across package dependency graph.
    if let Some(cycle) = find_shortest_cycle(&edges) {
        diagnostics.push(
            Diagnostic::error(format!(
                "cyclic package dependency detected: {}",
                cycle.join(" -> ")
            ))
            .with_code("E0212"),
        );
        return Err(diagnostics);
    }

    // Compute deterministic topological order (dependencies before dependents).
    let topo_order = topo_sort(&edges);

    // Validate every `use` import (missing dep, private-by-default E0210, ambiguous E0211).
    for pkg_name in &topo_order {
        let Some(pkg) = packages.get(pkg_name) else {
            continue;
        };
        let mut seen_aliases: BTreeMap<String, String> = BTreeMap::new();
        for imp in &pkg.imports {
            let Some(dep_alias) = imp.path.first() else {
                continue;
            };
            let Some(target_pkg_name) = pkg.deps.get(dep_alias) else {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "package `{pkg_name}` imports unknown dependency `{dep_alias}` (line {})",
                        imp.line
                    ))
                    .with_code("E0202"),
                );
                continue;
            };
            let Some(target_pkg) = packages.get(target_pkg_name) else {
                continue;
            };
            if imp.item == "*" {
                for pub_sym in &target_pkg.public_items {
                    check_alias_collision(
                        &mut seen_aliases,
                        pub_sym,
                        target_pkg_name,
                        pub_sym,
                        imp.line,
                        pkg_name,
                        &mut diagnostics,
                    );
                }
                continue;
            }
            if target_pkg.private_items.contains(&imp.item) {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot import private item `{}` from package `{target_pkg_name}` into `{pkg_name}` (line {})",
                        imp.item, imp.line
                    ))
                    .with_code("E0210")
                    .with_help(format!(
                        "mark `{}` as `pub` in `{}` to export it across package boundaries",
                        imp.item,
                        target_pkg.entry_file.display()
                    )),
                );
                continue;
            }
            if !target_pkg.public_items.contains(&imp.item) {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "item `{}` is not exported by package `{target_pkg_name}` (imported by `{pkg_name}` at line {})",
                        imp.item, imp.line
                    ))
                    .with_code("E0203"),
                );
                continue;
            }
            check_alias_collision(
                &mut seen_aliases,
                &imp.alias,
                target_pkg_name,
                &imp.item,
                imp.line,
                pkg_name,
                &mut diagnostics,
            );
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(PackageGraph {
        target,
        root_name,
        packages,
        topo_order,
    })
}

fn check_alias_collision(
    seen: &mut BTreeMap<String, String>,
    alias: &str,
    target_pkg: &str,
    item: &str,
    line: usize,
    importer: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let origin = format!("{target_pkg}.{item}");
    if let Some(prev) = seen.get(alias) {
        if prev != &origin {
            diagnostics.push(
                Diagnostic::error(format!(
                    "ambiguous import `{alias}` in `{importer}` (line {line}): imported from both `{prev}` and `{origin}`"
                ))
                .with_code("E0211")
                .with_help(format!(
                    "disambiguate with an alias, e.g. `use {target_pkg}.{{{item} as {target_pkg}_{item}}}`"
                )),
            );
        }
    } else {
        seen.insert(alias.to_owned(), origin);
    }
}

struct Resolver<'a> {
    replacement: Option<(&'a Path, &'a Path)>,
    vendor_root: PathBuf,
    target: TargetKind,
}

fn load_recursive(
    canonical_dir: &Path,
    resolver: &Resolver<'_>,
    packages: &mut BTreeMap<String, ResolvedPackage>,
    path_to_name: &mut BTreeMap<PathBuf, String>,
    edges: &mut BTreeMap<String, Vec<String>>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<String, Vec<Diagnostic>> {
    let target = resolver.target;
    // Diamond unification: if canonical path is already loaded, reuse it immediately!
    if let Some(existing) = path_to_name.get(canonical_dir) {
        return Ok(existing.clone());
    }

    let manifest_path = canonical_dir.join("slime.toml");
    let manifest_source = fs::read_to_string(&manifest_path).map_err(|e| {
        vec![Diagnostic::error(format!("cannot read {}: {e}", manifest_path.display())).with_code("E0201")]
    })?;
    let manifest = Manifest::parse(&manifest_source)
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    let meta = manifest.package.clone().ok_or_else(|| {
        vec![Diagnostic::error(format!(
            "{} is a virtual workspace manifest without `[package]`",
            manifest_path.display()
        ))
        .with_code("E0201")]
    })?;

    if !meta.targets.contains(&target) {
        return Err(vec![Diagnostic::error(format!(
            "package `{}` does not support target `{}`", meta.name, target.as_str()
        )).with_code("E0214").with_help("choose a supported target or a compatible dependency version")]);
    }

    if let Some(prev) = packages.get(&meta.name) {
        if prev.root != canonical_dir {
            return Err(vec![Diagnostic::error(format!(
                "conflicting package `{}` found at both `{}` and `{}`",
                meta.name,
                prev.root.display(),
                canonical_dir.display()
            ))
            .with_code("E0204")]);
        }
        return Ok(meta.name);
    }

    let entry_file = manifest.primary_entry(canonical_dir).ok_or_else(|| {
        vec![Diagnostic::error(format!(
            "package `{}` at `{}` has no entry `.slime` file",
            meta.name,
            canonical_dir.display()
        ))
        .with_code("E0201")]
    })?;
    let (sha256, source) = hash_sources(
        canonical_dir,
        Some(manifest_source.as_bytes()),
        Some(&entry_file),
    )
    .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    let src = source.ok_or_else(|| {
        let path = entry_file.strip_prefix(canonical_dir).unwrap_or(&entry_file);
        vec![Diagnostic::error(format!(
            "entry `{}` is missing from the package digest for `{}`",
            path.display(), meta.name
        ))
        .with_code("E0201")
        .with_help("use a package-local .slime file with matching case outside hidden and target directories")]
    })?;

    let (public_items, private_items) = scan_top_level_visibility(&src);
    let imports = parse_use_lines(&src);

    // Register placeholder before recursing so cycles are captured cleanly by DFS.
    path_to_name.insert(canonical_dir.to_path_buf(), meta.name.clone());
    let mut pkg = ResolvedPackage {
        name: meta.name.clone(),
        version: meta.version.to_string(),
        root: canonical_dir.to_path_buf(),
        manifest: manifest.clone(),
        entry_file,
        entry_source: src,
        sha256,
        deps: BTreeMap::new(),
        public_items,
        private_items,
        imports,
    };
    packages.insert(meta.name.clone(), pkg.clone());
    edges.entry(meta.name.clone()).or_default();

    let active_deps = manifest.deps_for_target(target);
    let mut dep_names = Vec::new();
    for (dep_alias, spec) in active_deps {
        let raw_dep_path = match &spec.source {
            crate::DepSource::Path(path) => canonical_dir.join(path),
            crate::DepSource::Vendor(version) => resolver.vendor_root.join(&dep_alias).join(version.to_string()),
        };
        let dep_canon = match canonicalize_dir(&raw_dep_path) {
            Ok(p) => p,
            Err(e) => {
                diagnostics.push(
                    Diagnostic::error(format!(
                        "missing dependency `{dep_alias}` required by `{}`: {e}",
                        meta.name
                    ))
                    .with_code("E0202"),
                );
                continue;
            }
        };
        // Substitute every edge to the same canonical package, including diamonds.
        let dep_root = match resolver.replacement {
            Some((old, new)) if old == dep_canon => new,
            _ => dep_canon.as_path(),
        };
        let dep_name = match load_recursive(
            dep_root,
            resolver,
            packages,
            path_to_name,
            edges,
            diagnostics,
        ) {
            Ok(n) => n,
            Err(mut sub) => {
                diagnostics.append(&mut sub);
                continue;
            }
        };
        if let crate::DepSource::Vendor(version) = &spec.source {
            let found = &packages[&dep_name].version;
            if dep_alias != dep_name || *found != version.to_string() {
                diagnostics.push(Diagnostic::error(format!(
                    "vendor cache expected `{dep_alias}@{version}`, found `{dep_name}@{found}`"
                )).with_code("E0213"));
            }
        }
        if let Some(required) = spec.version {
            let resolved = &packages[&dep_name];
            if let Some(found) = &resolved.manifest.package {
                if !required.matches(&found.version) {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "package `{}` requires `{dep_alias}` {required}, but `{dep_name}` is {}",
                            meta.name, found.version
                        ))
                        .with_code("E0213")
                        .with_help("select a compatible dependency or update the requirement in slime.toml"),
                    );
                }
            }
        }
        pkg.deps.insert(dep_alias, dep_name.clone());
        dep_names.push(dep_name);
    }
    dep_names.sort();
    dep_names.dedup();
    edges.insert(meta.name.clone(), dep_names);
    packages.insert(meta.name.clone(), pkg);

    Ok(meta.name)
}

/// Scans top-level public vs private definitions using the real `slime-syntax` parser.
pub fn scan_top_level_visibility(source: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let parsed = parse(FileId(0), source);
    let mut public_items = BTreeSet::new();
    let mut private_items = BTreeSet::new();
    for item in &parsed.module.items {
        let name = match &item.kind {
            ItemKind::Fn(f) => f.name.name.as_str(),
            ItemKind::Struct(s) => s.name.name.as_str(),
            ItemKind::Enum(e) => e.name.name.as_str(),
            ItemKind::Trait(t) => t.name.name.as_str(),
            ItemKind::TypeAlias(ta) => ta.name.name.as_str(),
            ItemKind::Const(c) => c.name.name.as_str(),
            _ => continue,
        };
        if item.vis.is_pub() {
            public_items.insert(name.to_owned());
        } else {
            private_items.insert(name.to_owned());
        }
    }
    (public_items, private_items)
}

/// Parses `use pkg.mod.{item as alias}` / `use pkg.item` import lines from Slime source.
pub fn parse_use_lines(source: &str) -> Vec<ImportDecl> {
    let parsed = parse(FileId(0), source);
    let mut out = Vec::new();
    let mut start = 0;
    let mut line = 1;
    for item in parsed.module.items {
        if let ItemKind::Use(import) = item.kind {
            let offset = item.span.start as usize;
            line += source[start..offset].bytes().filter(|&b| b == b'\n').count();
            start = offset;
            let path = import.path.segments.into_iter().map(|s| s.ident.name).collect();
            collect_imports(path, import.suffix.as_ref(), import.alias.as_ref(), line, &mut out);
        }
    }
    out
}

fn collect_imports(
    mut path: Vec<String>,
    suffix: Option<&UseSuffix>,
    alias: Option<&Ident>,
    line: usize,
    out: &mut Vec<ImportDecl>,
) {
    let item = match suffix {
        Some(UseSuffix::Group(trees)) => {
            for tree in trees {
                let mut nested = path.clone();
                nested.extend(tree.segments.iter().map(|s| s.name.clone()));
                collect_imports(nested, tree.suffix.as_deref(), tree.alias.as_ref(), line, out);
            }
            return;
        }
        Some(UseSuffix::Glob(_)) => "*".to_owned(),
        None => match path.pop() {
            Some(item) => item,
            None => return,
        },
    };
    let alias = alias.map_or_else(|| item.clone(), |a| a.name.clone());
    out.push(ImportDecl { path, item, alias, line });
}

/// Finds the shortest directed cycle in `edges` using BFS from every node, returning
/// `[a, b, ..., a]`. Returns `None` if the graph is acyclic.
pub fn find_shortest_cycle(edges: &BTreeMap<String, Vec<String>>) -> Option<Vec<String>> {
    let mut best: Option<Vec<String>> = None;
    for start in edges.keys() {
        let mut queue: VecDeque<Vec<String>> = VecDeque::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        if let Some(nbrs) = edges.get(start) {
            for n in nbrs {
                if n == start {
                    return Some(vec![start.clone(), start.clone()]);
                }
                if visited.insert(n.clone()) {
                    queue.push_back(vec![start.clone(), n.clone()]);
                }
            }
        }
        while let Some(path) = queue.pop_front() {
            if best.as_ref().is_some_and(|b| path.len() >= b.len()) {
                break;
            }
            let Some(cur) = path.last() else {
                continue;
            };
            if let Some(nbrs) = edges.get(cur) {
                for n in nbrs {
                    if n == start {
                        let mut cycle = path;
                        cycle.push(start.clone());
                        let is_shorter = match best.as_ref() {
                            None => true,
                            Some(b) => cycle.len() < b.len(),
                        };
                        if is_shorter {
                            best = Some(cycle);
                        }
                        break;
                    }
                    if visited.insert(n.clone()) {
                        let mut next = path.clone();
                        next.push(n.clone());
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    best
}

fn topo_sort(edges: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    for node in edges.keys() {
        visit_topo(node, edges, &mut visited, &mut order);
    }
    order
}

fn visit_topo(
    node: &str,
    edges: &BTreeMap<String, Vec<String>>,
    visited: &mut BTreeSet<String>,
    order: &mut Vec<String>,
) {
    if !visited.insert(node.to_owned()) {
        return;
    }
    if let Some(deps) = edges.get(node) {
        for d in deps {
            visit_topo(d, edges, visited, order);
        }
    }
    order.push(node.to_owned());
}

fn canonicalize_dir(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path)
        .map_err(|e| format!("cannot resolve path `{}`: {e}", path.display()))
}
