//! Multi-package workspace integration connecting `slime-pkg` to incremental [`SlimeDb`].
//!
//! Tracks per-package **public interface hashes** (from [`PackageInterface::from_hir`],
//! covering exported signatures, effects, `@no_alloc`, `@export`, public types, and target)
//! separately from **private body hashes** so private-body edits never invalidate downstream
//! packages, while public signature/effect/visibility edits deterministically recheck
//! affected consumers. Unsaved editor buffers (`update_overlay`) stay strictly in memory.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{DefHash, HirModule};
use slime_pkg::{
    resolve_package_graph, ImportDecl, Manifest, OverlayBindings, PackageGraph, ResolvedPackage,
    TargetKind,
};

use crate::db::{SlimeDb, UpdateReport};
use crate::hash::compute_package_projections;
use crate::index::{CompletionCollector, CompletionItem, CompletionKind, HoverInfo, Location};

type DepProjMap = BTreeMap<String, BTreeSet<String>>;
type ItemDepProjMap = BTreeMap<usize, DepProjMap>;
type CollectedDepProjections = (DepProjMap, DepProjMap, ItemDepProjMap, BTreeSet<String>, usize);

/// Detailed incremental invalidation report for a workspace/package file edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageUpdateReport {
    /// Canonical package name containing the edited file (if tracked).
    pub package: Option<String>,
    /// File ID inside [`SlimeDb`].
    pub file: FileId,
    /// Underlying single-file incremental report.
    pub file_report: UpdateReport,
    /// True iff at least one public projection (signature, field, variant, effect, visibility) changed.
    pub pub_iface_changed: bool,
    /// Exact fine-grained public projection keys that changed in this edit.
    pub changed_projections: Vec<String>,
    /// True iff private/implementation body hash changed while public interface stayed identical.
    pub private_body_changed: bool,
    /// Downstream packages invalidated and rechecked because they reference a changed projection.
    pub invalidated_dependents: Vec<String>,
    /// Downstream packages safely reused (private body edit OR only unrelated public symbols/fields changed).
    pub reused_dependents: Vec<String>,
    /// Active compilation target.
    pub target: TargetKind,
}

/// Snapshot of one loaded package inside [`WorkspaceState`].
#[derive(Clone, Debug)]
pub struct LoadedPackage {
    // Immutable package-local files used by the same resolver as the batch compiler.
    snapshot: ResolvedPackage,
    /// Canonical package name.
    pub name: String,
    /// Package semantic version.
    pub version: String,
    /// Canonical filesystem root directory.
    pub root: PathBuf,
    /// Canonical entry `.slime` file path.
    pub entry_file: PathBuf,
    /// Active dependency edges (`dep_alias -> canonical_dep_name`).
    pub deps: BTreeMap<String, String>,
    /// Current public interface hash (combined from `pub_projections`; zero JSON serialization).
    pub pub_iface_hash: DefHash,
    /// Fine-grained public projection hashes (`fn:...`, `struct_meta:...`, `struct_shape:...`,
    /// `field:S.f`, `enum_meta:...`, `enum_variants:...`, `variant:E.V`, `const:...`, `type:...`,
    /// `trait:...`, `vis:<item>`, `exports:glob`).
    pub pub_projections: BTreeMap<String, DefHash>,
    /// Public item key -> named types exposed in its signature for transitive projection propagation.
    pub exposed_types: BTreeMap<String, BTreeSet<String>>,
    /// Fine-grained dependency projection keys consumed by this package (`dep_pkg -> keys`).
    pub used_dep_projections: BTreeMap<String, BTreeSet<String>>,
    /// Per-item dep projections keyed by AST item index (only non-empty entries stored) for O(1) collision-free updates.
    item_dep_projections: ItemDepProjMap,
    /// Number of top-level AST items matching `item_dep_projections`.
    item_count: usize,
    /// Import-statement-level dep projections shared across all items in the file.
    base_dep_projections: BTreeMap<String, BTreeSet<String>>,
    /// True if this package imports `dep_pkg.*` (glob import).
    pub glob_imports: BTreeSet<String>,
    /// Current semantic body hash (full file fingerprints).
    pub body_hash: DefHash,
    /// Live public top-level item names.
    pub public_items: BTreeSet<String>,
    /// Live private top-level item names.
    pub private_items: BTreeSet<String>,
    /// Live parsed `use` imports.
    pub imports: Vec<ImportDecl>,
    /// True if this package's entry AST contains no local `mod` declarations.
    single_file_pkg: bool,
    /// Local struct/enum names cached to avoid scanning all items per leaf edit.
    local_types: BTreeSet<String>,
    /// Latest cross-package diagnostics (missing imports, private access, arity mismatches).
    pub cross_diagnostics: Vec<Diagnostic>,
}

impl LoadedPackage {
    /// Digest of the manifest and all source files at workspace load time.
    /// Include live overlay contents separately in any cache key.
    pub fn snapshot_digest(&self) -> &str {
        &self.snapshot.sha256
    }
}

/// Multi-package workspace graph stored inside [`SlimeDb`].
#[derive(Clone, Debug, Default)]
pub struct WorkspaceState {
    /// Workspace root directory.
    pub root_dir: PathBuf,
    /// Selected compilation target.
    pub target: TargetKind,
    /// Packages keyed by canonical package name.
    pub packages: BTreeMap<String, LoadedPackage>,
    /// Reverse dependency map (`dep_pkg -> dependent_pkgs`).
    pub rev_deps: BTreeMap<String, BTreeSet<String>>,
    /// Map from canonical entry path string -> package name.
    pub path_to_pkg: BTreeMap<String, String>,
    /// Optional workspace-level graph load diagnostics.
    pub graph_diagnostics: Vec<Diagnostic>,
    /// Unsaved in-memory overlay file paths.
    pub overlays: BTreeSet<String>,
    /// Total cross-package rechecks executed (useful for incremental verification).
    pub cross_checks_run: u64,
}

/// Combined diagnostics record for one package file.
#[derive(Clone, Debug)]
pub struct PackageDiagnostics {
    /// Package name.
    pub package: String,
    /// Entry file path string.
    pub path: String,
    /// File ID in [`SlimeDb`].
    pub file: FileId,
    /// All syntax, HIR, semantic, and cross-package diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

impl SlimeDb {
    /// Loads a package (directory or `slime.toml` path) and its transitive dependencies into [`SlimeDb`].
    pub fn load_package(
        &mut self,
        manifest_or_dir: &Path,
        target: TargetKind,
    ) -> Result<Vec<String>, Vec<Diagnostic>> {
        let dir = normalize_pkg_dir(manifest_or_dir);
        let graph = resolve_package_graph(&dir, target)?;

        Ok(self.install_graphs(dir, target, vec![graph]))
    }

