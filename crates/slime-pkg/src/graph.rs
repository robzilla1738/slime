//! Dependency and module graph resolver supporting canonical package identities,
//! semantic version ranges, features and optional dependencies, overrides,
//! target-specific dependencies, content-addressed sources, diamond unification,
//! symlink canonicalization, shortest-path cycle detection, conflict explanations,
//! `use pkg.mod.{item as alias}` imports, and private-by-default visibility.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use crate::linked_source::LinkedSource;
use slime_syntax::ast::{Ident, ItemKind, UseSuffix};
use slime_syntax::parse;

use crate::hash::hash_sources;
use crate::lockfile::{LockedPackage, Lockfile, LOCKFILE_VERSION, TOOLCHAIN_VERSION};
use crate::manifest::{DepSource, DepSpec, Manifest, TargetKind};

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
    /// Source kind (`path`, `vendor`, `registry`, `git`) for provenance diagnostics.
    pub origin: String,
    /// Active features enabled for this package in the resolved graph.
    pub enabled_features: BTreeSet<String>,
    /// Direct `uses` capabilities declared by non-test items in this package.
    pub direct_capabilities: BTreeSet<String>,
    /// Number of `extern "c"` declarations inside this package.
    pub extern_c_symbols: usize,
    /// Number of raw pointer (`Ptr<T>` / `MutPtr<T>`) type uses inside this package.
    pub raw_ptr_uses: usize,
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
    /// Native source/header/object/archive files inside this package (`rel_path -> sha256`).
    pub native_inputs: BTreeMap<String, String>,
    /// Undeclared build scripts or install hooks found inside this package.
    pub install_actions: Vec<String>,
    /// Symlinks found inside this package.
    pub symlinks: Vec<String>,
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
            if pkg.manifest.package.as_ref().is_some_and(|m| m.trusted)
                || pkg.extern_c_symbols > 0
                || (!pkg.native_inputs.is_empty() && pkg.name != self.root_name)
            {
                out.insert(pkg.name.clone());
            }
            for dep_name in pkg.deps.values() {
                self.collect_trusted(dep_name, visited, out);
            }
        }
    }

    /// Returns the union of direct and transitive native link libraries for `pkg_name`.
    pub fn transitive_links(&self, pkg_name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut visited = BTreeSet::new();
        self.collect_meta_list(pkg_name, &mut visited, &mut out, |m| &m.links);
        out
    }

    /// Returns the union of direct and transitive declared `host_tools` for `pkg_name`.
    pub fn transitive_host_tools(&self, pkg_name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut visited = BTreeSet::new();
        self.collect_meta_list(pkg_name, &mut visited, &mut out, |m| &m.host_tools);
        out
    }

    fn collect_meta_list(
        &self,
        pkg_name: &str,
        visited: &mut BTreeSet<String>,
        out: &mut BTreeSet<String>,
        pick: fn(&crate::manifest::PackageMeta) -> &[String],
    ) {
        if !visited.insert(pkg_name.to_owned()) {
            return;
        }
        if let Some(pkg) = self.packages.get(pkg_name) {
            if let Some(meta) = &pkg.manifest.package {
                for item in pick(meta) {
                    out.insert(item.clone());
                }
            }
            for dep_name in pkg.deps.values() {
                self.collect_meta_list(dep_name, visited, out, pick);
            }
        }
    }

    /// Returns the shortest dependency path from `start` to the first package matching `pred`.
    pub fn shortest_path_matching(
        &self,
        start: &str,
        pred: impl Fn(&ResolvedPackage) -> bool,
    ) -> Option<Vec<String>> {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        if !visited.insert(start.to_owned()) {
            return None;
        }
        queue.push_back(vec![start.to_owned()]);
        while let Some(path) = queue.pop_front() {
            let current = path.last()?;
            let pkg = self.packages.get(current)?;
            if pred(pkg) {
                return Some(path);
            }
            for dep in pkg.deps.values() {
                if visited.insert(dep.clone()) {
                    let mut next = path.clone();
                    next.push(dep.clone());
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// Returns the shortest dependency path from `root_name` to `target`.
    pub fn dependency_path(&self, target: &str) -> Vec<String> {
        self.shortest_path_matching(&self.root_name, |p| p.name == target)
            .unwrap_or_else(|| vec![target.to_owned()])
    }

    /// Builds a full `root -> ... -> parent -> dep -> ... -> origin` display path,
    /// preferring the deepest transitive package matching `culprit` (the origin introducing it)
    /// rather than stopping at an intermediate wrapper that forwards the requirement.
    pub fn dependency_path_via(
        &self,
        parent: &str,
        dep_name: &str,
        culprit: impl Fn(&ResolvedPackage) -> bool,
    ) -> String {
        let mut prefix = self.dependency_path(parent);
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        let mut best: Option<Vec<String>> = None;
        if visited.insert(dep_name.to_owned()) {
            queue.push_back(vec![dep_name.to_owned()]);
        }
        while let Some(path) = queue.pop_front() {
            let Some(current) = path.last() else { continue };
            let Some(pkg) = self.packages.get(current) else { continue };
            if culprit(pkg) {
                best = Some(path.clone());
            }
            for dep in pkg.deps.values() {
                if visited.insert(dep.clone()) {
                    let mut next = path.clone();
                    next.push(dep.clone());
                    queue.push_back(next);
                }
            }
        }
        prefix.extend(best.unwrap_or_else(|| vec![dep_name.to_owned()]));
        prefix.join(" -> ")
    }

    /// Builds a deterministic [`Lockfile`] from this resolved graph.
    pub fn to_lockfile(&self) -> Lockfile {
        let mut packages = Vec::with_capacity(self.packages.len());
        for pkg in self.packages.values() {
            let mut deps: Vec<String> = pkg.deps.values().cloned().collect();
            deps.sort();
            deps.dedup();
            let capabilities: Vec<String> = self.transitive_capabilities(&pkg.name).into_iter().collect();
            let trusted = !self.trusted_closure(&pkg.name).is_empty();
            let features: Vec<String> = pkg.enabled_features.iter().cloned().collect();
            let slime_requirement = pkg
                .manifest
                .package
                .as_ref()
                .and_then(|meta| meta.slime_requirement.clone());
            let license = pkg
                .manifest
                .package
                .as_ref()
                .and_then(|meta| meta.license.clone());
            let host_tools: Vec<String> = self.transitive_host_tools(&pkg.name).into_iter().collect();
            let links: Vec<String> = self.transitive_links(&pkg.name).into_iter().collect();
            let native_inputs_sha256 = if pkg.name == self.root_name {
                None
            } else {
                crate::hash::native_inputs_digest(&pkg.native_inputs)
            };
            packages.push(LockedPackage {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                // Content-addressed source identity: bytes, not checkout location.
                source: format!("sha256:{}", pkg.sha256),
                sha256: pkg.sha256.clone(),
                dependencies: deps,
                git_rev: pkg.git_rev.clone(),
                ed25519_pubkey: None,
                ed25519_sig: None,
                capabilities,
                trusted,
                features,
                origin: Some(pkg.origin.clone()),
                slime_requirement,
                registry_log_seq: None,
                registry_log_hash: None,
                registry_log_pubkey: None,
                license,
                host_tools,
                links,
                native_inputs_sha256,
                owner_pubkey: None,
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
            interface_version: Some(crate::iface::PACKAGE_IFACE_VERSION),
            type_projection_version: Some(crate::iface::TYPE_PROJECTION_VERSION),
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

/// Resolves a local package with root feature selections enabled.
pub fn resolve_package_graph_with_features(
    root_dir: &Path,
    target: TargetKind,
    features: &[String],
) -> Result<PackageGraph, Vec<Diagnostic>> {
    resolve_with_options(
        root_dir,
        target,
        None,
        &mut SourceMap::new(),
        features,
        &BTreeMap::new(),
        None,
    )
    .map(|(graph, _)| graph)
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
    resolve_with_options(
        root_dir,
        target,
        replacement,
        sources,
        &[],
        &BTreeMap::new(),
        None,
    )
}

pub(crate) fn resolve_with_options(
    root_dir: &Path,
    target: TargetKind,
    replacement: Option<Replacement<'_>>,
    sources: &mut SourceMap,
    features: &[String],
    extra_overrides: &BTreeMap<String, DepSpec>,
    extra_overrides_base: Option<&Path>,
) -> Result<(PackageGraph, LinkedSource), Vec<Diagnostic>> {
    let mut graph = load_graph_with_options(
        root_dir,
        target,
        replacement,
        None,
        features,
        extra_overrides,
        extra_overrides_base,
    )?;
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
    load_graph_with_options(
        root_dir,
        target,
        replacement,
        overlay,
        &[],
        &BTreeMap::new(),
        None,
    )
}

pub(crate) fn load_graph_with_options(
    root_dir: &Path,
    target: TargetKind,
    replacement: Option<Replacement<'_>>,
    overlay: Option<(&Path, &str)>,
    features: &[String],
    extra_overrides: &BTreeMap<String, DepSpec>,
    extra_overrides_base: Option<&Path>,
) -> Result<PackageGraph, Vec<Diagnostic>> {
    let canonical_root = canonicalize_dir(root_dir).map_err(|msg| {
        vec![Diagnostic::error(msg).with_code("E0201")]
    })?;

    for feature in features {
        if let Err(reason) = crate::features::validate_feature_token(feature) {
            return Err(vec![Diagnostic::error(reason).with_code("E0213")]);
        }
    }
    let resolver = Resolver {
        replacement,
        overlay,
        vendor_root: canonical_root.join(".slime/vendor"),
        target,
    };
    let mut cache: BTreeMap<PathBuf, Rc<PackageContent>> = BTreeMap::new();
    let mut input_constraints: BTreeMap<String, Vec<Constraint>> = BTreeMap::new();
    for iteration in 0..32 {
        let mut pass = Pass {
            root_dir: root_dir.to_path_buf(),
            canonical_root: canonical_root.clone(),
            resolver: &resolver,
            input_constraints: &input_constraints,
            extra_overrides,
            extra_overrides_base,
            features: features.to_vec(),
            cache: &mut cache,
            packages: BTreeMap::new(),
            path_to_name: BTreeMap::new(),
            queue: VecDeque::new(),
            queued: BTreeSet::new(),
            constraint_entries: BTreeMap::new(),
            available_versions: BTreeMap::new(),
            diagnostics: Vec::new(),
            unresolved: false,
            unstable: false,
            root_name: None,
            overrides: BTreeMap::new(),
            used_overrides: BTreeSet::new(),
            deferred_roots: BTreeMap::new(),
            range_packages: BTreeSet::new(),
        };
        let outcome = pass.run()?;
        match outcome {
            PassOutcome::Retry(constraints) => {
                input_constraints = constraints;
                if iteration == 31 {
                    return Err(vec![Diagnostic::error(
                        "dependency resolution did not converge after 32 passes",
                    )
                    .with_code("E0213")]);
                }
            }
            PassOutcome::Finished(graph) => return Ok(graph),
        }
    }
    unreachable!("loop returns")
}

#[derive(Clone, Debug)]
struct FeatureRequest {
    requester: String,
    implicit_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Constraint {
    requester: String,
    alias: String,
    requirement: String,
    chain: Vec<String>,
}

impl Constraint {
    fn matches(&self, version: &semver::Version) -> bool {
        semver::VersionReq::parse(&self.requirement)
            .map(|req| req.matches(version))
            .unwrap_or(false)
    }
}

#[derive(Clone)]
struct PackageContent {
    manifest: Manifest,
    manifest_source: String,
    entry_file: PathBuf,
    entry_source: String,
    sources: BTreeMap<PathBuf, String>,
    sha256: String,
    warnings: Vec<String>,
    native_inputs: BTreeMap<String, String>,
    install_actions: Vec<String>,
    symlinks: Vec<String>,
}

struct PkgState {
    root: PathBuf,
    content: Rc<PackageContent>,
    origin: String,
    git_rev: Option<String>,
    chain: Vec<String>,
    requested: BTreeMap<String, Vec<FeatureRequest>>,
    enabled_features: BTreeSet<String>,
    activated_optional: BTreeSet<String>,
    dep_feature_requests: BTreeMap<String, BTreeSet<String>>,
    edges: BTreeMap<String, EdgeRecord>,
    deps: BTreeMap<String, String>,
    resolution_aliases: Vec<PathBuf>,
    feature_plan_signature: Option<BTreeSet<String>>,
}

#[derive(Clone)]
struct EdgeRecord {
    dep_name: String,
    root: PathBuf,
}

#[derive(Default)]
pub(crate) struct FeaturePlan {
    pub(crate) enabled: BTreeSet<String>,
    pub(crate) activated_optional: BTreeSet<String>,
    pub(crate) dep_features: BTreeMap<String, BTreeSet<String>>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

struct Pass<'a> {
    root_dir: PathBuf,
    canonical_root: PathBuf,
    resolver: &'a Resolver<'a>,
    input_constraints: &'a BTreeMap<String, Vec<Constraint>>,
    extra_overrides: &'a BTreeMap<String, DepSpec>,
    extra_overrides_base: Option<&'a Path>,
    features: Vec<String>,
    cache: &'a mut BTreeMap<PathBuf, Rc<PackageContent>>,
    packages: BTreeMap<String, PkgState>,
    path_to_name: BTreeMap<PathBuf, String>,
    queue: VecDeque<String>,
    queued: BTreeSet<String>,
    constraint_entries: BTreeMap<(String, String), (String, Vec<Constraint>)>,
    available_versions: BTreeMap<String, Vec<semver::Version>>,
    diagnostics: Vec<Diagnostic>,
    unresolved: bool,
    unstable: bool,
    root_name: Option<String>,
    overrides: BTreeMap<String, (DepSpec, PathBuf)>,
    used_overrides: BTreeSet<String>,
    deferred_roots: BTreeMap<String, (PathBuf, PathBuf)>,
    range_packages: BTreeSet<String>,
}

enum PassOutcome {
    Retry(BTreeMap<String, Vec<Constraint>>),
    Finished(PackageGraph),
}

struct ResolvedEdge {
    dep_name: String,
    root: PathBuf,
}

impl<'a> Pass<'a> {
    fn run(&mut self) -> Result<PassOutcome, Vec<Diagnostic>> {
        let root_chain = vec!["<root>".to_owned()];
        let canonical_root = self.canonical_root.clone();
        let root_content = self.load_content(&canonical_root, &root_chain).map_err(|mut e| {
            e.sort_by_key(|d| (d.code.as_ref().map(|c| c.0), d.message.clone()));
            e
        })?;
        let meta = root_content
            .manifest
            .package
            .as_ref()
            .expect("loaded package")
            .clone();
        let root_name = meta.name.clone();
        self.root_name = Some(root_name.clone());

        let mut overrides: BTreeMap<String, (DepSpec, PathBuf)> = BTreeMap::new();
        if let Some(base) = self.extra_overrides_base {
            for (name, spec) in self.extra_overrides {
                overrides.insert(name.clone(), (spec.clone(), base.to_path_buf()));
            }
        }
        for (name, spec) in &root_content.manifest.overrides {
            overrides.insert(name.clone(), (spec.clone(), self.canonical_root.clone()));
        }
        self.overrides = overrides;

        let mut requested: BTreeMap<String, Vec<FeatureRequest>> = BTreeMap::new();
        for feature in &self.features {
            requested
                .entry(feature.clone())
                .or_default()
                .push(FeatureRequest {
                    requester: format!("--features of `{root_name}`"),
                    implicit_default: false,
                });
        }
        if root_content.manifest.features.contains_key("default") {
            requested
                .entry("default".to_owned())
                .or_default()
                .push(FeatureRequest {
                    requester: format!("default features of `{root_name}`"),
                    implicit_default: true,
                });
        }
        let root_state = PkgState {
            root: self.canonical_root.clone(),
            content: root_content,
            origin: "path".to_owned(),
            git_rev: None,
            chain: vec![root_name.clone()],
            requested,
            enabled_features: BTreeSet::new(),
            activated_optional: BTreeSet::new(),
            dep_feature_requests: BTreeMap::new(),
            edges: BTreeMap::new(),
            deps: BTreeMap::new(),
            resolution_aliases: Vec::new(),
            feature_plan_signature: None,
        };
        self.packages.insert(root_name.clone(), root_state);
        self.path_to_name
            .insert(self.canonical_root.clone(), root_name.clone());
        self.enqueue(root_name);

        while let Some(name) = self.queue.pop_front() {
            self.queued.remove(&name);
            self.process_package(&name);
        }

        let collected = self.collect_constraints();
        let conflicts = self.find_conflicts(&collected);
        let settled = constraints_equal(&collected, self.input_constraints);
        if !conflicts.is_empty() && !settled {
            return Ok(PassOutcome::Retry(collected));
        }

        let mut diagnostics = self.diagnostics.clone();
        diagnostics.sort_by_key(|d| (d.code.as_ref().map(|c| c.0), d.message.clone()));
        diagnostics.dedup_by_key(|d| (d.code.as_ref().map(|c| c.0), d.message.clone()));
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        if !conflicts.is_empty() {
            return Err(conflicts);
        }
        if !self.deferred_roots.is_empty() {
            let mut out = Vec::new();
            for (name, (old, new)) in &self.deferred_roots {
                out.push(
                    Diagnostic::error(format!(
                        "conflicting package `{name}` found at both `{}` and `{}`",
                        old.display(),
                        new.display()
                    ))
                    .with_code("E0204"),
                );
            }
            return Err(out);
        }
        self.finish_graph(collected)
    }

    fn enqueue(&mut self, name: String) {
        if self.queued.insert(name.clone()) {
            self.queue.push_back(name);
        }
    }

    fn add_diag(&mut self, diag: Diagnostic) {
        if !self
            .diagnostics
            .iter()
            .any(|d| d.code == diag.code && d.message == diag.message)
        {
            self.diagnostics.push(diag);
        }
    }

    fn load_content(
        &mut self,
        canonical_dir: &Path,
        chain: &[String],
    ) -> Result<Rc<PackageContent>, Vec<Diagnostic>> {
        if let Some(cached) = self.cache.get(canonical_dir) {
            return Ok(cached.clone());
        }
        let manifest_path = canonical_dir.join("slime.toml");
        let manifest_source = fs::read_to_string(&manifest_path).map_err(|e| {
            vec![
                Diagnostic::error(format!("cannot read {}: {e}", manifest_path.display()))
                    .with_code("E0201"),
            ]
        })?;
        let (manifest, warnings) =
            Manifest::parse_with_warnings(&manifest_source).map_err(|e| {
                let language = e.contains("requires Slime");
                let message = if language {
                    format!("{e} (dependency path: {})", chain.join(" -> "))
                } else {
                    e
                };
                vec![Diagnostic::error(message).with_code("E0201")]
            })?;
        let meta = manifest.package.clone().ok_or_else(|| {
            vec![
                Diagnostic::error(format!(
                    "{} is a virtual workspace manifest without `[package]`",
                    manifest_path.display()
                ))
                .with_code("E0201"),
            ]
        })?;
        if !meta.targets.contains(&self.resolver.target) {
            return Err(vec![Diagnostic::error(format!(
                "package `{}` does not support target `{}`",
                meta.name,
                self.resolver.target.as_str()
            ))
            .with_code("E0214")
            .with_help("choose a supported target or a compatible dependency version")]);
        }
        let entry_file = manifest.primary_entry(canonical_dir).ok_or_else(|| {
            vec![Diagnostic::error(format!(
                "package `{}` at `{}` has no entry `.slime` file",
                meta.name,
                canonical_dir.display()
            ))
            .with_code("E0201")]
        })?;
        let (sha256, mut sources, scan) = hash_sources(
            canonical_dir,
            Some(manifest_source.as_bytes()),
            true,
            self.resolver.overlay,
        )
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
        let entry_source = sources.remove(&entry_file).ok_or_else(|| {
            let path = entry_file.strip_prefix(canonical_dir).unwrap_or(&entry_file);
            vec![Diagnostic::error(format!(
                "entry `{}` is missing from the package digest for `{}`",
                path.display(),
                meta.name
            ))
            .with_code("E0201")
            .with_help("use a package-local .slime file with matching case outside hidden and target directories")]
        })?;
        let content = Rc::new(PackageContent {
            manifest,
            manifest_source,
            entry_file,
            entry_source,
            sources,
            sha256,
            warnings,
            native_inputs: scan.native_inputs,
            install_actions: scan.install_actions,
            symlinks: scan.symlinks,
        });
        self.cache.insert(canonical_dir.to_path_buf(), content.clone());
        Ok(content)
    }

    fn process_package(&mut self, name: &str) {
        let Some(pkg) = self.packages.get(name) else {
            return;
        };
        let content = pkg.content.clone();
        let chain = pkg.chain.clone();
        let requested = pkg.requested.clone();
        let parent_canonical = pkg.root.clone();
        let plan = plan_features(
            name,
            &content.manifest,
            self.resolver.target,
            &requested,
        );
        for diag in &plan.diagnostics {
            self.add_diag(diag.clone());
        }
        if let Some(pkg) = self.packages.get_mut(name) {
            pkg.enabled_features = plan.enabled.clone();
            pkg.activated_optional = plan.activated_optional.clone();
            pkg.dep_feature_requests = plan.dep_features.clone();
            pkg.feature_plan_signature = Some(plan.enabled.clone());
        }

        let active_specs = content.manifest.deps_for_target(self.resolver.target);
        let overrides = self.overrides.clone();
        let mut new_edges: BTreeMap<String, EdgeRecord> = BTreeMap::new();
        let mut removed_aliases = Vec::new();
        for (alias, base_spec) in &active_specs {
            if base_spec.optional && !plan.activated_optional.contains(alias) {
                removed_aliases.push(alias.clone());
                continue;
            }
            let override_spec = overrides.get(alias).cloned();
            let dep_feature_requests = plan
                .dep_features
                .get(alias)
                .cloned()
                .unwrap_or_default();
            if let Some(edge) = self.resolve_edge(
                name,
                &chain,
                &parent_canonical,
                alias,
                base_spec,
                override_spec.as_ref(),
                &dep_feature_requests,
            ) {
                if let Some(existing) = self
                    .packages
                    .get(name)
                    .and_then(|pkg| pkg.edges.get(alias))
                {
                    if existing.root != edge.root {
                        self.unstable = true;
                    }
                }
                new_edges.insert(
                    alias.clone(),
                    EdgeRecord {
                        dep_name: edge.dep_name,
                        root: edge.root,
                    },
                );
            }
        }
        if let Some(pkg) = self.packages.get_mut(name) {
            for alias in removed_aliases {
                pkg.edges.remove(&alias);
                pkg.deps.remove(&alias);
            }
            for (alias, edge) in new_edges {
                pkg.edges.insert(alias.clone(), edge.clone());
                pkg.deps.insert(alias, edge.dep_name);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_edge(
        &mut self,
        requester: &str,
        chain: &[String],
        parent_canonical: &Path,
        alias: &str,
        base_spec: &DepSpec,
        override_spec: Option<&(DepSpec, PathBuf)>,
        parent_dep_features: &BTreeSet<String>,
    ) -> Option<ResolvedEdge> {
        if override_spec.is_some() {
            self.used_overrides.insert(alias.to_owned());
        }
        let (source, source_base, override_req) = match override_spec {
            Some((spec, base)) => (&spec.source, base.clone(), spec.version.clone()),
            None => (&base_spec.source, parent_canonical.to_path_buf(), None),
        };
        let mut named_feature_requests: Vec<(String, FeatureRequest)> = Vec::new();
        for feature in &base_spec.features {
            named_feature_requests.push((
                feature.clone(),
                FeatureRequest {
                    requester: requester.to_owned(),
                    implicit_default: false,
                },
            ));
        }
        if let Some((spec, _)) = override_spec {
            for feature in &spec.features {
                named_feature_requests.push((
                    feature.clone(),
                    FeatureRequest {
                        requester: requester.to_owned(),
                        implicit_default: false,
                    },
                ));
            }
        }
        if base_spec.default_features {
            named_feature_requests.push((
                "default".to_owned(),
                FeatureRequest {
                    requester: requester.to_owned(),
                    implicit_default: true,
                },
            ));
        }
        for feature in parent_dep_features {
            named_feature_requests.push((
                feature.clone(),
                FeatureRequest {
                    requester: requester.to_owned(),
                    implicit_default: false,
                },
            ));
        }
        let base_constraints = |dep_name: &str| -> Vec<Constraint> {
            let mut out = Vec::new();
            if let Some(req) = &base_spec.version {
                out.push(Constraint {
                    requester: requester.to_owned(),
                    alias: alias.to_owned(),
                    requirement: req.to_string(),
                    chain: chain.to_vec(),
                });
            }
            let _ = dep_name;
            out
        };

        match source {
            DepSource::Path(path) => {
                let raw = source_base.join(path);
                let dep_canon = match canonicalize_dir(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        self.add_diag(
                            Diagnostic::error(format!(
                                "missing dependency `{alias}` required by `{requester}`: {e}"
                            ))
                            .with_code("E0202"),
                        );
                        return None;
                    }
                };
                let replacement = self
                    .resolver
                    .replacement
                    .filter(|r| r.installed == dep_canon);
                let dep_root = match replacement {
                    Some(r) => canonicalize_dir(r.candidate)
                        .unwrap_or_else(|_| r.candidate.to_path_buf()),
                    None => dep_canon.clone(),
                };
                let mut dep_chain = chain.to_vec();
                dep_chain.push(alias.to_owned());
                let content = match self.load_content(&dep_root, &dep_chain) {
                    Ok(c) => c,
                    Err(diags) => {
                        for d in diags {
                            self.add_diag(d);
                        }
                        return None;
                    }
                };
                let meta = content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .clone();
                let dep_name = meta.name.clone();
                let mut constraints = base_constraints(&dep_name);
                constraints.sort();
                constraints.dedup();
                self.push_constraints(requester, alias, &dep_name, &constraints);
                self.check_override_req(alias, &override_req, &meta.version, &dep_chain);
                if !self.ensure_package(
                    &dep_name,
                    &dep_root,
                    &content,
                    "path",
                    None,
                    &dep_chain,
                    false,
                ) {
                    return None;
                }
                self.request_dependency_features(&dep_name, &named_feature_requests);
                if replacement.is_none() && !direct_path(parent_canonical, &raw, &dep_canon) {
                    self.add_alias(&dep_name, raw.clone());
                }
                Some(ResolvedEdge {
                    dep_name,
                    root: dep_root,
                })
            }
            DepSource::Vendor(version) | DepSource::Registry { version, .. } => {
                let origin = if matches!(source, DepSource::Registry { .. }) {
                    "registry"
                } else {
                    "vendor"
                };
                let selector = self.resolver.vendor_root.join(alias);
                let raw = selector.join(version.to_string());
                let dep_canon = match canonicalize_dir(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        self.add_diag(
                            Diagnostic::error(format!(
                                "missing dependency `{alias}` required by `{requester}`: {e}"
                            ))
                            .with_code("E0202"),
                        );
                        return None;
                    }
                };
                if !self.available_versions.contains_key(alias) {
                    if let Ok(versions) = list_versions(&selector) {
                        self.available_versions.insert(alias.to_owned(), versions);
                    }
                }
                let replacement = self
                    .resolver
                    .replacement
                    .filter(|r| r.installed == dep_canon);
                let expected_version = replacement
                    .and_then(|r| r.proposed_pin)
                    .unwrap_or(version);
                let dep_root = match replacement {
                    Some(r) => canonicalize_dir(r.candidate)
                        .unwrap_or_else(|_| r.candidate.to_path_buf()),
                    None => dep_canon.clone(),
                };
                let mut dep_chain = chain.to_vec();
                dep_chain.push(alias.to_owned());
                let content = match self.load_content(&dep_root, &dep_chain) {
                    Ok(c) => c,
                    Err(diags) => {
                        for d in diags {
                            self.add_diag(d);
                        }
                        return None;
                    }
                };
                let meta = content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .clone();
                if meta.name != alias || meta.version != *expected_version {
                    self.add_diag(
                        Diagnostic::error(format!(
                            "vendor cache expected `{alias}@{expected_version}`, found `{}@{}`",
                            meta.name, meta.version
                        ))
                        .with_code("E0213"),
                    );
                    return None;
                }
                let mut constraints = base_constraints(alias);
                let exact_req = semver::VersionReq::parse(&format!("={expected_version}"))
                    .expect("exact requirement");
                constraints.push(Constraint {
                    requester: requester.to_owned(),
                    alias: alias.to_owned(),
                    requirement: exact_req.to_string(),
                    chain: chain.to_vec(),
                });
                constraints.sort();
                constraints.dedup();
                self.push_constraints(requester, alias, alias, &constraints);
                self.check_override_req(alias, &override_req, &meta.version, &dep_chain);
                if !self.ensure_package(
                    alias,
                    &dep_root,
                    &content,
                    origin,
                    None,
                    &dep_chain,
                    true,
                ) {
                    return None;
                }
                self.request_dependency_features(alias, &named_feature_requests);
                if replacement.is_none() && !direct_path(parent_canonical, &raw, &dep_canon) {
                    self.add_alias(alias, raw.clone());
                }
                Some(ResolvedEdge {
                    dep_name: alias.to_owned(),
                    root: dep_root,
                })
            }
            DepSource::VendorRange(req) | DepSource::RegistryRange { req, .. } => {
                let origin = if matches!(source, DepSource::RegistryRange { .. }) {
                    "registry"
                } else {
                    "vendor"
                };
                let selector = self.resolver.vendor_root.join(alias);
                if let Err(e) = canonicalize_dir(&selector) {
                    self.add_diag(
                        Diagnostic::error(format!(
                            "missing dependency `{alias}` required by `{requester}`: {e}"
                        ))
                        .with_code("E0202"),
                    );
                    return None;
                }
                let available = match list_versions(&selector) {
                    Ok(v) => v,
                    Err(e) => {
                        self.add_diag(
                            Diagnostic::error(format!(
                                "missing dependency `{alias}` required by `{requester}`: {e}"
                            ))
                            .with_code("E0202"),
                        );
                        return None;
                    }
                };
                self.available_versions.insert(alias.to_owned(), available.clone());
                self.range_packages.insert(alias.to_owned());
                if available.is_empty() {
                    self.add_diag(
                        Diagnostic::error(format!(
                            "missing dependency `{alias}` required by `{requester}`: no vendored versions under {}",
                            selector.display()
                        ))
                        .with_code("E0202"),
                    );
                    return None;
                }
                let mut constraints = base_constraints(alias);
                constraints.push(Constraint {
                    requester: requester.to_owned(),
                    alias: alias.to_owned(),
                    requirement: req.to_string(),
                    chain: chain.to_vec(),
                });
                constraints.sort();
                constraints.dedup();
                self.push_constraints(requester, alias, alias, &constraints);
                let known = self.known_constraints(alias);
                let selected = available
                    .iter()
                    .filter(|v| known.iter().all(|c| c.matches(v)))
                    .max()
                    .cloned();
                let Some(selected) = selected else {
                    self.unresolved = true;
                    return None;
                };
                let raw = selector.join(selected.to_string());
                let dep_canon = match canonicalize_dir(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        self.add_diag(
                            Diagnostic::error(format!(
                                "missing dependency `{alias}` required by `{requester}`: {e}"
                            ))
                            .with_code("E0202"),
                        );
                        return None;
                    }
                };
                let replacement = self
                    .resolver
                    .replacement
                    .filter(|r| r.installed == dep_canon);
                let dep_root = match replacement {
                    Some(r) => canonicalize_dir(r.candidate)
                        .unwrap_or_else(|_| r.candidate.to_path_buf()),
                    None => dep_canon.clone(),
                };
                let mut dep_chain = chain.to_vec();
                dep_chain.push(alias.to_owned());
                let content = match self.load_content(&dep_root, &dep_chain) {
                    Ok(c) => c,
                    Err(diags) => {
                        for d in diags {
                            self.add_diag(d);
                        }
                        return None;
                    }
                };
                let meta = content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .clone();
                if meta.name != alias || meta.version != selected {
                    self.add_diag(
                        Diagnostic::error(format!(
                            "vendor cache expected `{alias}@{selected}`, found `{}@{}`",
                            meta.name, meta.version
                        ))
                        .with_code("E0213"),
                    );
                    return None;
                }
                self.check_override_req(alias, &override_req, &meta.version, &dep_chain);
                if !self.ensure_package(
                    alias,
                    &dep_root,
                    &content,
                    origin,
                    None,
                    &dep_chain,
                    true,
                ) {
                    return None;
                }
                self.request_dependency_features(alias, &named_feature_requests);
                if replacement.is_none() && !direct_path(parent_canonical, &raw, &dep_canon) {
                    self.add_alias(alias, raw.clone());
                }
                Some(ResolvedEdge {
                    dep_name: alias.to_owned(),
                    root: dep_root,
                })
            }
            DepSource::Git { rev, .. } => {
                let selector = self.resolver.vendor_root.join(alias);
                let raw = selector.join(rev);
                let dep_canon = match canonicalize_dir(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        self.add_diag(
                            Diagnostic::error(format!(
                                "missing dependency `{alias}` required by `{requester}`: {e}"
                            ))
                            .with_code("E0202"),
                        );
                        return None;
                    }
                };
                let replacement = self
                    .resolver
                    .replacement
                    .filter(|r| r.installed == dep_canon);
                let dep_root = match replacement {
                    Some(r) => canonicalize_dir(r.candidate)
                        .unwrap_or_else(|_| r.candidate.to_path_buf()),
                    None => dep_canon.clone(),
                };
                let mut dep_chain = chain.to_vec();
                dep_chain.push(alias.to_owned());
                let content = match self.load_content(&dep_root, &dep_chain) {
                    Ok(c) => c,
                    Err(diags) => {
                        for d in diags {
                            self.add_diag(d);
                        }
                        return None;
                    }
                };
                let meta = content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .clone();
                if meta.name != alias {
                    self.add_diag(
                        Diagnostic::error(format!(
                            "git cache expected `{alias}@{rev}`, found `{}`",
                            meta.name
                        ))
                        .with_code("E0213"),
                    );
                    return None;
                }
                let mut constraints = base_constraints(alias);
                constraints.sort();
                constraints.dedup();
                self.push_constraints(requester, alias, alias, &constraints);
                self.check_override_req(alias, &override_req, &meta.version, &dep_chain);
                if !self.ensure_package(
                    alias,
                    &dep_root,
                    &content,
                    "git",
                    Some(rev.clone()),
                    &dep_chain,
                    false,
                ) {
                    return None;
                }
                self.request_dependency_features(alias, &named_feature_requests);
                if replacement.is_none() && !direct_path(parent_canonical, &raw, &dep_canon) {
                    self.add_alias(alias, raw.clone());
                }
                Some(ResolvedEdge {
                    dep_name: alias.to_owned(),
                    root: dep_root,
                })
            }
        }
    }

    fn check_override_req(
        &mut self,
        alias: &str,
        override_req: &Option<semver::VersionReq>,
        version: &semver::Version,
        chain: &[String],
    ) {
        if let Some(req) = override_req {
            if !req.matches(version) {
                self.add_diag(
                    Diagnostic::error(format!(
                        "override for `{alias}` requires `{req}`, but `{alias}` is {version} (dependency path: {})",
                        chain.join(" -> ")
                    ))
                    .with_code("E0213"),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_package(
        &mut self,
        dep_name: &str,
        dep_root: &Path,
        content: &Rc<PackageContent>,
        origin: &str,
        git_rev: Option<String>,
        chain: &[String],
        defer_version_conflict: bool,
    ) -> bool {
        if let Some(existing) = self.packages.get(dep_name) {
            if existing.root != dep_root {
                let old_version = existing
                    .content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .version
                    .clone();
                let new_version = content
                    .manifest
                    .package
                    .as_ref()
                    .expect("loaded package")
                    .version
                    .clone();
                if defer_version_conflict && old_version != new_version {
                    self.unstable = true;
                    self.deferred_roots
                        .entry(dep_name.to_owned())
                        .or_insert_with(|| (existing.root.clone(), dep_root.to_path_buf()));
                    return false;
                }
                self.add_diag(
                    Diagnostic::error(format!(
                        "conflicting package `{dep_name}` found at both `{}` and `{}`",
                        existing.root.display(),
                        dep_root.display()
                    ))
                    .with_code("E0204"),
                );
                return false;
            }
            return true;
        }
        if let Some(other) = self.path_to_name.get(dep_root) {
            if other != dep_name {
                let existing_root = self
                    .packages
                    .get(other)
                    .map(|p| p.root.display().to_string())
                    .unwrap_or_default();
                self.add_diag(
                    Diagnostic::error(format!(
                        "conflicting package `{dep_name}` found at both `{existing_root}` and `{}`",
                        dep_root.display()
                    ))
                    .with_code("E0204"),
                );
            }
            return false;
        }
        self.path_to_name
            .insert(dep_root.to_path_buf(), dep_name.to_owned());
        self.packages.insert(
            dep_name.to_owned(),
            PkgState {
                root: dep_root.to_path_buf(),
                content: content.clone(),
                origin: origin.to_owned(),
                git_rev,
                chain: chain.to_vec(),
                requested: BTreeMap::new(),
                enabled_features: BTreeSet::new(),
                activated_optional: BTreeSet::new(),
                dep_feature_requests: BTreeMap::new(),
                edges: BTreeMap::new(),
                deps: BTreeMap::new(),
                resolution_aliases: Vec::new(),
                feature_plan_signature: None,
            },
        );
        self.enqueue(dep_name.to_owned());
        true
    }

    fn request_dependency_features(
        &mut self,
        dep_name: &str,
        requests: &[(String, FeatureRequest)],
    ) -> bool {
        let Some(pkg) = self.packages.get_mut(dep_name) else {
            return false;
        };
        let mut changed = false;
        for (feature, request) in requests {
            let entry = pkg.requested.entry(feature.clone()).or_default();
            let was_empty = entry.is_empty();
            let previous_all_implicit =
                !entry.is_empty() && entry.iter().all(|r| r.implicit_default);
            if !entry.iter().any(|r| {
                r.requester == request.requester
                    && r.implicit_default == request.implicit_default
            }) {
                entry.push(request.clone());
            }
            if was_empty || (previous_all_implicit && !request.implicit_default) {
                changed = true;
            }
        }
        if changed {
            self.enqueue(dep_name.to_owned());
        }
        changed
    }

    fn push_constraints(
        &mut self,
        requester: &str,
        alias: &str,
        dep_name: &str,
        constraints: &[Constraint],
    ) {
        self.constraint_entries.insert(
            (requester.to_owned(), alias.to_owned()),
            (dep_name.to_owned(), constraints.to_vec()),
        );
    }

    fn collect_constraints(&self) -> BTreeMap<String, Vec<Constraint>> {
        let mut out: BTreeMap<String, Vec<Constraint>> = BTreeMap::new();
        for (dep_name, constraints) in self.constraint_entries.values() {
            out.entry(dep_name.clone())
                .or_default()
                .extend(constraints.iter().cloned());
        }
        for constraints in out.values_mut() {
            constraints.sort();
            constraints.dedup();
        }
        out
    }

    fn known_constraints(&self, name: &str) -> Vec<Constraint> {
        let mut out: Vec<Constraint> = self
            .input_constraints
            .get(name)
            .cloned()
            .unwrap_or_default();
        for (dep_name, constraints) in self.constraint_entries.values() {
            if dep_name == name {
                out.extend(constraints.iter().cloned());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn add_alias(&mut self, dep_name: &str, raw: PathBuf) {
        if let Some(pkg) = self.packages.get_mut(dep_name) {
            if !pkg.resolution_aliases.contains(&raw) {
                pkg.resolution_aliases.push(raw);
            }
        }
    }

    fn find_conflicts(&self, constraints: &BTreeMap<String, Vec<Constraint>>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for (name, reqs) in constraints {
            if reqs.is_empty() {
                continue;
            }
            let selected = self.packages.get(name);
            let mismatch = match selected {
                None => true,
                Some(pkg) => {
                    let version = &pkg
                        .content
                        .manifest
                        .package
                        .as_ref()
                        .expect("package")
                        .version;
                    reqs.iter().any(|c| !c.matches(version))
                }
            };
            let range_not_max = match (
                self.range_packages.contains(name),
                selected,
                self.available_versions.get(name),
            ) {
                (true, Some(pkg), Some(available)) => {
                    let version = &pkg
                        .content
                        .manifest
                        .package
                        .as_ref()
                        .expect("package")
                        .version;
                    if reqs.iter().all(|c| c.matches(version)) {
                        let max = available
                            .iter()
                            .filter(|v| reqs.iter().all(|c| c.matches(v)))
                            .max();
                        max != Some(version)
                    } else {
                        true
                    }
                }
                _ => false,
            };
            if mismatch || range_not_max {
                let mut detail = Vec::new();
                for c in reqs {
                    detail.push(format!(
                        "`{}` requires `{}` (via {})",
                        c.requester,
                        c.requirement,
                        c.chain.join(" -> ")
                    ));
                }
                let available = self
                    .available_versions
                    .get(name)
                    .map(|versions| {
                        versions
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .or_else(|| {
                        selected.map(|pkg| {
                            pkg.content
                                .manifest
                                .package
                                .as_ref()
                                .expect("package")
                                .version
                                .to_string()
                        })
                    })
                    .unwrap_or_else(|| "none".to_owned());
                out.push(
                    Diagnostic::error(format!(
                        "version conflict for package `{name}`: available [{available}]; {}",
                        detail.join("; ")
                    ))
                    .with_code("E0213")
                    .with_help(
                        "choose compatible version requirements, override one requester, or vendor a matching release",
                    ),
                );
            }
        }
        out
    }

    fn finish_graph(
        &mut self,
        _constraints: BTreeMap<String, Vec<Constraint>>,
    ) -> Result<PassOutcome, Vec<Diagnostic>> {
        let root_name = self.root_name.clone().expect("root resolved");
        let mut packages: BTreeMap<String, ResolvedPackage> = BTreeMap::new();
        let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut warnings = Vec::new();
        for (name, state) in &self.packages {
            let meta = state
                .content
                .manifest
                .package
                .as_ref()
                .expect("package");
            let mut deps: Vec<String> = state.deps.values().cloned().collect();
            deps.sort();
            deps.dedup();
            edges.insert(name.clone(), deps.clone());
            for message in &state.content.warnings {
                warnings.push(Diagnostic::warning(format!(
                    "{}: {message}",
                    state.root.join("slime.toml").display()
                )));
            }
            packages.insert(
                name.clone(),
                ResolvedPackage {
                    name: name.clone(),
                    version: meta.version.to_string(),
                    root: state.root.clone(),
                    resolution_aliases: state.resolution_aliases.clone(),
                    manifest: state.content.manifest.clone(),
                    manifest_source: state.content.manifest_source.clone().into(),
                    entry_file: state.content.entry_file.clone(),
                    entry_source: state.content.entry_source.clone(),
                    sources: std::sync::Arc::new(state.content.sources.clone()),
                    sha256: state.content.sha256.clone(),
                    git_rev: state.git_rev.clone(),
                    origin: state.origin.clone(),
                    enabled_features: state.enabled_features.clone(),
                    direct_capabilities: BTreeSet::new(),
                    extern_c_symbols: 0,
                    raw_ptr_uses: 0,
                    forall_test_count: 0,
                    deps: state.deps.clone(),
                    public_items: BTreeSet::new(),
                    public_symbols: BTreeMap::new(),
                    private_items: BTreeSet::new(),
                    imports: Vec::new(),
                    native_inputs: state.content.native_inputs.clone(),
                    install_actions: state.content.install_actions.clone(),
                    symlinks: state.content.symlinks.clone(),
                },
            );
        }
        for key in self.overrides.keys() {
            if !self.used_overrides.contains(key) {
                warnings.push(Diagnostic::warning(format!(
                    "override for `{key}` did not match any dependency"
                )));
            }
        }
        if let Some(cycle) = find_shortest_cycle(&edges) {
            return Err(vec![
                Diagnostic::error(format!(
                    "cyclic package dependency detected: {}",
                    cycle.join(" -> ")
                ))
                .with_code("E0212"),
            ]);
        }
        if self.root_dir != self.canonical_root {
            packages
                .get_mut(&root_name)
                .expect("resolved root")
                .resolution_aliases
                .push(self.root_dir.clone());
        }
        let topo_order = topo_sort(&edges);
        Ok(PassOutcome::Finished(PackageGraph {
            target: self.resolver.target,
            root_name,
            packages,
            topo_order,
            warnings,
        }))
    }
}

struct FeaturePlanner<'a> {
    package: &'a str,
    manifest: &'a Manifest,
    deps: &'a BTreeMap<String, DepSpec>,
    target: TargetKind,
    optional_aliases: BTreeSet<&'a str>,
    plan: FeaturePlan,
    queue: VecDeque<String>,
    origins: BTreeMap<String, Vec<String>>,
}

impl<'a> FeaturePlanner<'a> {
    fn activate(&mut self, feature: &str, origin: &str) {
        if self.manifest.features.contains_key(feature) {
            if self.plan.enabled.insert(feature.to_owned()) {
                self.queue.push_back(feature.to_owned());
            }
            let entries = self.origins.entry(feature.to_owned()).or_default();
            if !entries.iter().any(|e| e == origin) {
                entries.push(origin.to_owned());
            }
            return;
        }
        if self.optional_aliases.contains(feature)
            || self.deps.get(feature).is_some_and(|spec| spec.optional)
        {
            self.plan.enabled.insert(feature.to_owned());
            self.plan.activated_optional.insert(feature.to_owned());
            let entries = self.origins.entry(feature.to_owned()).or_default();
            if !entries.iter().any(|e| e == origin) {
                entries.push(origin.to_owned());
            }
            return;
        }
        if feature != "default" {
            self.plan.diagnostics.push(
                Diagnostic::error(format!(
                    "package `{}` has no feature `{feature}` requested by {origin}",
                    self.package
                ))
                .with_code("E0213")
                .with_help("declare it under `[features]` in slime.toml or remove the request"),
            );
        }
    }

    fn run(mut self, requested: &BTreeMap<String, Vec<FeatureRequest>>) -> FeaturePlan {
        for (feature, requests) in requested {
            if feature == "default"
                && !self.manifest.features.contains_key("default")
                && requests.iter().all(|r| r.implicit_default)
            {
                continue;
            }
            let names: Vec<&str> = requests.iter().map(|r| r.requester.as_str()).collect();
            let origin = format!("feature `{feature}` requested by {}", names.join(", "));
            self.activate(feature, &origin);
        }
        while let Some(feature) = self.queue.pop_front() {
            let Some(spec) = self.manifest.features.get(&feature) else {
                continue;
            };
            for token in &spec.enables {
                if let Some(dep_name) = token.strip_prefix("dep:") {
                    if self.optional_aliases.contains(dep_name)
                        || self.deps.get(dep_name).is_some_and(|d| d.optional)
                    {
                        self.plan.activated_optional.insert(dep_name.to_owned());
                    } else {
                        self.plan.diagnostics.push(
                            Diagnostic::error(format!(
                                "feature `{feature}` of package `{}` enables `{token}`, but `{dep_name}` is not an optional dependency for target `{}`",
                                self.package, self.target_name()
                            ))
                            .with_code("E0213"),
                        );
                    }
                } else if let Some((dep, child)) = token.split_once('/') {
                    if self.deps.contains_key(dep) {
                        if self.deps.get(dep).is_some_and(|d| d.optional) {
                            self.plan.activated_optional.insert(dep.to_owned());
                        }
                        self.plan
                            .dep_features
                            .entry(dep.to_owned())
                            .or_default()
                            .insert(child.to_owned());
                    } else {
                        self.plan.diagnostics.push(
                            Diagnostic::error(format!(
                                "feature `{feature}` of package `{}` enables feature `{token}`, but dependency `{dep}` is not declared for target `{}`",
                                self.package, self.target_name()
                            ))
                            .with_code("E0213"),
                        );
                    }
                } else {
                    let origin = format!("feature `{feature}`");
                    let token = token.clone();
                    self.activate(&token, &origin);
                }
            }
        }
        let mut conflicts: BTreeSet<(String, String)> = BTreeSet::new();
        for feature in &self.plan.enabled {
            if let Some(spec) = self.manifest.features.get(feature) {
                for other in &spec.conflicts {
                    if self.plan.enabled.contains(other) && other != feature {
                        let pair = if feature < other {
                            (feature.clone(), other.clone())
                        } else {
                            (other.clone(), feature.clone())
                        };
                        conflicts.insert(pair);
                    }
                }
            }
        }
        for (a, b) in conflicts {
            let mut detail = Vec::new();
            for feature in [&a, &b] {
                if let Some(origins) = self.origins.get(feature) {
                    detail.push(format!("`{feature}` by {}", origins.join(", ")));
                } else {
                    detail.push(format!("`{feature}`"));
                }
            }
            self.plan.diagnostics.push(
                Diagnostic::error(format!(
                    "mutually exclusive features `{a}` and `{b}` are both enabled for package `{}` ({})",
                    self.package,
                    detail.join("; ")
                ))
                .with_code("E0213")
                .with_help(format!(
                    "enable only one of `{a}` or `{b}` in the dependency or root feature selection"
                )),
            );
        }
        self.plan
    }

    fn target_name(&self) -> String {
        self.target.as_str().to_owned()
    }
}

fn plan_features(
    package: &str,
    manifest: &Manifest,
    target: TargetKind,
    requested: &BTreeMap<String, Vec<FeatureRequest>>,
) -> FeaturePlan {
    let deps = manifest.deps_for_target(target);
    let optional_aliases: BTreeSet<&str> = deps
        .iter()
        .filter(|(_, spec)| spec.optional)
        .map(|(alias, _)| alias.as_str())
        .collect();
    let planner = FeaturePlanner {
        package,
        manifest,
        deps: &deps,
        target,
        optional_aliases,
        plan: FeaturePlan::default(),
        queue: VecDeque::new(),
        origins: BTreeMap::new(),
    };
    planner.run(requested)
}

pub(crate) fn plan_features_for_manifest(
    package: &str,
    manifest: &Manifest,
    target: TargetKind,
    features: &[String],
) -> FeaturePlan {
    let mut requested: BTreeMap<String, Vec<FeatureRequest>> = BTreeMap::new();
    for feature in features {
        requested
            .entry(feature.clone())
            .or_default()
            .push(FeatureRequest {
                requester: "root".to_owned(),
                implicit_default: false,
            });
    }
    plan_features(package, manifest, target, &requested)
}
struct Resolver<'a> {
    overlay: Option<(&'a Path, &'a str)>,
    replacement: Option<Replacement<'a>>,
    vendor_root: PathBuf,
    target: TargetKind,
}

fn constraints_equal(
    a: &BTreeMap<String, Vec<Constraint>>,
    b: &BTreeMap<String, Vec<Constraint>>,
) -> bool {
    a == b
}

fn list_versions(dir: &Path) -> Result<Vec<semver::Version>, String> {
    let mut versions = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("cannot read vendor directory `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read vendor entry in `{}`: {e}", dir.display()))?;
        if !entry
            .file_type()
            .map_err(|e| format!("cannot inspect vendor entry: {e}"))?
            .is_dir()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Ok(version) = name.parse::<semver::Version>() {
            versions.push(version);
        }
    }
    versions.sort();
    Ok(versions)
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
