//! Dependency and module graph resolver supporting canonical package identities,
//! diamond unification, symlink canonicalization, target-specific dependencies,
//! shortest-path cycle detection, `use pkg.mod.{item as alias}` imports, and private-by-default
//! visibility enforcement.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use crate::linked_source::LinkedSource;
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
    /// Paths which must continue to resolve to this package in a live graph.
    /// Multiple dependency edges may name one canonical package.
    pub resolution_aliases: Vec<PathBuf>,
    /// Parsed `slime.toml` manifest.
    pub manifest: Manifest,
    /// Exact manifest bytes used to resolve and hash this package.
    pub manifest_source: std::sync::Arc<str>,
    /// Primary entry `.slime` file.
    pub entry_file: PathBuf,
    /// Exact entry bytes covered by the lockfile digest.
    pub entry_source: String,
    // Only files covered by the same digest as the entry may be loaded as modules.
    pub(crate) sources: std::sync::Arc<BTreeMap<PathBuf, String>>,
    /// Deterministic SHA-256 content digest.
    pub sha256: String,
    /// Optional pinned Git commit hash if loaded from a `git` dependency.
    pub git_rev: Option<String>,
    /// Direct `uses` capabilities declared by non-test items in this package.
    pub direct_capabilities: BTreeSet<String>,
    /// Number of `extern "c"` declarations inside this package.
    pub extern_c_symbols: usize,
    /// Number of `test ... (forall ...)` property tests inside this package.
    pub forall_test_count: usize,
    /// Active dependencies (`dep_alias -> canonical_pkg_name`) for the selected target.
    pub deps: BTreeMap<String, String>,
    /// Publicly exported top-level item names declared in this package.
    pub public_items: BTreeSet<String>,
    /// Public path to canonical symbol, including transitive re-exports.
    pub(crate) public_symbols: BTreeMap<String, String>,
    /// Private top-level item names declared in this package.
    pub private_items: BTreeSet<String>,
    /// Parsed `use` import declarations in this package.
    pub imports: Vec<ImportDecl>,
}

impl ResolvedPackage {
    /// Files covered by the package digest, including unimported source files.
    pub fn source_snapshot(&self) -> impl Iterator<Item = (&Path, &str)> {
        std::iter::once((self.entry_file.as_path(), self.entry_source.as_str()))
            .chain(self.sources.iter().map(|(path, text)| (path.as_path(), text.as_str())))
    }

    /// Enumerate with the same hidden directory and file rules as lockfile generation.
    pub fn source_paths(root: &Path) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        crate::hash::collect_slime_files(root, root, &mut paths)?;
        Ok(paths.into_iter().map(|relative| root.join(relative)).collect())
    }

    /// Visit the union of package sources, reporting errors for each failing root.
    /// Only a completed walk can cover a nested root. An explicit root under a
    /// hidden directory, a symlink or target still needs its own traversal.
    pub fn visit_source_roots<'a>(
        roots: impl IntoIterator<Item = &'a Path>,
        visit: impl FnMut(&'a Path, Result<Vec<PathBuf>, String>),
    ) {
        Self::visit_source_roots_with(roots, |_| None, visit)
    }

    /// Use a resident directory reader when available. Returning None at
    /// any directory falls back to ordinary filesystem enumeration.
    pub fn visit_source_roots_with<'a>(
        roots: impl IntoIterator<Item = &'a Path>,
        mut list: impl FnMut(&Path) -> Option<Vec<(std::ffi::OsString, crate::SourceKind)>>,
        mut visit: impl FnMut(&'a Path, Result<Vec<PathBuf>, String>),
    ) {
        let mut pending: BTreeSet<_> = roots.into_iter().collect();
        while let Some(root) = pending.pop_first() {
            let mut paths = Vec::new();
            let mut covered = Vec::new();
            let result = crate::hash::walk_sources(root, root, &mut paths, &mut |dir| {
                if let Some(&nested) = pending.get(dir) {
                    covered.push(nested);
                }
            }, &mut list);
            visit(root, result.map(|()| {
                for nested in covered {
                    pending.remove(nested);
                }
                paths.into_iter().map(|relative| root.join(relative)).collect()
            }));
        }
    }

    /// Every file of a resolved package is parsed under its own manifest.
    pub fn edition(&self) -> slime_syntax::Edition {
        self.manifest.package.as_ref().expect("resolved package").edition
    }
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
    /// Non-fatal manifest diagnostics (such as unknown `slime.toml` keys).
    pub warnings: Vec<Diagnostic>,
}

impl PackageGraph {
    pub(crate) fn symbol(&self, pkg: &str, item: &str) -> String {
        if self.root_name == pkg && !item.contains('.') {
            item.to_owned()
        } else {
            crate::mangle_sym(pkg, item)
        }
    }


    /// Returns the union of direct and transitive `uses` capabilities for `pkg_name`.
    pub fn transitive_capabilities(&self, pkg_name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut visited = BTreeSet::new();
        self.collect_caps(pkg_name, &mut visited, &mut out);
        out
    }