    fn install_graphs(
        &mut self,
        dir: PathBuf,
        target: TargetKind,
        graphs: Vec<PackageGraph>,
    ) -> Vec<String> {
        // Resolve all graphs before changing the live database. A failed
        // reload must not discard unsaved edits or mix two target layouts.
        let mut overlays = Vec::new();
        let mut ws = WorkspaceState {
            root_dir: dir,
            target,
            ..WorkspaceState::default()
        };
        let mut loaded = Vec::new();
        let mut seen_pkgs = BTreeSet::new();
        struct PkgTask<'a> {
            rp: &'a slime_pkg::ResolvedPackage,
            entry: String,
            text: String,
            has_overlay: bool,
            fresh_fid: Option<FileId>,
        }
        let mut tasks = Vec::new();
        for graph in &graphs {
            for pkg_name in &graph.topo_order {
                if !seen_pkgs.insert(pkg_name.clone()) {
                    continue;
                }
                let rp = &graph.packages[pkg_name];
                let entry = canonical_path_string(&rp.entry_file);
                let source = self.workspace.as_ref()
                    .filter(|old| old.overlays.contains(&entry))
                    .and_then(|_| self.file_id(&entry))
                    .and_then(|file| self.source(file))
                    .map(str::to_owned);
                let has_overlay = source.is_some();
                let text = source.unwrap_or_else(|| rp.entry_source.clone());
                let fresh_fid = self.alloc_fresh_file_id(&entry);
                tasks.push(PkgTask {
                    rp,
                    entry,
                    text,
                    has_overlay,
                    fresh_fid,
                });
            }
        }
        let build_fresh = |task: &PkgTask<'_>, fid: FileId| {
            let mut local = SlimeDb::new_isolated_at(fid);
            let report = local.set_file_with_edition(
                task.entry.clone(),
                task.text.as_str(),
                target,
                task.rp.edition(),
            );
            debug_assert_eq!(report.file, fid);
            let (pub_hash, pub_projections, exposed_types, body_hash) =
                local.compute_pkg_hashes(target, fid, &task.rp.public_items);
            let (
                used_dep_projections,
                base_dep_projections,
                item_dep_projections,
                glob_imports,
                item_count,
            ) = local.collect_dep_projections(fid, &task.rp.deps, &task.rp.imports);
            let (single_file_pkg, local_types) = local
                .syntax_ast(fid)
                .map(|ast| {
                    let mut has_mod = false;
                    let mut types = BTreeSet::new();
                    for i in &ast.items {
                        match &i.kind {
                            slime_syntax::ast::ItemKind::Mod(_) => has_mod = true,
                            slime_syntax::ast::ItemKind::Struct(s) => {
                                types.insert(s.name.name.clone());
                            }
                            slime_syntax::ast::ItemKind::Enum(e) => {
                                types.insert(e.name.name.clone());
                            }
                            _ => {}
                        }
                    }
                    (!has_mod, types)
                })
                .unwrap_or((false, BTreeSet::new()));
            (
                local,
                (pub_hash, pub_projections, exposed_types, body_hash),
                (
                    used_dep_projections,
                    base_dep_projections,
                    item_dep_projections,
                    glob_imports,
                    item_count,
                ),
                (single_file_pkg, local_types),
            )
        };
        let fresh_indices: Vec<usize> = tasks
            .iter()
            .enumerate()
            .filter_map(|(idx, t)| t.fresh_fid.map(|_| idx))
            .collect();
        let workers = self.worker_count().min(fresh_indices.len()).max(1);
        let mut built_fresh: Vec<(usize, _)> = if workers > 1 && fresh_indices.len() > 1 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let tasks_ref = &tasks;
            let indices_ref = &fresh_indices;
            let mut results = Vec::with_capacity(fresh_indices.len());
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|_| {
                        std::thread::Builder::new()
                            .stack_size(16 * 1024 * 1024)
                            .spawn_scoped(scope, || {
                                let mut chunk = Vec::new();
                                loop {
                                    let slot = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    let Some(&idx) = indices_ref.get(slot) else {
                                        break;
                                    };
                                    let task = &tasks_ref[idx];
                                    let fid = task.fresh_fid.expect("fresh fid");
                                    chunk.push((idx, build_fresh(task, fid)));
                                }
                                chunk
                            })
                            .expect("spawn parallel package check worker")
                    })
                    .collect();
                for h in handles {
                    results.extend(h.join().expect("parallel package check thread panicked"));
                }
            });
            results.sort_by_key(|(idx, _)| *idx);
            results
        } else {
            fresh_indices
                .iter()
                .map(|&idx| {
                    let task = &tasks[idx];
                    let fid = task.fresh_fid.expect("fresh fid");
                    (idx, build_fresh(task, fid))
                })
                .collect()
        };
        let mut fresh_iter = built_fresh.drain(..).peekable();
        for (idx, task) in tasks.into_iter().enumerate() {
            let rp = task.rp;
            if task.has_overlay {
                overlays.push((rp.entry_file.clone(), task.text.clone()));
            }
            let (
                (pub_hash, pub_projections, exposed_types, body_hash),
                (
                    used_dep_projections,
                    base_dep_projections,
                    item_dep_projections,
                    glob_imports,
                    item_count,
                ),
                (single_file_pkg, local_types),
            ) = if let Some(fid) = task.fresh_fid {
                let (built_idx, (local, hashes, deps_info, ast_info)) =
                    fresh_iter.next().expect("matching built fresh package");
                debug_assert_eq!(built_idx, idx);
                self.merge_isolated_file(fid, local);
                (hashes, deps_info, ast_info)
            } else {
                let report = self.set_file_with_edition(
                    task.entry.clone(),
                    task.text.as_str(),
                    target,
                    rp.edition(),
                );
                let hashes = self.compute_pkg_hashes(target, report.file, &rp.public_items);
                let deps_info = self.collect_dep_projections(report.file, &rp.deps, &rp.imports);
                let ast_info = self
                    .syntax_ast(report.file)
                    .map(|ast| {
                        let mut has_mod = false;
                        let mut types = BTreeSet::new();
                        for i in &ast.items {
                            match &i.kind {
                                slime_syntax::ast::ItemKind::Mod(_) => has_mod = true,
                                slime_syntax::ast::ItemKind::Struct(s) => {
                                    types.insert(s.name.name.clone());
                                }
                                slime_syntax::ast::ItemKind::Enum(e) => {
                                    types.insert(e.name.name.clone());
                                }
                                _ => {}
                            }
                        }
                        (!has_mod, types)
                    })
                    .unwrap_or((false, BTreeSet::new()));
                (hashes, deps_info, ast_info)
            };
            ws.path_to_pkg.insert(task.entry, rp.name.clone());
            for dep in rp.deps.values() {
                ws.rev_deps.entry(dep.clone()).or_default().insert(rp.name.clone());
            }
            ws.packages.insert(
                rp.name.clone(),
                LoadedPackage {
                    snapshot: rp.clone(),
                    name: rp.name.clone(),
                    version: rp.version.clone(),
                    root: rp.root.clone(),
                    entry_file: rp.entry_file.clone(),
                    deps: rp.deps.clone(),
                    pub_iface_hash: pub_hash,
                    pub_projections,
                    exposed_types,
                    used_dep_projections,
                    item_dep_projections,
                    item_count,
                    base_dep_projections,
                    glob_imports,
                    body_hash,
                    public_items: rp.public_items.clone(),
                    private_items: rp.private_items.clone(),
                    imports: rp.imports.clone(),
                    single_file_pkg,
                    local_types,
                    cross_diagnostics: Vec::new(),
                },
            );
            loaded.push(rp.name.clone());
        }
        self.workspace = Some(ws);
        for (path, text) in overlays {
            self.update_overlay(&path, text);
        }
        self.recheck_cross_pkg_set(&loaded);
        loaded
    }

    /// Loads either a virtual `[workspace]` root or a single package directory containing `slime.toml`.
    pub fn load_workspace(
        &mut self,
        root_dir: &Path,
        target: TargetKind,
    ) -> Result<Vec<String>, Vec<Diagnostic>> {
        let dir = normalize_pkg_dir(root_dir);
        let manifest_path = dir.join("slime.toml");
        let manifest = Manifest::load(&manifest_path)
            .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;

        if manifest.workspace_members.is_empty() {
            return self.load_package(&dir, target);
        }

        // Collect member manifests once so roots are resolved before dependencies
        // they already validate cleanly, avoiding repeated parsing of shared packages
        // (e.g. a 4-member chain parsing the base crate 4 times).
        let member_dirs: Vec<PathBuf> = manifest
            .workspace_members
            .iter()
            .map(|m| normalize_pkg_dir(&dir.join(m)))
            .collect();
        let member_set: BTreeSet<PathBuf> = member_dirs.iter().cloned().collect();
        let mut depended_on: BTreeSet<PathBuf> = BTreeSet::new();
        for mdir in &member_dirs {
            if let Ok(m) = Manifest::load(&mdir.join("slime.toml")) {
                for spec in m
                    .dependencies
                    .values()
                    .chain(m.target_dependencies.values().flat_map(|t| t.values()))
                {
                    if let slime_pkg::DepSource::Path(p) = &spec.source {
                        let dep_dir = normalize_pkg_dir(&mdir.join(p));
                        if member_set.contains(&dep_dir) {
                            depended_on.insert(dep_dir);
                        }
                    }
                }
            }
        }
        let (roots, others): (Vec<PathBuf>, Vec<PathBuf>) = member_dirs
            .into_iter()
            .partition(|d| !depended_on.contains(d));
        let workers = self.worker_count();
        let resolve_batch = |batch: &[PathBuf]| -> Vec<Result<PackageGraph, Vec<Diagnostic>>> {
            if workers > 1 && batch.len() > 1 {
                let n = workers.min(batch.len());
                let next = std::sync::atomic::AtomicUsize::new(0);
                let mut out: Vec<(usize, Result<PackageGraph, Vec<Diagnostic>>)> =
                    Vec::with_capacity(batch.len());
                std::thread::scope(|scope| {
                    let handles: Vec<_> = (0..n)
                        .map(|_| {
                            std::thread::Builder::new()
                                .stack_size(16 * 1024 * 1024)
                                .spawn_scoped(scope, || {
                                    let mut chunk = Vec::new();
                                    loop {
                                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        let Some(mdir) = batch.get(idx) else {
                                            break;
                                        };
                                        chunk.push((idx, resolve_package_graph(mdir, target)));
                                    }
                                    chunk
                                })
                                .expect("spawn parallel package graph worker")
                        })
                        .collect();
                    for h in handles {
                        out.extend(h.join().expect("parallel package graph resolve panicked"));
                    }
                });
                out.sort_by_key(|(idx, _)| *idx);
                out.into_iter().map(|(_, r)| r).collect()
            } else {
                batch.iter().map(|d| resolve_package_graph(d, target)).collect()
            }
        };

        let mut graphs = Vec::new();
        let mut subsumed_roots: BTreeSet<PathBuf> = BTreeSet::new();
        let mut all_errors: Vec<Diagnostic> = Vec::new();
        let mut seen_errs: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        let record_res = |res: Result<PackageGraph, Vec<Diagnostic>>,
                          graphs: &mut Vec<PackageGraph>,
                          subsumed_roots: &mut BTreeSet<PathBuf>,
                          all_errors: &mut Vec<Diagnostic>,
                          seen_errs: &mut BTreeSet<(Option<String>, String)>| match res {
            Ok(g) => {
                if g.packages
                    .values()
                    .all(|p| p.enabled_features.is_empty() && p.manifest.overrides.is_empty())
                {
                    for p in g.packages.values() {
                        subsumed_roots.insert(p.root.clone());
                    }
                }
                graphs.push(g);
            }
            Err(errs) => {
                for e in errs {
                    let key = (e.code.map(|c| c.as_str().to_string()), e.message.clone());
                    if seen_errs.insert(key) {
                        all_errors.push(e);
                    }
                }
            }
        };
        for res in resolve_batch(&roots) {
            record_res(res, &mut graphs, &mut subsumed_roots, &mut all_errors, &mut seen_errs);
        }
        let remaining: Vec<PathBuf> = others
            .into_iter()
            .filter(|d| !subsumed_roots.contains(d))
            .collect();
        for res in resolve_batch(&remaining) {
            record_res(res, &mut graphs, &mut subsumed_roots, &mut all_errors, &mut seen_errs);
        }
        if !all_errors.is_empty() {
            return Err(all_errors);
        }

        Ok(self.install_graphs(dir, target, graphs))
    }

    /// Updates a file strictly in memory (unsaved editor overlay) and incrementally propagates
    /// cross-package invalidation only when its public interface hash changes.
    pub fn update_overlay(
        &mut self,
        path: &Path,
        text: impl Into<String>,
    ) -> PackageUpdateReport {
        let key = canonical_path_string(path);
        let target = self.workspace.as_ref().map(|ws| ws.target).unwrap_or_default();
        let package = self.workspace.as_ref().and_then(|ws| {
            let name = ws.path_to_pkg.get(&key)?;
            Some((name.clone(), ws.packages[name].snapshot.edition()))
        });
        let edition = package.as_ref().map(|(_, edition)| *edition).unwrap_or_default();
        let file_report = self.set_file_with_edition(key.clone(), text, target, edition);
        let fid = file_report.file;

        let Some((pkg_name, _)) = package else {
            return PackageUpdateReport {
                package: None,
                file: fid,
                file_report,
                pub_iface_changed: false,
                changed_projections: Vec::new(),
                private_body_changed: false,
                invalidated_dependents: Vec::new(),
                reused_dependents: Vec::new(),
                target,
            };
        };

        // Borrow the package tables throughout analysis. Private edits and
        // trivia need neither an owned import graph nor a second source copy.
        let pkg = &self.workspace.as_ref().expect("tracked workspace").packages[&pkg_name];
        let prev_clean = pkg.cross_diagnostics.is_empty();
        let pkg_deps = &pkg.deps;
        let cached_imports = &pkg.imports;
        let file_clean_for_skip = !self.has_diagnostics(fid)
            || (!file_report.check_skipped
                && self
                    .last_reparse_items(fid)
                    .is_some_and(|(s, e)| self.has_clean_range(fid, s..e)))
            || (file_report.check_skipped
                && self.syntax_ast(fid).is_some()
                && self.hir(fid).is_some_and(|h| h.diagnostics.is_empty()));
        let can_skip_pkg_resolve = prev_clean
            && !file_report.config_changed
            && !file_report.target_changed
            && file_report.changed_sigs.is_empty()
            && file_clean_for_skip
            && (file_report.check_skipped
                || file_report.changed_bodies.iter().all(|k| {
                    !pkg.public_items.contains(k.strip_prefix("fn:").unwrap_or(k))
                }));
        if can_skip_pkg_resolve {
            let new_body_hash = self.file_combined_hash(fid).unwrap_or(DefHash(0));
            let same_item_count = self
                .syntax_ast(fid)
                .is_some_and(|ast| ast.items.len() == pkg.item_count);
            let incremental_item_range = (same_item_count
                && !file_report.check_skipped
                && !cached_imports.is_empty()
                && file_report.changed_bodies.len() <= 8)
                .then(|| self.last_reparse_items(fid))
                .flatten();
            let updated_items = if let Some((start, end)) = incremental_item_range {
                self.collect_item_range_dep_projections(
                    fid,
                    pkg_deps,
                    cached_imports,
                    &pkg.local_types,
                    start..end,
                )
            } else {
                None
            };
            let new_dep_projs = if !file_report.check_skipped
                && !cached_imports.is_empty()
                && updated_items.is_none()
            {
                Some(self.collect_dep_projections(fid, pkg_deps, cached_imports))
            } else {
                None
            };
            let Some(ws) = self.workspace.as_mut() else {
                return PackageUpdateReport {
                    package: None,
                    file: fid,
                    file_report,
                    pub_iface_changed: false,
                    changed_projections: Vec::new(),
                    private_body_changed: false,
                    invalidated_dependents: Vec::new(),
                    reused_dependents: Vec::new(),
                    target,
                };
            };
            ws.overlays.insert(key);
            ws.cross_checks_run += 1;
            let all_deps = transitive_dependents(&ws.rev_deps, &pkg_name);
            let mut private_body_changed = false;
            if let Some(pkg) = ws.packages.get_mut(&pkg_name) {
                private_body_changed = pkg.body_hash != new_body_hash;
                pkg.body_hash = new_body_hash;
                if let Some(updates) = updated_items {
                    let mut dirty = false;
                    for (item_key, item_map) in updates {
                        let prev = pkg.item_dep_projections.get(&item_key);
                        if item_map.is_empty() {
                            if prev.is_some() {
                                pkg.item_dep_projections.remove(&item_key);
                                dirty = true;
                            }
                        } else if prev != Some(&item_map) {
                            pkg.item_dep_projections.insert(item_key, item_map);
                            dirty = true;
                        }
                    }
                    if dirty {
                        pkg.used_dep_projections = rebuild_used_dep_projections(
                            &pkg.base_dep_projections,
                            &pkg.item_dep_projections,
                        );
                    }
                } else if let Some((used_dep_projections, base_dep_projections, item_dep_projections, glob_imports, item_count)) =
                    new_dep_projs
                {
                    pkg.used_dep_projections = used_dep_projections;
                    pkg.base_dep_projections = base_dep_projections;
                    pkg.item_dep_projections = item_dep_projections;
                    pkg.item_count = item_count;
                    pkg.glob_imports = glob_imports;
                }
            }
            return PackageUpdateReport {
                package: Some(pkg_name),
                file: fid,
                file_report,
                pub_iface_changed: false,
                changed_projections: Vec::new(),
                private_body_changed,
                invalidated_dependents: Vec::new(),
                reused_dependents: all_deps,
                target,
            };
        }

        let can_skip_resolve_bindings = prev_clean
            && pkg_deps.is_empty()
            && !file_report.config_changed
            && !file_report.target_changed
            && !self.has_diagnostics(fid)
            && self.last_reparse_items(fid).is_some_and(|(s, e)| {
                self.syntax_ast(fid).is_some_and(|ast| {
                    ast.items.get(s..e).is_some_and(|slice| {
                        self.workspace
                            .as_ref()
                            .and_then(|w| w.packages.get(&pkg_name))
                            .is_some_and(|pkg| {
                                slice.iter().all(|item| match &item.kind {
                                    slime_syntax::ast::ItemKind::Fn(f) => {
                                        let name = &f.name.name;
                                        match item.vis {
                                            slime_syntax::ast::Visibility::Public(_) => {
                                                pkg.public_items.contains(name)
                                                    && !pkg.private_items.contains(name)
                                            }
                                            slime_syntax::ast::Visibility::Private => {
                                                pkg.private_items.contains(name)
                                                    && !pkg.public_items.contains(name)
                                            }
                                        }
                                    }
                                    slime_syntax::ast::ItemKind::Test(_) => true,
                                    _ => false,
                                })
                            })
                    })
                })
            });
        let OverlayBindings { public_items, private_items, imports, diagnostics } =
            if can_skip_resolve_bindings {
                OverlayBindings {
                    public_items: pkg.public_items.clone(),
                    private_items: pkg.private_items.clone(),
                    imports: cached_imports.clone(),
                    diagnostics: Vec::new(),
                }
            } else {
                self.resolve_bindings(&pkg_name, fid, self.source(fid).expect("updated overlay"))
            };
        let (new_pub_hash, new_projections, new_exposed_types, new_body_hash) =
            self.compute_pkg_hashes(target, fid, &public_items);
        let (used_dep_projections, base_dep_projections, item_dep_projections, glob_imports, item_count) =
            self.collect_dep_projections(fid, pkg_deps, &imports);

        let (single_file_pkg, new_local_types) = self
            .syntax_ast(fid)
            .map(|ast| {
                let mut has_mod = false;
                let mut types = BTreeSet::new();
                for i in &ast.items {
                    match &i.kind {
                        slime_syntax::ast::ItemKind::Mod(_) => has_mod = true,
                        slime_syntax::ast::ItemKind::Struct(s) => {
                            types.insert(s.name.name.clone());
                        }
                        slime_syntax::ast::ItemKind::Enum(e) => {
                            types.insert(e.name.name.clone());
                        }
                        _ => {}
                    }
                }
                (!has_mod, types)
            })
            .unwrap_or((false, BTreeSet::new()));
        let (pub_iface_changed, changed_projections, private_body_changed, invalidated_dependents, reused_dependents) = {
            let Some(ws) = self.workspace.as_mut() else {
                return PackageUpdateReport {
                    package: None,
                    file: fid,
                    file_report,
                    pub_iface_changed: false,
                    changed_projections: Vec::new(),
                    private_body_changed: false,
                    invalidated_dependents: Vec::new(),
                    reused_dependents: Vec::new(),
                    target,
                };
            };
            ws.overlays.insert(key);
            ws.cross_checks_run += 1;
            let Some(pkg) = ws.packages.get_mut(&pkg_name) else {
                return PackageUpdateReport {
                    package: Some(pkg_name),
                    file: fid,
                    file_report,
                    pub_iface_changed: false,
                    changed_projections: Vec::new(),
                    private_body_changed: false,
                    invalidated_dependents: Vec::new(),
                    reused_dependents: Vec::new(),
                    target,
                };
            };
            let mut changed_projs = diff_projection_maps(&pkg.pub_projections, &new_projections);
            let mut changed_vis_items = BTreeSet::new();
            for item in pkg.public_items.symmetric_difference(&public_items) {
                changed_vis_items.insert(item.clone());
                changed_projs.insert(format!("vis:{item}"));
            }
            for item in pkg.private_items.symmetric_difference(&private_items) {
                changed_vis_items.insert(item.clone());
                changed_projs.insert(format!("vis:{item}"));
            }
            let pub_changed = pkg.pub_iface_hash != new_pub_hash
                || !changed_projs.is_empty()
                || pkg.public_items != public_items
                || pkg.private_items != private_items;
            let body_changed = !pub_changed && pkg.body_hash != new_body_hash;
            let glob_changed = pkg.public_items != public_items;
            pkg.pub_iface_hash = new_pub_hash;
            pkg.pub_projections = new_projections;
            pkg.exposed_types = new_exposed_types;
            pkg.used_dep_projections = used_dep_projections;
            pkg.base_dep_projections = base_dep_projections;
            pkg.item_dep_projections = item_dep_projections;
            pkg.item_count = item_count;
            pkg.glob_imports = glob_imports;
            pkg.body_hash = new_body_hash;
            pkg.public_items = public_items;
            pkg.private_items = private_items;
            pkg.imports = imports;
            pkg.single_file_pkg = single_file_pkg;
            pkg.local_types = new_local_types;
            pkg.cross_diagnostics = diagnostics;
            let all_deps = transitive_dependents(&ws.rev_deps, &pkg_name);
            let (invalidated, reused) = if pub_changed {
                let inv = affected_dependents_for_projections(
                    ws,
                    &pkg_name,
                    &changed_projs,
                    &changed_vis_items,
                    glob_changed,
                );
                let inv_set: BTreeSet<&str> = inv.iter().map(String::as_str).collect();
                let reused = all_deps
                    .into_iter()
                    .filter(|d| !inv_set.contains(d.as_str()))
                    .collect();
                (inv, reused)
            } else {
                (Vec::new(), all_deps)
            };
            (
                pub_changed,
                changed_projs.into_iter().collect(),
                body_changed,
                invalidated,
                reused,
            )
        };

        if !invalidated_dependents.is_empty() {
            self.recheck_cross_pkg_set(&invalidated_dependents);
        }

        PackageUpdateReport {
            package: Some(pkg_name),
            file: fid,
            file_report,
            pub_iface_changed,
            changed_projections,
            private_body_changed,
            invalidated_dependents,
            reused_dependents,
            target,
        }
    }

    /// Reverts an unsaved overlay buffer back to disk contents.
    pub fn revert_overlay(&mut self, path: &Path) -> Result<PackageUpdateReport, String> {
        let disk = fs::read_to_string(path)
            .map_err(|e| format!("failed to reload {}: {e}", path.display()))?;
        let key = canonical_path_string(path);
        let report = self.update_overlay(path, disk);
        if let Some(ws) = self.workspace.as_mut() {
            ws.overlays.remove(&key);
        }
        Ok(report)
    }

    /// Returns the loaded [`WorkspaceState`], if any.
    pub fn workspace(&self) -> Option<&WorkspaceState> {
        self.workspace.as_ref()
    }

    /// File-local analysis cannot type imported functions. Run the same
    /// resolver as a package build, using live entry texts for all packages.
    pub fn linked_entry(&self, file: FileId) -> Option<slime_pkg::LinkedEntry> {
        let ws = self.workspace()?;
        let name = ws.path_to_pkg.get(self.file_path(file)?)?;
        let package = ws.packages.get(name)?;
        if package.single_file_pkg && package.deps.is_empty() && self.check_result(file)?.embed_requests.is_empty() {
            return None;
        }
        self.linked_entry_with_override(file, None)
    }

    /// Same as [`Self::linked_entry`], also running unresolved-import and MIR
    /// verification checks for batch tools (`slime fix`).
    pub fn linked_entry_with_mir(&self, file: FileId) -> Option<slime_pkg::LinkedEntry> {
        let ws = self.workspace()?;
        let name = ws.path_to_pkg.get(self.file_path(file)?)?;
        let package = ws.packages.get(name)?;
        if package.single_file_pkg
            && package.deps.is_empty()
            && self.check_result(file)?.embed_requests.is_empty()
        {
            return None;
        }
        self.linked_entry_impl(file, None, true)
    }

    // Single instantiation of `slime_pkg::check_linked_entry*` shared with `verify_fix_compiles`.
    pub(crate) fn linked_entry_with_override(
        &self,
        file: FileId,
        override_text: Option<&str>,
    ) -> Option<slime_pkg::LinkedEntry> {
        self.linked_entry_impl(file, override_text, false)
    }

    fn linked_entry_impl(
        &self,
        file: FileId,
        override_text: Option<&str>,
        run_mir: bool,
    ) -> Option<slime_pkg::LinkedEntry> {
        let ws = self.workspace()?;
        let name = ws.path_to_pkg.get(self.file_path(file)?)?;
        let lookup = |dep: &str| {
            let pkg = ws.packages.get(dep)?;
            let id = self.file_id(&canonical_path_string(&pkg.entry_file))?;
            let text = match override_text {
                Some(candidate) if id == file => candidate,
                _ => self.source(id)?,
            };
            Some((&pkg.snapshot, text))
        };
        if run_mir {
            slime_pkg::check_linked_entry_with_mir(name, file, ws.target, lookup)
        } else {
            slime_pkg::check_linked_entry(name, file, ws.target, lookup)
        }
    }

    /// Returns combined diagnostics across every package in the loaded workspace.
    pub fn workspace_diagnostics(&self) -> Vec<PackageDiagnostics> {
        let Some(ws) = self.workspace.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (name, pkg) in &ws.packages {
            let key = canonical_path_string(&pkg.entry_file);
            let Some(fid) = self.file_id(&key) else {
                continue;
            };
            let mut diags = self.diagnostics(fid);
            diags.extend(pkg.cross_diagnostics.iter().cloned());
            out.push(PackageDiagnostics {
                package: name.clone(),
                path: key,
                file: fid,
                diagnostics: diags,
            });
        }
        out
    }

    /// Returns cross-package diagnostics attached to a specific file (empty if not in a workspace).
    pub fn cross_pkg_diagnostics_for_file(&self, file: FileId) -> Vec<Diagnostic> {
        let Some(path) = self.file_path(file) else {
            return Vec::new();
        };
        let Some(ws) = self.workspace.as_ref() else {
            return Vec::new();
        };
        let Some(pkg_name) = ws.path_to_pkg.get(path) else {
            return Vec::new();
        };
        ws.packages
            .get(pkg_name)
            .map(|p| p.cross_diagnostics.clone())
            .unwrap_or_default()
    }

    /// Cross-package go-to-definition: prefers explicit imported package items before falling back to local spans.
    pub fn goto_definition_cross_pkg(&self, file: FileId, offset: u32) -> Option<Location> {
        if let Some(ident) = self.source(file).and_then(|s| ident_at_offset(s, offset)) {
            if let Some((target_fid, target_hir)) = self.resolve_imported_item(file, &ident) {
                if let Some(did) = target_hir.symbols.get(&ident) {
                    if let Some(info) = target_hir.def(*did) {
                        return Some(Location {
                            file: target_fid,
                            span: info.span,
                        });
                    }
                }
            }
        }
        self.goto_definition(file, offset)
    }

    /// Cross-package hover: prefers explicit imported package items when hovering an imported call.
    pub fn hover_cross_pkg(&self, file: FileId, offset: u32) -> Option<HoverInfo> {
        if let Some(ident) = self.source(file).and_then(|s| ident_at_offset(s, offset)) {
            if let Some((target_fid, target_hir)) = self.resolve_imported_item(file, &ident) {
                if let Some(did) = target_hir.symbols.get(&ident) {
                    if let Some(info) = target_hir.def(*did) {
                        if let Some(h) = self.hover(target_fid, info.span.start) {
                            return Some(h);
                        }
                    }
                }
            }
        }
        self.hover(file, offset)
    }

    /// Cross-package completions: appends public symbols exported by imported dependency packages
    /// (for non-member positions; dot-member completion stays scoped to the receiver type).
    pub fn completions_cross_pkg(&self, file: FileId, offset: u32) -> Vec<CompletionItem> {
        self.collect_completions_cross_pkg(file, offset, None, None)
    }

    /// Bounded cross-package completions: when unique candidates exceed `limit`,
    /// filters case-insensitively by `prefix` (if given) and stops at `limit`.
    pub(crate) fn completions_cross_pkg_bounded(
        &self,
        file: FileId,
        offset: u32,
        prefix: Option<&str>,
        limit: usize,
    ) -> Vec<CompletionItem> {
        self.collect_completions_cross_pkg(file, offset, prefix, Some(limit))
    }

    fn collect_completions_cross_pkg(
        &self,
        file: FileId,
        offset: u32,
        prefix: Option<&str>,
        limit: Option<usize>,
    ) -> Vec<CompletionItem> {
        let mut collector = CompletionCollector::new(prefix, limit);
        if self.collect_completions_into(file, offset, &mut collector) {
            return collector.finish();
        }
        let Some(path) = self.file_path(file) else {
            return collector.finish();
        };
        let Some(ws) = self.workspace.as_ref() else {
            return collector.finish();
        };
        let Some(pkg_name) = ws.path_to_pkg.get(path) else {
            return collector.finish();
        };
        let Some(pkg) = ws.packages.get(pkg_name) else {
            return collector.finish();
        };
        for dep_canon in pkg.deps.values() {
            if let Some(dep) = ws.packages.get(dep_canon) {
                for sym in &dep.public_items {
                    if collector.push(sym, CompletionKind::Function, || {
                        Some(format!("pub from {dep_canon}"))
                    }) {
                        return collector.finish();
                    }
                }
            }
        }
        collector.finish()
    }

    fn resolve_imported_item(&self, file: FileId, ident: &str) -> Option<(FileId, &HirModule)> {
        let path = self.file_path(file)?;
        let ws = self.workspace.as_ref()?;
        let pkg_name = ws.path_to_pkg.get(path)?;
        let pkg = ws.packages.get(pkg_name)?;
        for imp in &pkg.imports {
            let matches = imp.alias == ident || imp.item == "*";
            if !matches {
                continue;
            }
            let dep_alias = imp.path.first()?;
            let dep_canon = pkg.deps.get(dep_alias)?;
            let dep = ws.packages.get(dep_canon)?;
            if !dep.public_items.contains(ident) {
                continue;
            }
            let dep_key = canonical_path_string(&dep.entry_file);
            let dep_fid = self.file_id(&dep_key)?;
            let dep_hir = self.hir(dep_fid)?;
            if dep_hir.symbols.contains_key(ident) {
                return Some((dep_fid, dep_hir));
            }
        }
        None
    }

    fn compute_pkg_hashes(
        &self,
        target: TargetKind,
        file: FileId,
        public_items: &BTreeSet<String>,
    ) -> (DefHash, BTreeMap<String, DefHash>, BTreeMap<String, BTreeSet<String>>, DefHash) {
        let Some(hir) = self.hir(file) else {
            return (DefHash(0), BTreeMap::new(), BTreeMap::new(), DefHash(0));
        };
        let proj = compute_package_projections(hir, public_items, target);
        let body_hash = self.file_combined_hash(file).unwrap_or(DefHash(0));
        (proj.iface_hash, proj.projections, proj.exposed_types, body_hash)
    }

    fn collect_item_range_dep_projections(
        &self,
        file: FileId,
        deps: &BTreeMap<String, String>,
        imports: &[ImportDecl],
        local_types: &BTreeSet<String>,
        range: std::ops::Range<usize>,
    ) -> Option<Vec<(usize, DepProjMap)>> {
        let module = self.syntax_ast(file)?;
        let start = range.start;
        let items = module.items.get(range)?;
        let (mut alias_to_dep, mut globs) = (BTreeMap::new(), BTreeSet::new());
        for imp in imports {
            let Some(dep_alias) = imp.path.first() else { continue };
            let Some(dep_canon) = deps.get(dep_alias) else { continue };
            if imp.item == "*" {
                globs.insert(dep_canon.clone());
            } else {
                alias_to_dep.insert(imp.alias.clone(), dep_canon.clone());
            }
        }
        if alias_to_dep.is_empty() && globs.is_empty() {
            return Some(Vec::new());
        }
        let all_deps: BTreeSet<String> = deps.values().cloned().collect();
        let mut out = Vec::with_capacity(items.len());
        for (offset, item) in items.iter().enumerate() {
            if !matches!(
                item.kind,
                slime_syntax::ast::ItemKind::Fn(_) | slime_syntax::ast::ItemKind::Test(_)
            ) {
                return None;
            }
            let mut item_used = BTreeMap::new();
            collect_single_item_dep_projections(
                item,
                &alias_to_dep,
                &globs,
                &all_deps,
                local_types,
                &mut item_used,
            );
            out.push((start + offset, item_used));
        }
        Some(out)
    }

    fn collect_dep_projections(
        &self,
        file: FileId,
        deps: &BTreeMap<String, String>,
        imports: &[ImportDecl],
    ) -> CollectedDepProjections {
        let mut base: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut globs = BTreeSet::new();
        let mut alias_to_dep: BTreeMap<String, String> = BTreeMap::new();
        for imp in imports {
            let Some(dep_alias) = imp.path.first() else {
                continue;
            };
            let Some(dep_canon) = deps.get(dep_alias) else {
                continue;
            };
            if imp.item == "*" {
                globs.insert(dep_canon.clone());
                let entry = base.entry(dep_canon.clone()).or_default();
                entry.insert("exports:glob".to_owned());
                // Track enclosing submodule visibility (`use dep.sub.*`).
                for depth in 1..imp.path.len() {
                    let sub = imp.path[1..=depth].join(".");
                    entry.insert(format!("vis:{sub}"));
                }
            } else {
                let entry = base.entry(dep_canon.clone()).or_default();
                let qual = if imp.path.len() > 1 {
                    format!("{}.{}", imp.path[1..].join("."), imp.item)
                } else {
                    imp.item.clone()
                };
                for depth in 1..imp.path.len() {
                    let sub = imp.path[1..=depth].join(".");
                    entry.insert(format!("vis:{sub}"));
                }
                entry.insert(format!("vis:{qual}"));
                entry.insert(format!("vis:{}", imp.item));
                entry.insert(format!("fn:{}", imp.item));
                entry.insert(format!("struct_meta:{}", imp.item));
                entry.insert(format!("enum_meta:{}", imp.item));
                entry.insert(format!("const:{}", imp.item));
                entry.insert(format!("type:{}", imp.item));
                entry.insert(format!("trait:{}", imp.item));
                alias_to_dep.insert(imp.alias.clone(), dep_canon.clone());
            }
        }
        // Harvest fine-grained field, variant, struct_shape, and enum_variants
        // references per item so later leaf/body edits only re-walk the edited item.
        let mut by_item: ItemDepProjMap = BTreeMap::new();
        let mut item_count = 0usize;
        if !alias_to_dep.is_empty() || !globs.is_empty() {
            let all_deps: BTreeSet<String> = deps.values().cloned().collect();
            let harvest = |module: &slime_syntax::ast::Module, by_item: &mut ItemDepProjMap| -> usize {
                let mut local_types = BTreeSet::new();
                for item in &module.items {
                    match &item.kind {
                        slime_syntax::ast::ItemKind::Struct(s) => {
                            local_types.insert(s.name.name.clone());
                        }
                        slime_syntax::ast::ItemKind::Enum(e) => {
                            local_types.insert(e.name.name.clone());
                        }
                        _ => {}
                    }
                }
                for (idx, item) in module.items.iter().enumerate() {
                    let mut item_used = BTreeMap::new();
                    collect_single_item_dep_projections(
                        item,
                        &alias_to_dep,
                        &globs,
                        &all_deps,
                        &local_types,
                        &mut item_used,
                    );
                    if !item_used.is_empty() {
                        let entry = by_item.entry(idx).or_default();
                        for (dep, keys) in item_used {
                            entry.entry(dep).or_default().extend(keys);
                        }
                    }
                }
                module.items.len()
            };
            if let Some(module) = self.syntax_ast(file) {
                item_count = harvest(module, &mut by_item);
            } else if let Some(src) = self.source(file) {
                let edition = self.hir(file).map(|hir| hir.edition).unwrap_or_default();
                let parsed = slime_syntax::parse_with_edition(file, src, edition);
                item_count = harvest(&parsed.module, &mut by_item);
            }
        }
        let used = rebuild_used_dep_projections(&base, &by_item);
        (used, base, by_item, globs, item_count)
    }

    fn resolve_bindings(&self, name: &str, file: FileId, source: &str) -> OverlayBindings {
        let ws = self.workspace.as_ref().expect("tracked workspace package");
        let pkg = &ws.packages[name];
        let deps = pkg.deps.values().map(|dep| {
            let target = &ws.packages[dep];
            (dep.as_str(), &target.public_items, &target.private_items)
        });
        pkg.snapshot.overlay_bindings(source, file, deps)
    }

    fn recheck_cross_pkg_set(&mut self, pkg_names: &[String]) {
        for name in pkg_names {
            let Some(ws) = self.workspace.as_ref() else { return };
            let Some(pkg) = ws.packages.get(name) else { continue };
            let Some(file) = self.file_id(&canonical_path_string(&pkg.entry_file)) else { continue };
            let Some(text) = self.source(file) else { continue };
            if cached_imports_clean(ws, pkg) {
                if let Some(ws) = &mut self.workspace {
                    ws.cross_checks_run += 1;
                    if let Some(pkg) = ws.packages.get_mut(name) {
                        pkg.cross_diagnostics.clear();
                    }
                }
                continue;
            }
            let bindings = self.resolve_bindings(name, file, text);
            if let Some(ws) = &mut self.workspace {
                ws.cross_checks_run += 1;
                if let Some(pkg) = ws.packages.get_mut(name) {
                    pkg.cross_diagnostics = bindings.diagnostics;
                }
            }
        }
    }
}

/// Fast soundness-preserving check for single-file dependent packages: confirms
/// every cached import still resolves cleanly to a live public dependency export
/// with zero shadowing or ambiguity, avoiding a full 25k-line re-parse.
fn cached_imports_clean(ws: &WorkspaceState, pkg: &LoadedPackage) -> bool {
    if !pkg.single_file_pkg || !pkg.cross_diagnostics.is_empty() {
        return false;
    }
    let mut seen: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for imp in &pkg.imports {
        let Some((first, rest)) = imp.path.split_first() else {
            return false;
        };
        if !rest.is_empty() {
            return false;
        }
        let Some(dep_canon) = pkg.deps.get(first) else {
            return false;
        };
        let Some(dep) = ws.packages.get(dep_canon) else {
            return false;
        };
        if imp.item == "*" {
            for pub_name in &dep.public_items {
                if pub_name.contains('.') {
                    continue;
                }
                if pkg.public_items.contains(pub_name) || pkg.private_items.contains(pub_name) {
                    return false;
                }
                if seen
                    .insert(pub_name.as_str(), (dep_canon.as_str(), pub_name.as_str()))
                    .is_some_and(|prev| prev != (dep_canon.as_str(), pub_name.as_str()))
                {
                    return false;
                }
            }
        } else {
            if !dep.public_items.contains(&imp.item) {
                return false;
            }
            let alias = imp.alias.as_str();
            if pkg.public_items.contains(alias) || pkg.private_items.contains(alias) {
                return false;
            }
            if seen
                .insert(alias, (dep_canon.as_str(), imp.item.as_str()))
                .is_some_and(|prev| prev != (dep_canon.as_str(), imp.item.as_str()))
            {
                return false;
            }
        }
    }
    true
}