    fn collect_caps(&self, pkg_name: &str, visited: &mut BTreeSet<String>, out: &mut BTreeSet<String>) {
        if !visited.insert(pkg_name.to_owned()) {
            return;
        }
        if let Some(pkg) = self.packages.get(pkg_name) {
            out.extend(pkg.direct_capabilities.iter().cloned());
            for dep_name in pkg.deps.values() {
                self.collect_caps(dep_name, visited, out);
            }
        }
    }

    /// Returns all package names in `pkg_name`'s closure (including itself) declaring `trusted = true`.
    pub fn trusted_closure(&self, pkg_name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut visited = BTreeSet::new();
        self.collect_trusted(pkg_name, &mut visited, &mut out);
        out
    }

    fn collect_trusted(&self, pkg_name: &str, visited: &mut BTreeSet<String>, out: &mut BTreeSet<String>) {
        if !visited.insert(pkg_name.to_owned()) {
            return;
        }
        if let Some(pkg) = self.packages.get(pkg_name) {
            if pkg.manifest.package.as_ref().is_some_and(|m| m.trusted) || pkg.extern_c_symbols > 0
            {
                out.insert(pkg.name.clone());
            }
            for dep_name in pkg.deps.values() {
                self.collect_trusted(dep_name, visited, out);
            }
        }
    }

    /// Builds a deterministic [`Lockfile`] from this resolved graph.
    pub fn to_lockfile(&self) -> Lockfile {
        let mut packages = Vec::with_capacity(self.packages.len());
        for pkg in self.packages.values() {
            let mut deps: Vec<String> = pkg.deps.values().cloned().collect();
            deps.sort();
            deps.dedup();
            let source = if let Some(rev) = &pkg.git_rev {
                format!("git:{rev}")
            } else if pkg.name == self.root_name {
                format!("path:{}", pkg.name)
            } else {
                format!("path:{}", pkg.root.file_name().unwrap_or_default().to_string_lossy())
            };
            let capabilities: Vec<String> = self.transitive_capabilities(&pkg.name).into_iter().collect();
            let trusted = !self.trusted_closure(&pkg.name).is_empty();
            packages.push(LockedPackage {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                // The checkout directory is not part of the root package identity.
                // Imported paths remain pinned by their declaring manifests.
                source,
                sha256: pkg.sha256.clone(),
                dependencies: deps,
                git_rev: pkg.git_rev.clone(),
                ed25519_pubkey: None,
                ed25519_sig: None,
                capabilities,
                trusted,
            });
        }
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        let targets = if self.is_target_independent() {
            vec![TargetKind::Native, TargetKind::Web]
        } else {
            vec![self.target]
        };
        Lockfile {
            lock_version: LOCKFILE_VERSION,
            toolchain: TOOLCHAIN_VERSION.to_owned(),
            targets,
            packages,
        }
    }

    fn is_target_independent(&self) -> bool {
        self.packages.values().all(|pkg| {
            pkg.manifest.target_dependencies.values().all(BTreeMap::is_empty)
                && pkg.manifest.package.as_ref().is_some_and(|meta| {
                    meta.targets.contains(&TargetKind::Native)
                        && meta.targets.contains(&TargetKind::Web)
                })
        })
    }
}

/// Resolves a local package at `root_dir` for `target`, enforcing canonical symlink
/// deduplication (diamond unification), shortest-path cycle diagnostics, private-by-default
/// visibility (`E0210`), and import ambiguity rejection (`E0211`).
pub fn resolve_package_graph(
    root_dir: &Path,
    target: TargetKind,
) -> Result<PackageGraph, Vec<Diagnostic>> {
    resolve_with_replacement(root_dir, target, None, &mut SourceMap::new()).map(|(graph, _)| graph)
}

/// The comparison models a new vendor pin without writing the manifest.
#[derive(Clone, Copy)]
pub(crate) struct Replacement<'a> {
    pub installed: &'a Path,
    pub candidate: &'a Path,
    pub proposed_pin: Option<&'a semver::Version>,
}

pub(crate) fn resolve_with_replacement(
    root_dir: &Path,
    target: TargetKind,
    replacement: Option<Replacement<'_>>,
    sources: &mut SourceMap,
) -> Result<(PackageGraph, LinkedSource), Vec<Diagnostic>> {
    let mut graph = load_graph(root_dir, target, replacement, None)?;
    let linked = LinkedSource::resolve(&mut graph, sources)?;
    Ok((graph, linked))
}