fn diff_projection_maps(
    old: &BTreeMap<String, DefHash>,
    new: &BTreeMap<String, DefHash>,
) -> BTreeSet<String> {
    let mut changed = BTreeSet::new();
    let mut oit = old.iter().peekable();
    for (k, v) in new {
        while let Some((ok, _)) = oit.next_if(|(ok, _)| *ok < k) {
            changed.insert(ok.clone());
        }
        match oit.next_if(|(ok, _)| *ok == k) {
            Some((_, ov)) if ov == v => {}
            _ => {
                changed.insert(k.clone());
            }
        }
    }
    for (ok, _) in oit {
        changed.insert(ok.clone());
    }
    changed
}

fn projection_owner_type(pk: &str) -> Option<&str> {
    let rest = pk
        .strip_prefix("field:")
        .or_else(|| pk.strip_prefix("variant:"))
        .or_else(|| pk.strip_prefix("struct_shape:"))
        .or_else(|| pk.strip_prefix("struct_meta:"))
        .or_else(|| pk.strip_prefix("enum_variants:"))
        .or_else(|| pk.strip_prefix("enum_meta:"))?;
    Some(rest.split('.').next().unwrap_or(rest))
}

fn projection_key_matches(used: &str, changed: &str) -> bool {
    if used == changed {
        return true;
    }
    if let Some(member) = used.strip_prefix("field:*.") {
        return changed
            .strip_prefix("field:")
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(_, f)| f == member);
    }
    if let Some(member) = used.strip_prefix("variant:*.") {
        return changed
            .strip_prefix("variant:")
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(_, v)| v == member);
    }
    if let Some(member) = used.strip_prefix("fn:*.") {
        return changed
            .strip_prefix("fn:")
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(_, m)| m == member);
    }
    if used == "enum_variants:*" {
        return changed.starts_with("enum_variants:");
    }
    false
}