// An editor must install its overlay before linking, even if the saved
// version contains a syntax or import error.
pub(crate) fn load_graph(
    root_dir: &Path,
    target: TargetKind,
    replacement: Option<Replacement<'_>>,
    overlay: Option<(&Path, &str)>,
) -> Result<PackageGraph, Vec<Diagnostic>> {
    let canonical_root = canonicalize_dir(root_dir).map_err(|msg| {
        vec![Diagnostic::error(msg).with_code("E0201")]
    })?;

    let mut packages: BTreeMap<String, ResolvedPackage> = BTreeMap::new();
    let mut path_to_name: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut warnings = Vec::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let resolver = Resolver {
        replacement,
        overlay,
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
        &mut warnings,
    )?;

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    if root_dir != canonical_root {
        packages.get_mut(&root_name).expect("resolved root")
            .resolution_aliases.push(root_dir.to_owned());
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

    Ok(PackageGraph {target, root_name, packages, topo_order, warnings})
}

struct Resolver<'a> {
    overlay: Option<(&'a Path, &'a str)>,
    replacement: Option<Replacement<'a>>,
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
    warnings: &mut Vec<Diagnostic>,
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
    let (manifest, manifest_warnings) = Manifest::parse_with_warnings(&manifest_source)
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    for message in manifest_warnings {
        warnings.push(Diagnostic::warning(format!("{}: {message}", manifest_path.display())));
    }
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
    let (sha256, mut sources) = hash_sources(
        canonical_dir,
        Some(manifest_source.as_bytes()),
        true,
        resolver.overlay,
    )
    .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    let src = sources.remove(&entry_file).ok_or_else(|| {
        let path = entry_file.strip_prefix(canonical_dir).unwrap_or(&entry_file);
        vec![Diagnostic::error(format!(
            "entry `{}` is missing from the package digest for `{}`",
            path.display(), meta.name
        ))
        .with_code("E0201")
        .with_help("use a package-local .slime file with matching case outside hidden and target directories")]
    })?;


    // Register placeholder before recursing so cycles are captured cleanly by DFS.
    path_to_name.insert(canonical_dir.to_path_buf(), meta.name.clone());
    let mut pkg = ResolvedPackage {
        name: meta.name.clone(),
        version: meta.version.to_string(),
        root: canonical_dir.to_path_buf(),
        resolution_aliases: Vec::new(),
        manifest: manifest.clone(),
        manifest_source: manifest_source.into(),
        entry_file,
        entry_source: src,
        sha256,
        git_rev: None,
        direct_capabilities: BTreeSet::new(),
        extern_c_symbols: 0,
        forall_test_count: 0,
        deps: BTreeMap::new(),
        sources: sources.into(),
        public_items: BTreeSet::new(),
        public_symbols: BTreeMap::new(),
        private_items: BTreeSet::new(),
        imports: Vec::new(),
    };
    packages.insert(meta.name.clone(), pkg.clone());
    edges.entry(meta.name.clone()).or_default();

    let active_deps = manifest.deps_for_target(target);
    let mut dep_names = Vec::new();
    for (dep_alias, spec) in active_deps {
        let raw_dep_path = match &spec.source {
            crate::DepSource::Path(path) => canonical_dir.join(path),
            crate::DepSource::Vendor(version)
            | crate::DepSource::Registry { version, .. } => {
                resolver.vendor_root.join(&dep_alias).join(version.to_string())
            }
            crate::DepSource::Git { rev, .. } => resolver.vendor_root.join(&dep_alias).join(rev),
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
        let replacement = resolver.replacement.filter(|r| r.installed == dep_canon);
        let dep_root = replacement.map_or(dep_canon.as_path(), |r| r.candidate);
        let dep_name = match load_recursive(
            dep_root,
            resolver,
            packages,
            path_to_name,
            edges,
            diagnostics,
            warnings,
        ) {
            Ok(n) => n,
            Err(mut sub) => {
                diagnostics.append(&mut sub);
                continue;
            }
        };
        match &spec.source {
            crate::DepSource::Vendor(version) | crate::DepSource::Registry { version, .. } => {
                let version = replacement.and_then(|r| r.proposed_pin).unwrap_or(version);
                let found = &packages[&dep_name].version;
                if dep_alias != dep_name || *found != version.to_string() {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "vendor cache expected `{dep_alias}@{version}`, found `{dep_name}@{found}`"
                        ))
                        .with_code("E0213"),
                    );
                }
            }
            crate::DepSource::Git { rev, .. } => {
                if dep_alias != dep_name {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "git cache expected `{dep_alias}@{rev}`, found `{dep_name}`"
                        ))
                        .with_code("E0213"),
                    );
                }
                if let Some(node) = packages.get_mut(&dep_name) {
                    node.git_rev = Some(rev.clone());
                }
            }
            crate::DepSource::Path(_) => {}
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
        if replacement.is_none() && !direct_path(canonical_dir, &raw_dep_path, &dep_canon) {
            packages.get_mut(&dep_name).expect("resolved dependency")
                .resolution_aliases.push(raw_dep_path);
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

pub(crate) fn collect_imports(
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

pub(crate) fn topo_sort(edges: &BTreeMap<String, Vec<String>>) -> Vec<String> {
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

// Leading parents of a canonical directory are known. Never simplify
// `child/..`: child could be a symlink, or cease to exist after a save.
fn direct_path(base: &Path, path: &Path, resolved: &Path) -> bool {
    if path == resolved {
        return true;
    }
    let Ok(mut suffix) = path.strip_prefix(base) else {
        return false;
    };
    let mut dir = base;
    while let Ok(rest) = suffix.strip_prefix("..") {
        let Some(parent) = dir.parent() else { return false };
        dir = parent;
        suffix = rest;
    }
    dir.join(suffix) == resolved
}

fn canonicalize_dir(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path)
        .map_err(|e| format!("cannot resolve path `{}`: {e}", path.display()))
}