fn affected_dependents_for_projections(
    ws: &WorkspaceState,
    origin: &str,
    changed_projs: &BTreeSet<String>,
    changed_vis_items: &BTreeSet<String>,
    glob_changed: bool,
) -> Vec<String> {
    // Queue stores `(dep_pkg, changed_projection_keys_from_dep)`.
    let mut queue: VecDeque<(String, BTreeSet<String>)> = VecDeque::new();
    let mut invalidated: BTreeSet<String> = BTreeSet::new();
    let mut seen_forwarded: BTreeSet<(String, String)> = BTreeSet::new();
    queue.push_back((origin.to_owned(), changed_projs.clone()));
    while let Some((dep_pkg, dep_changes)) = queue.pop_front() {
        let Some(parents) = ws.rev_deps.get(&dep_pkg) else {
            continue;
        };
        let is_origin = dep_pkg == origin;
        for parent_name in parents {
            let Some(parent) = ws.packages.get(parent_name) else {
                continue;
            };
            let parent_uses_glob = parent.glob_imports.contains(&dep_pkg);
            let mut hit = is_origin && glob_changed && parent_uses_glob;
            if !hit && is_origin && parent_uses_glob && !changed_vis_items.is_empty() {
                hit = true;
            }
            if !hit {
                if let Some(used) = parent.used_dep_projections.get(&dep_pkg) {
                    if used.iter().any(|u| {
                        dep_changes.contains(u)
                            || (u.contains('*')
                                && dep_changes.iter().any(|c| projection_key_matches(u, c)))
                    }) {
                        hit = true;
                    }
                }
            }
            if hit {
                invalidated.insert(parent_name.clone());
            }
            // If `parent` exposes a type whose field/variant/shape changed,
            // propagate only that changed type projection transitively to
            // downstream consumers of `parent` (never unrelated parent symbols).
            let changed_types: BTreeSet<&str> = dep_changes
                .iter()
                .filter_map(|k| projection_owner_type(k))
                .collect();
            let mut forwarded = BTreeSet::new();
            if !changed_types.is_empty() {
                for tys in parent.exposed_types.values() {
                    if tys.iter().any(|t| changed_types.contains(t.as_str())) {
                        for k in &dep_changes {
                            if projection_owner_type(k).is_some_and(|t| tys.contains(t))
                                && seen_forwarded.insert((parent_name.clone(), k.clone()))
                            {
                                forwarded.insert(k.clone());
                            }
                        }
                    }
                }
            }
            if !forwarded.is_empty() {
                queue.push_back((parent_name.clone(), forwarded));
            }
        }
    }
    invalidated.into_iter().collect()
}

fn rebuild_used_dep_projections(base: &DepProjMap, by_item: &ItemDepProjMap) -> DepProjMap {
    let mut used = base.clone();
    for item_map in by_item.values() {
        for (dep, keys) in item_map {
            used.entry(dep.clone()).or_default().extend(keys.iter().cloned());
        }
    }
    used
}

/// Walks a single top-level AST item to extract cross-package struct field,
/// literal, enum variant, and exhaustive-match projections.
fn collect_single_item_dep_projections(
    item: &slime_syntax::ast::Item,
    alias_to_dep: &BTreeMap<String, String>,
    globs: &BTreeSet<String>,
    all_deps: &BTreeSet<String>,
    local_types: &BTreeSet<String>,
    used: &mut BTreeMap<String, BTreeSet<String>>,
) {
    use slime_syntax::ast::{
        Block, ElseBranch, EnumPatPayload, Expr, ExprKind, ItemKind, Pattern, PatternKind,
        StmtKind, TypeKind,
    };

    struct Ctx<'a> {
        alias_to_dep: &'a BTreeMap<String, String>,
        globs: &'a BTreeSet<String>,
        all_deps: &'a BTreeSet<String>,
        local_types: &'a BTreeSet<String>,
    }

    impl Ctx<'_> {
        fn record_for_type(
            &self,
            type_name: &str,
            key: String,
            used: &mut BTreeMap<String, BTreeSet<String>>,
        ) {
            if let Some(dep) = self.alias_to_dep.get(type_name) {
                used.entry(dep.clone()).or_default().insert(key);
            } else if !self.globs.is_empty() {
                for g in self.globs {
                    used.entry(g.clone()).or_default().insert(key.clone());
                }
            } else if !self.local_types.contains(type_name) {
                // Type may be transitively exposed through a direct dep's function
                // signature without being imported directly (e.g. `use mid.{forward}`).
                for d in self.all_deps {
                    used.entry(d.clone()).or_default().insert(key.clone());
                }
            }
        }

        fn record_wildcard(&self, key: String, used: &mut BTreeMap<String, BTreeSet<String>>) {
            for d in self.all_deps {
                used.entry(d.clone()).or_default().insert(key.clone());
            }
        }

        fn pat_is_catch_all(&self, pat: &Pattern) -> bool {
            match &pat.kind {
                PatternKind::Wildcard => true,
                // On a pre-HIR AST, a bare identifier can refer to an imported
                // unit enum variant (`use core.Mode.{A, B}` or `use core.Mode.*`).
                PatternKind::Ident { name, subpattern: None, .. } => {
                    self.globs.is_empty() && !self.alias_to_dep.contains_key(&name.name)
                }
                PatternKind::Ident { subpattern: Some(sp), .. } => self.pat_is_catch_all(sp),
                PatternKind::Or(ps) => ps.iter().any(|p| self.pat_is_catch_all(p)),
                _ => false,
            }
        }
    }

    struct ScopedLocals {
        map: BTreeMap<String, String>,
        undo: Vec<(String, Option<String>)>,
    }

    impl ScopedLocals {
        fn new() -> Self {
            Self { map: BTreeMap::new(), undo: Vec::new() }
        }

        fn mark(&self) -> usize {
            self.undo.len()
        }

        fn restore(&mut self, mark: usize) {
            while self.undo.len() > mark {
                if let Some((k, prev)) = self.undo.pop() {
                    match prev {
                        Some(v) => {
                            self.map.insert(k, v);
                        }
                        None => {
                            self.map.remove(&k);
                        }
                    }
                }
            }
        }

        fn insert(&mut self, k: String, v: String) {
            let prev = self.map.insert(k.clone(), v);
            self.undo.push((k, prev));
        }

        fn remove(&mut self, k: &str) {
            if let Some(prev) = self.map.remove(k) {
                self.undo.push((k.to_owned(), Some(prev)));
            }
        }

        fn get(&self, k: &str) -> Option<&str> {
            self.map.get(k).map(String::as_str)
        }
    }

    fn base_type_name(ty: &slime_syntax::ast::TypeExpr) -> Option<&str> {
        match &ty.kind {
            TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.as_str()),
            _ => None,
        }
    }

    fn resolve_expr_type(expr: &Expr, locals: &ScopedLocals) -> Option<String> {
        match &expr.kind {
            ExprKind::Path(p) if p.segments.len() == 1 => {
                locals.get(&p.segments[0].ident.name).map(ToOwned::to_owned)
            }
            ExprKind::StructLit { path, .. } => {
                path.segments.last().map(|s| s.ident.name.clone())
            }
            _ => None,
        }
    }

    fn collect_arm_enum_info(
        pat: &Pattern,
        ctx: &Ctx<'_>,
        explicit_enums: &mut BTreeSet<String>,
        needs_wildcard_variants: &mut bool,
    ) {
        match &pat.kind {
            PatternKind::Path(p) | PatternKind::TupleStruct { path: p, .. }
                if p.segments.len() >= 2 =>
            {
                explicit_enums.insert(p.segments[p.segments.len() - 2].ident.name.clone());
            }
            PatternKind::EnumShorthand { .. } => {
                *needs_wildcard_variants = true;
            }
            PatternKind::Ident { name, subpattern: None, .. } => {
                if !ctx.globs.is_empty() || ctx.alias_to_dep.contains_key(&name.name) {
                    *needs_wildcard_variants = true;
                }
            }
            PatternKind::Ident { subpattern: Some(sp), .. } => {
                collect_arm_enum_info(sp, ctx, explicit_enums, needs_wildcard_variants);
            }
            PatternKind::Or(ps) => {
                for p in ps {
                    collect_arm_enum_info(p, ctx, explicit_enums, needs_wildcard_variants);
                }
            }
            _ => {}
        }
    }

    fn walk_pat(
        pat: &Pattern,
        scrutinee_ty: Option<&str>,
        refutable: bool,
        ctx: &Ctx<'_>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut ScopedLocals,
    ) {
        match &pat.kind {
            PatternKind::Ident { name, subpattern, .. } => {
                if refutable && subpattern.is_none() {
                    if let Some(dep) = ctx.alias_to_dep.get(&name.name) {
                        let key = match scrutinee_ty {
                            Some(en) => format!("variant:{en}.{}", name.name),
                            None => format!("variant:*.{}", name.name),
                        };
                        used.entry(dep.clone()).or_default().insert(key);
                    } else if !ctx.globs.is_empty() {
                        let key = match scrutinee_ty {
                            Some(en) => format!("variant:{en}.{}", name.name),
                            None => format!("variant:*.{}", name.name),
                        };
                        for g in ctx.globs {
                            used.entry(g.clone()).or_default().insert(key.clone());
                        }
                    }
                }
                match scrutinee_ty {
                    Some(ty) => {
                        locals.insert(name.name.clone(), ty.to_owned());
                    }
                    None => {
                        // Shadowing an outer typed local with an untyped binding
                        // must not keep attributing member reads to the outer type.
                        locals.remove(&name.name);
                    }
                }
                if let Some(sp) = subpattern {
                    walk_pat(sp, scrutinee_ty, refutable, ctx, used, locals);
                }
            }
            PatternKind::Path(path) => {
                if path.segments.len() >= 2 {
                    let en = &path.segments[path.segments.len() - 2].ident.name;
                    let vn = &path.segments[path.segments.len() - 1].ident.name;
                    ctx.record_for_type(en, format!("enum_meta:{en}"), used);
                    ctx.record_for_type(en, format!("variant:{en}.{vn}"), used);
                }
            }
            PatternKind::EnumShorthand { name, payload } => {
                match scrutinee_ty {
                    Some(en) => {
                        ctx.record_for_type(en, format!("enum_meta:{en}"), used);
                        ctx.record_for_type(en, format!("variant:{en}.{}", name.name), used);
                    }
                    None => {
                        ctx.record_wildcard(format!("variant:*.{}", name.name), used);
                    }
                }
                match payload {
                    EnumPatPayload::Unit => {}
                    EnumPatPayload::Tuple(ps) => {
                        for p in ps {
                            walk_pat(p, None, refutable, ctx, used, locals);
                        }
                    }
                    EnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            if let Some(p) = &f.pattern {
                                walk_pat(p, None, refutable, ctx, used, locals);
                            } else {
                                locals.remove(&f.name.name);
                            }
                        }
                    }
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                if path.segments.len() >= 2 {
                    let en = &path.segments[path.segments.len() - 2].ident.name;
                    let vn = &path.segments[path.segments.len() - 1].ident.name;
                    ctx.record_for_type(en, format!("enum_meta:{en}"), used);
                    ctx.record_for_type(en, format!("variant:{en}.{vn}"), used);
                }
                for p in fields {
                    walk_pat(p, None, refutable, ctx, used, locals);
                }
            }
            PatternKind::Struct { path, fields, has_rest } => {
                if let Some(sn) = path.segments.last().map(|s| s.ident.name.as_str()) {
                    ctx.record_for_type(sn, format!("struct_meta:{sn}"), used);
                    if !has_rest {
                        ctx.record_for_type(sn, format!("struct_shape:{sn}"), used);
                    }
                    for f in fields {
                        ctx.record_for_type(sn, format!("field:{sn}.{}", f.name.name), used);
                        if let Some(p) = &f.pattern {
                            walk_pat(p, None, refutable, ctx, used, locals);
                        } else {
                            locals.remove(&f.name.name);
                        }
                    }
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Slice(ps) => {
                for p in ps {
                    walk_pat(p, None, refutable, ctx, used, locals);
                }
            }
            PatternKind::Or(ps) => {
                for p in ps {
                    walk_pat(p, scrutinee_ty, refutable, ctx, used, locals);
                }
            }
            _ => {}
        }
    }

    fn walk_expr(
        expr: &Expr,
        ctx: &Ctx<'_>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut ScopedLocals,
    ) {
        match &expr.kind {
            ExprKind::Path(path) if path.segments.len() >= 2 => {
                let en = &path.segments[path.segments.len() - 2].ident.name;
                let vn = &path.segments[path.segments.len() - 1].ident.name;
                ctx.record_for_type(en, format!("enum_meta:{en}"), used);
                ctx.record_for_type(en, format!("variant:{en}.{vn}"), used);
            }
            ExprKind::StructLit { path, fields, rest } => {
                if let Some(sn) = path.segments.last().map(|s| s.ident.name.as_str()) {
                    ctx.record_for_type(sn, format!("struct_meta:{sn}"), used);
                    if rest.is_none() {
                        ctx.record_for_type(sn, format!("struct_shape:{sn}"), used);
                    }
                    for f in fields {
                        ctx.record_for_type(sn, format!("field:{sn}.{}", f.name.name), used);
                        if let Some(val) = &f.value {
                            walk_expr(val, ctx, used, locals);
                        }
                    }
                }
                if let Some(r) = rest {
                    walk_expr(r, ctx, used, locals);
                }
            }
            ExprKind::Field { base, field } => {
                match resolve_expr_type(base, locals) {
                    Some(ty) => {
                        ctx.record_for_type(&ty, format!("struct_meta:{ty}"), used);
                        ctx.record_for_type(&ty, format!("field:{ty}.{}", field.name), used);
                    }
                    None => {
                        ctx.record_wildcard(format!("field:*.{}", field.name), used);
                    }
                }
                walk_expr(base, ctx, used, locals);
            }
            ExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, ctx, used, locals);
                let scr_ty = resolve_expr_type(scrutinee, locals);
                let has_catch_all = arms
                    .iter()
                    .any(|arm| arm.guard.is_none() && ctx.pat_is_catch_all(&arm.pattern));
                if let Some(ty) = scr_ty.as_deref() {
                    ctx.record_for_type(ty, format!("enum_meta:{ty}"), used);
                    if !has_catch_all {
                        ctx.record_for_type(ty, format!("enum_variants:{ty}"), used);
                    }
                } else if !has_catch_all {
                    let mut explicit_enums = BTreeSet::new();
                    let mut needs_wildcard_variants = false;
                    for arm in arms {
                        collect_arm_enum_info(
                            &arm.pattern,
                            ctx,
                            &mut explicit_enums,
                            &mut needs_wildcard_variants,
                        );
                    }
                    for en in explicit_enums {
                        ctx.record_for_type(&en, format!("enum_meta:{en}"), used);
                        ctx.record_for_type(&en, format!("enum_variants:{en}"), used);
                    }
                    if needs_wildcard_variants {
                        ctx.record_wildcard("enum_variants:*".to_owned(), used);
                    }
                }
                for arm in arms {
                    let mark = locals.mark();
                    walk_pat(&arm.pattern, scr_ty.as_deref(), true, ctx, used, locals);
                    if let Some(g) = &arm.guard {
                        walk_expr(g, ctx, used, locals);
                    }
                    walk_expr(&arm.body, ctx, used, locals);
                    locals.restore(mark);
                }
            }
            ExprKind::Call { callee, args, .. } => {
                walk_expr(callee, ctx, used, locals);
                for a in args {
                    walk_expr(&a.value, ctx, used, locals);
                }
            }
            ExprKind::MethodCall { base, method, args, .. } => {
                match resolve_expr_type(base, locals) {
                    Some(ty) => {
                        ctx.record_for_type(&ty, format!("fn:{ty}.{}", method.name), used);
                    }
                    None => {
                        ctx.record_wildcard(format!("fn:*.{}", method.name), used);
                    }
                }
                walk_expr(base, ctx, used, locals);
                for a in args {
                    walk_expr(&a.value, ctx, used, locals);
                }
            }
            ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => {
                walk_block(b, ctx, used, locals);
            }
            ExprKind::If { pattern, cond, then_branch, else_branch } => {
                walk_expr(cond, ctx, used, locals);
                let mark = locals.mark();
                if let Some(pat) = pattern {
                    let scr_ty = resolve_expr_type(cond, locals);
                    walk_pat(pat, scr_ty.as_deref(), true, ctx, used, locals);
                }
                walk_block(then_branch, ctx, used, locals);
                locals.restore(mark);
                match else_branch {
                    Some(ElseBranch::Block(b)) => walk_block(b, ctx, used, locals),
                    Some(ElseBranch::If(e)) => walk_expr(e, ctx, used, locals),
                    None => {}
                }
            }
            ExprKind::While { pattern, cond, body, .. } => {
                walk_expr(cond, ctx, used, locals);
                let mark = locals.mark();
                if let Some(pat) = pattern {
                    let scr_ty = resolve_expr_type(cond, locals);
                    walk_pat(pat, scr_ty.as_deref(), true, ctx, used, locals);
                }
                walk_block(body, ctx, used, locals);
                locals.restore(mark);
            }
            ExprKind::For { binders, iter, body, .. } => {
                walk_expr(iter, ctx, used, locals);
                let mark = locals.mark();
                for b in binders {
                    walk_pat(&b.pattern, None, false, ctx, used, locals);
                }
                walk_block(body, ctx, used, locals);
                locals.restore(mark);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                walk_expr(lhs, ctx, used, locals);
                walk_expr(rhs, ctx, used, locals);
            }
            ExprKind::Unary { expr: inner, .. } | ExprKind::Try { expr: inner } => {
                walk_expr(inner, ctx, used, locals);
            }
            ExprKind::Tuple(es) | ExprKind::Array(es) => {
                for e in es {
                    walk_expr(e, ctx, used, locals);
                }
            }
            ExprKind::Return { value: Some(e) }
            | ExprKind::Break { value: Some(e), .. }
            | ExprKind::Yield { value: e } => {
                walk_expr(e, ctx, used, locals);
            }
            ExprKind::Closure { params, body, .. } => {
                let mark = locals.mark();
                for p in params {
                    let p_ty = p.ty.as_ref().and_then(base_type_name);
                    walk_pat(&p.pattern, p_ty, false, ctx, used, locals);
                }
                walk_expr(body, ctx, used, locals);
                locals.restore(mark);
            }
            ExprKind::Assert { cond, message } => {
                walk_expr(cond, ctx, used, locals);
                if let Some(m) = message {
                    walk_expr(m, ctx, used, locals);
                }
            }
            ExprKind::Index { base, index } => {
                walk_expr(base, ctx, used, locals);
                walk_expr(index, ctx, used, locals);
            }
            ExprKind::Provide { providers, body } => {
                for p in providers {
                    walk_expr(p, ctx, used, locals);
                }
                walk_block(body, ctx, used, locals);
            }
            _ => {}
        }
    }

    fn walk_block(
        block: &Block,
        ctx: &Ctx<'_>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut ScopedLocals,
    ) {
        let mark = locals.mark();
        for s in &block.stmts {
            match &s.kind {
                StmtKind::Let { pattern, ty, init, else_branch, .. } => {
                    walk_expr(init, ctx, used, locals);
                    let ty_name = ty.as_deref().and_then(base_type_name).or_else(|| match &init.kind {
                        ExprKind::StructLit { path, .. } => {
                            path.segments.last().map(|s| s.ident.name.as_str())
                        }
                        ExprKind::Path(p) if p.segments.len() >= 2 => {
                            Some(p.segments[p.segments.len() - 2].ident.name.as_str())
                        }
                        ExprKind::Call { callee, .. } => match &callee.kind {
                            ExprKind::Path(p) if p.segments.len() >= 2 => {
                                Some(p.segments[p.segments.len() - 2].ident.name.as_str())
                            }
                            _ => None,
                        },
                        _ => None,
                    });
                    walk_pat(pattern, ty_name, else_branch.is_some(), ctx, used, locals);
                    if let Some(el) = else_branch {
                        walk_block(el, ctx, used, locals);
                    }
                }
                StmtKind::Assign { target, value, .. } => {
                    walk_expr(target, ctx, used, locals);
                    walk_expr(value, ctx, used, locals);
                }
                StmtKind::WorkgroupVar { name, ty } => {
                    if let Some(t) = base_type_name(ty) {
                        locals.insert(name.name.clone(), t.to_owned());
                    }
                }
                StmtKind::Expr { expr, .. } => walk_expr(expr, ctx, used, locals),
                StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                    walk_expr(body, ctx, used, locals);
                }
                StmtKind::Item(_) | StmtKind::Empty => {}
            }
        }
        if let Some(tail) = &block.tail {
            walk_expr(tail, ctx, used, locals);
        }
        locals.restore(mark);
    }

    let ctx = Ctx { alias_to_dep, globs, all_deps, local_types };

    match &item.kind {
        ItemKind::Fn(f) => {
            let mut locals = ScopedLocals::new();
            for p in &f.params {
                if let Some(ty) = p.ty.as_ref().and_then(base_type_name) {
                    locals.insert(p.name.name.clone(), ty.to_owned());
                }
            }
            if let Some(body) = &f.body {
                walk_block(body, &ctx, used, &mut locals);
            }
        }
        ItemKind::Test(t) => {
            let mut locals = ScopedLocals::new();
            walk_block(&t.body, &ctx, used, &mut locals);
        }
        ItemKind::Impl(imp) => {
            for assoc in &imp.items {
                if let ItemKind::Fn(m) = &assoc.kind {
                    let mut locals = ScopedLocals::new();
                    for p in &m.params {
                        if let Some(ty) = p.ty.as_ref().and_then(base_type_name) {
                            locals.insert(p.name.name.clone(), ty.to_owned());
                        }
                    }
                    if let Some(body) = &m.body {
                        walk_block(body, &ctx, used, &mut locals);
                    }
                }
            }
        }
        ItemKind::Const(c) => {
            let mut locals = ScopedLocals::new();
            if let Some(v) = &c.value {
                walk_expr(v, &ctx, used, &mut locals);
            }
        }
        _ => {}
    }
}

fn transitive_dependents(
    rev_deps: &BTreeMap<String, BTreeSet<String>>,
    start: &str,
) -> Vec<String> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(start.to_string());
    let mut out = Vec::new();
    while let Some(cur) = queue.pop_front() {
        if let Some(parents) = rev_deps.get(&cur) {
            for p in parents {
                if visited.insert(p.clone()) {
                    out.push(p.clone());
                    queue.push_back(p.clone());
                }
            }
        }
    }
    out.sort();
    out
}

fn normalize_pkg_dir(path: &Path) -> PathBuf {
    let dir = if path.is_file() {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

fn canonical_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn ident_at_offset(src: &str, offset: u32) -> Option<String> {
    let bytes = src.as_bytes();
    let mut idx = (offset as usize).min(bytes.len());
    if idx == bytes.len() && idx > 0 {
        idx -= 1;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if !bytes.get(idx).copied().is_some_and(is_id) {
        if idx > 0 && bytes.get(idx - 1).copied().is_some_and(is_id) {
            idx -= 1;
        } else {
            return None;
        }
    }
    let mut start = idx;
    while start > 0 && is_id(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_id(bytes[end]) {
        end += 1;
    }
    std::str::from_utf8(&bytes[start..end])
        .ok()
        .map(ToOwned::to_owned)
}
