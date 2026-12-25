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
use crate::index::{CompletionItem, CompletionKind, HoverInfo, Location};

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
    /// Latest cross-package diagnostics (missing imports, private access, arity mismatches).
    pub cross_diagnostics: Vec<Diagnostic>,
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
        for graph in graphs {
            for pkg_name in &graph.topo_order {
                if ws.packages.contains_key(pkg_name) {
                    continue;
                }
                let rp = &graph.packages[pkg_name];
                let entry = canonical_path_string(&rp.entry_file);
                let source = self.workspace.as_ref()
                    .filter(|old| old.overlays.contains(&entry))
                    .and_then(|_| self.file_id(&entry))
                    .and_then(|file| self.source(file))
                    .map(str::to_owned);
                let text = source.as_deref().unwrap_or(&rp.entry_source);
                let report = self.set_file_for_target(entry.clone(), text, target);
                if let Some(text) = source {
                    overlays.push((rp.entry_file.clone(), text));
                }
                let (pub_hash, pub_projections, exposed_types, body_hash) =
                    self.compute_pkg_hashes(target, report.file, &rp.public_items);
                let (used_dep_projections, glob_imports) =
                    self.collect_dep_projections(report.file, &rp.deps, &rp.imports);
                ws.path_to_pkg.insert(entry, rp.name.clone());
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
                        glob_imports,
                        body_hash,
                        public_items: rp.public_items.clone(),
                        private_items: rp.private_items.clone(),
                        imports: rp.imports.clone(),
                        cross_diagnostics: Vec::new(),
                    },
                );
                loaded.push(rp.name.clone());
            }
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

        let mut graphs = Vec::new();
        let mut all_errors: Vec<Diagnostic> = Vec::new();
        let mut seen_errs: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        for member in &manifest.workspace_members {
            let member_dir = dir.join(member);
            let graph = match resolve_package_graph(&member_dir, target) {
                Ok(g) => g,
                Err(errs) => {
                    for e in errs {
                        let key = (e.code.map(|c| c.as_str().to_string()), e.message.clone());
                        if seen_errs.insert(key) {
                            all_errors.push(e);
                        }
                    }
                    continue;
                }
            };
            graphs.push(graph);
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
        let text = text.into();
        let target = self.workspace.as_ref().map(|ws| ws.target).unwrap_or_default();
        let file_report = self.set_file_for_target(key.clone(), &text, target);
        let fid = file_report.file;

        let Some(pkg_name) = self
            .workspace
            .as_ref()
            .and_then(|ws| ws.path_to_pkg.get(&key).cloned())
        else {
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

        // Fast path: trivia-only or pure private-body edit on an already-clean
        // package cannot alter `public_items`, `private_items`, `imports`, or
        // public projections — skip redundant `slime-pkg` re-parsing and
        // `compute_package_projections`!
        let (prev_clean, pkg_deps, cached_imports) = match self
            .workspace
            .as_ref()
            .and_then(|w| w.packages.get(&pkg_name))
        {
            Some(p) => (p.cross_diagnostics.is_empty(), p.deps.clone(), p.imports.clone()),
            None => (false, BTreeMap::new(), Vec::new()),
        };
        let can_skip_pkg_resolve = prev_clean
            && !file_report.config_changed
            && !file_report.target_changed
            && file_report.changed_sigs.is_empty()
            && self.diagnostics(fid).is_empty()
            && (file_report.check_skipped
                || file_report.changed_bodies.iter().all(|k| {
                    self.workspace
                        .as_ref()
                        .and_then(|w| w.packages.get(&pkg_name))
                        .is_some_and(|p| !p.public_items.contains(k.strip_prefix("fn:").unwrap_or(k)))
                }));
        if can_skip_pkg_resolve {
            let new_body_hash = self.file_combined_hash(fid).unwrap_or(DefHash(0));
            let new_dep_projs = if !file_report.check_skipped && !cached_imports.is_empty() {
                Some(self.collect_dep_projections(fid, &pkg_deps, &cached_imports))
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
                if let Some((used_dep_projections, glob_imports)) = new_dep_projs {
                    pkg.used_dep_projections = used_dep_projections;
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

        let OverlayBindings { public_items, private_items, imports, diagnostics } =
            self.resolve_bindings(&pkg_name, fid, &text);
        let (new_pub_hash, new_projections, new_exposed_types, new_body_hash) =
            self.compute_pkg_hashes(target, fid, &public_items);
        let (used_dep_projections, glob_imports) =
            self.collect_dep_projections(fid, &pkg_deps, &imports);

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
            pkg.glob_imports = glob_imports;
            pkg.body_hash = new_body_hash;
            pkg.public_items = public_items;
            pkg.private_items = private_items;
            pkg.imports = imports;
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

    /// Cross-package completions: appends public symbols exported by imported dependency packages.
    pub fn completions_cross_pkg(&self, file: FileId, offset: u32) -> Vec<CompletionItem> {
        let mut items = self.completions(file, offset);
        let mut seen: BTreeSet<String> = items.iter().map(|i| i.label.clone()).collect();
        let Some(path) = self.file_path(file) else {
            return items;
        };
        let Some(ws) = self.workspace.as_ref() else {
            return items;
        };
        let Some(pkg_name) = ws.path_to_pkg.get(path) else {
            return items;
        };
        let Some(pkg) = ws.packages.get(pkg_name) else {
            return items;
        };
        for dep_canon in pkg.deps.values() {
            if let Some(dep) = ws.packages.get(dep_canon) {
                for sym in &dep.public_items {
                    if seen.insert(sym.clone()) {
                        items.push(CompletionItem {
                            label: sym.clone(),
                            kind: CompletionKind::Function,
                            detail: Some(format!("pub from {dep_canon}")),
                        });
                    }
                }
            }
        }
        items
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

    fn collect_dep_projections(
        &self,
        file: FileId,
        deps: &BTreeMap<String, String>,
        imports: &[ImportDecl],
    ) -> (BTreeMap<String, BTreeSet<String>>, BTreeSet<String>) {
        let mut used: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut globs = BTreeSet::new();
        let mut imported_names: BTreeMap<String, Vec<String>> = BTreeMap::new();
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
                let entry = used.entry(dep_canon.clone()).or_default();
                entry.insert("exports:glob".to_owned());
                // Track enclosing submodule visibility (`use dep.sub.*`).
                for depth in 1..imp.path.len() {
                    let sub = imp.path[1..=depth].join(".");
                    entry.insert(format!("vis:{sub}"));
                }
            } else {
                let entry = used.entry(dep_canon.clone()).or_default();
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
                imported_names
                    .entry(imp.alias.clone())
                    .or_default()
                    .push(dep_canon.clone());
                alias_to_dep.insert(imp.alias.clone(), dep_canon.clone());
            }
        }
        // Harvest fine-grained field, variant, struct_shape, and enum_variants
        // references from the file's source AST/index so cross-package edits
        // know exact field/variant projections consumed by this package.
        if !alias_to_dep.is_empty() || !globs.is_empty() {
            if let Some(module) = self.syntax_ast(file) {
                collect_ast_dep_projections(module, &alias_to_dep, &globs, &mut used);
            } else if let Some(src) = self.source(file) {
                let parsed = slime_syntax::parse(file, src);
                collect_ast_dep_projections(&parsed.module, &alias_to_dep, &globs, &mut used);
            }
        }
        (used, globs)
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
                    if used.iter().any(|k| dep_changes.contains(k)) {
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

/// Walks the parsed module AST to extract cross-package struct field, literal,
/// enum variant, and exhaustive-match projections for imported symbols.
fn collect_ast_dep_projections(
    module: &slime_syntax::ast::Module,
    alias_to_dep: &BTreeMap<String, String>,
    globs: &BTreeSet<String>,
    used: &mut BTreeMap<String, BTreeSet<String>>,
) {
    use slime_syntax::ast::{Block, EnumPatPayload, Expr, ExprKind, ItemKind, Pattern, PatternKind, StmtKind, TypeKind};

    fn record_for_type(
        type_name: &str,
        key: String,
        alias_to_dep: &BTreeMap<String, String>,
        globs: &BTreeSet<String>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        if let Some(dep) = alias_to_dep.get(type_name) {
            used.entry(dep.clone()).or_default().insert(key);
        } else {
            for g in globs {
                used.entry(g.clone()).or_default().insert(key.clone());
            }
        }
    }

    fn base_type_name(ty: &slime_syntax::ast::TypeExpr) -> Option<&str> {
        match &ty.kind {
            TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.as_str()),
            _ => None,
        }
    }

    fn ast_pat_catch_all(pat: &Pattern) -> bool {
        match &pat.kind {
            PatternKind::Wildcard => true,
            PatternKind::Ident { subpattern: None, .. } => true,
            PatternKind::Ident { subpattern: Some(sp), .. } => ast_pat_catch_all(sp),
            PatternKind::Or(ps) => ps.iter().any(ast_pat_catch_all),
            _ => false,
        }
    }

    fn walk_pat(
        pat: &Pattern,
        scrutinee_ty: Option<&str>,
        alias_to_dep: &BTreeMap<String, String>,
        globs: &BTreeSet<String>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut BTreeMap<String, String>,
    ) {
        match &pat.kind {
            PatternKind::Ident { name, subpattern, .. } => {
                if let Some(ty) = scrutinee_ty {
                    locals.insert(name.name.clone(), ty.to_owned());
                }
                if let Some(sp) = subpattern {
                    walk_pat(sp, scrutinee_ty, alias_to_dep, globs, used, locals);
                }
            }
            PatternKind::Path(path) => {
                if path.segments.len() >= 2 {
                    let en = &path.segments[path.segments.len() - 2].ident.name;
                    let vn = &path.segments[path.segments.len() - 1].ident.name;
                    record_for_type(en, format!("enum_meta:{en}"), alias_to_dep, globs, used);
                    record_for_type(en, format!("variant:{en}.{vn}"), alias_to_dep, globs, used);
                }
            }
            PatternKind::EnumShorthand { name, payload } => {
                if let Some(en) = scrutinee_ty {
                    record_for_type(en, format!("enum_meta:{en}"), alias_to_dep, globs, used);
                    record_for_type(en, format!("variant:{en}.{}", name.name), alias_to_dep, globs, used);
                }
                match payload {
                    EnumPatPayload::Unit => {}
                    EnumPatPayload::Tuple(ps) => {
                        for p in ps {
                            walk_pat(p, None, alias_to_dep, globs, used, locals);
                        }
                    }
                    EnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            if let Some(p) = &f.pattern {
                                walk_pat(p, None, alias_to_dep, globs, used, locals);
                            }
                        }
                    }
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                if path.segments.len() >= 2 {
                    let en = &path.segments[path.segments.len() - 2].ident.name;
                    let vn = &path.segments[path.segments.len() - 1].ident.name;
                    record_for_type(en, format!("enum_meta:{en}"), alias_to_dep, globs, used);
                    record_for_type(en, format!("variant:{en}.{vn}"), alias_to_dep, globs, used);
                }
                for p in fields {
                    walk_pat(p, None, alias_to_dep, globs, used, locals);
                }
            }
            PatternKind::Struct { path, fields, has_rest } => {
                if let Some(sn) = path.segments.last().map(|s| s.ident.name.as_str()) {
                    record_for_type(sn, format!("struct_meta:{sn}"), alias_to_dep, globs, used);
                    if !has_rest {
                        record_for_type(sn, format!("struct_shape:{sn}"), alias_to_dep, globs, used);
                    }
                    for f in fields {
                        record_for_type(
                            sn,
                            format!("field:{sn}.{}", f.name.name),
                            alias_to_dep,
                            globs,
                            used,
                        );
                        if let Some(p) = &f.pattern {
                            walk_pat(p, None, alias_to_dep, globs, used, locals);
                        }
                    }
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Slice(ps) | PatternKind::Or(ps) => {
                for p in ps {
                    walk_pat(p, scrutinee_ty, alias_to_dep, globs, used, locals);
                }
            }
            _ => {}
        }
    }

    fn walk_expr(
        expr: &Expr,
        alias_to_dep: &BTreeMap<String, String>,
        globs: &BTreeSet<String>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut BTreeMap<String, String>,
    ) {
        match &expr.kind {
            ExprKind::Path(path) if path.segments.len() >= 2 => {
                let en = &path.segments[path.segments.len() - 2].ident.name;
                let vn = &path.segments[path.segments.len() - 1].ident.name;
                record_for_type(en, format!("enum_meta:{en}"), alias_to_dep, globs, used);
                record_for_type(en, format!("variant:{en}.{vn}"), alias_to_dep, globs, used);
            }
            ExprKind::StructLit { path, fields, rest } => {
                if let Some(sn) = path.segments.last().map(|s| s.ident.name.as_str()) {
                    record_for_type(sn, format!("struct_meta:{sn}"), alias_to_dep, globs, used);
                    if rest.is_none() {
                        record_for_type(sn, format!("struct_shape:{sn}"), alias_to_dep, globs, used);
                    }
                    for f in fields {
                        record_for_type(
                            sn,
                            format!("field:{sn}.{}", f.name.name),
                            alias_to_dep,
                            globs,
                            used,
                        );
                        if let Some(val) = &f.value {
                            walk_expr(val, alias_to_dep, globs, used, locals);
                        }
                    }
                }
                if let Some(r) = rest {
                    walk_expr(r, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::Field { base, field } => {
                if let ExprKind::Path(p) = &base.kind {
                    if p.segments.len() == 1 {
                        if let Some(ty) = locals.get(&p.segments[0].ident.name).cloned() {
                            record_for_type(&ty, format!("struct_meta:{ty}"), alias_to_dep, globs, used);
                            record_for_type(
                                &ty,
                                format!("field:{ty}.{}", field.name),
                                alias_to_dep,
                                globs,
                                used,
                            );
                        }
                    }
                }
                walk_expr(base, alias_to_dep, globs, used, locals);
            }
            ExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, alias_to_dep, globs, used, locals);
                let scr_ty = match &scrutinee.kind {
                    ExprKind::Path(p) if p.segments.len() == 1 => {
                        locals.get(&p.segments[0].ident.name).cloned()
                    }
                    _ => None,
                };
                let has_catch_all = arms
                    .iter()
                    .any(|arm| arm.guard.is_none() && ast_pat_catch_all(&arm.pattern));
                if let Some(ty) = scr_ty.as_deref() {
                    record_for_type(ty, format!("enum_meta:{ty}"), alias_to_dep, globs, used);
                    if !has_catch_all {
                        record_for_type(ty, format!("enum_variants:{ty}"), alias_to_dep, globs, used);
                    }
                }
                for arm in arms {
                    walk_pat(&arm.pattern, scr_ty.as_deref(), alias_to_dep, globs, used, locals);
                    if let Some(g) = &arm.guard {
                        walk_expr(g, alias_to_dep, globs, used, locals);
                    }
                    walk_expr(&arm.body, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::Call { callee, args, .. } => {
                walk_expr(callee, alias_to_dep, globs, used, locals);
                for a in args {
                    walk_expr(&a.value, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::MethodCall { base, method, args, .. } => {
                if let ExprKind::Path(p) = &base.kind {
                    if p.segments.len() == 1 {
                        if let Some(ty) = locals.get(&p.segments[0].ident.name).cloned() {
                            record_for_type(
                                &ty,
                                format!("fn:{ty}.{}", method.name),
                                alias_to_dep,
                                globs,
                                used,
                            );
                        }
                    }
                }
                walk_expr(base, alias_to_dep, globs, used, locals);
                for a in args {
                    walk_expr(&a.value, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::Block(b) | ExprKind::Loop { body: b } => {
                walk_block(b, alias_to_dep, globs, used, locals);
            }
            ExprKind::If { pattern, cond, then_branch, else_branch } => {
                walk_expr(cond, alias_to_dep, globs, used, locals);
                if let Some(pat) = pattern {
                    let scr_ty = match &cond.kind {
                        ExprKind::Path(p) if p.segments.len() == 1 => {
                            locals.get(&p.segments[0].ident.name).cloned()
                        }
                        _ => None,
                    };
                    walk_pat(pat, scr_ty.as_deref(), alias_to_dep, globs, used, locals);
                }
                walk_block(then_branch, alias_to_dep, globs, used, locals);
                match else_branch {
                    Some(slime_syntax::ast::ElseBranch::Block(b)) => {
                        walk_block(b, alias_to_dep, globs, used, locals);
                    }
                    Some(slime_syntax::ast::ElseBranch::If(e)) => {
                        walk_expr(e, alias_to_dep, globs, used, locals);
                    }
                    None => {}
                }
            }
            ExprKind::While { pattern, cond, body } => {
                walk_expr(cond, alias_to_dep, globs, used, locals);
                if let Some(pat) = pattern {
                    let scr_ty = match &cond.kind {
                        ExprKind::Path(p) if p.segments.len() == 1 => {
                            locals.get(&p.segments[0].ident.name).cloned()
                        }
                        _ => None,
                    };
                    walk_pat(pat, scr_ty.as_deref(), alias_to_dep, globs, used, locals);
                }
                walk_block(body, alias_to_dep, globs, used, locals);
            }
            ExprKind::For { iter, body, .. } => {
                walk_expr(iter, alias_to_dep, globs, used, locals);
                walk_block(body, alias_to_dep, globs, used, locals);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                walk_expr(lhs, alias_to_dep, globs, used, locals);
                walk_expr(rhs, alias_to_dep, globs, used, locals);
            }
            ExprKind::Unary { expr: inner, .. } | ExprKind::Try { expr: inner } => {
                walk_expr(inner, alias_to_dep, globs, used, locals);
            }
            ExprKind::Tuple(es) | ExprKind::Array(es) => {
                for e in es {
                    walk_expr(e, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::Return { value: Some(e) } | ExprKind::Break { value: Some(e) } => {
                walk_expr(e, alias_to_dep, globs, used, locals);
            }
            ExprKind::Closure { body, .. } => {
                walk_expr(body, alias_to_dep, globs, used, locals);
            }
            ExprKind::Assert { cond, message } => {
                walk_expr(cond, alias_to_dep, globs, used, locals);
                if let Some(m) = message {
                    walk_expr(m, alias_to_dep, globs, used, locals);
                }
            }
            ExprKind::Index { base, index } => {
                walk_expr(base, alias_to_dep, globs, used, locals);
                walk_expr(index, alias_to_dep, globs, used, locals);
            }
            ExprKind::Provide { providers, body } => {
                for p in providers {
                    walk_expr(p, alias_to_dep, globs, used, locals);
                }
                walk_block(body, alias_to_dep, globs, used, locals);
            }
            _ => {}
        }
    }

    fn walk_block(
        block: &Block,
        alias_to_dep: &BTreeMap<String, String>,
        globs: &BTreeSet<String>,
        used: &mut BTreeMap<String, BTreeSet<String>>,
        locals: &mut BTreeMap<String, String>,
    ) {
        for s in &block.stmts {
            match &s.kind {
                StmtKind::Let { pattern, ty, init, else_branch, .. } => {
                    walk_expr(init, alias_to_dep, globs, used, locals);
                    let ty_name = ty.as_ref().and_then(base_type_name).or_else(|| match &init.kind {
                        ExprKind::StructLit { path, .. } => path.segments.last().map(|s| s.ident.name.as_str()),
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
                    walk_pat(pattern, ty_name, alias_to_dep, globs, used, locals);
                    if let Some(el) = else_branch {
                        walk_block(el, alias_to_dep, globs, used, locals);
                    }
                }
                StmtKind::Assign { target, value, .. } => {
                    walk_expr(target, alias_to_dep, globs, used, locals);
                    walk_expr(value, alias_to_dep, globs, used, locals);
                }
                StmtKind::Expr { expr, .. } => {
                    walk_expr(expr, alias_to_dep, globs, used, locals);
                }
                StmtKind::Item(_) | StmtKind::Empty => {}
            }
        }
        if let Some(tail) = &block.tail {
            walk_expr(tail, alias_to_dep, globs, used, locals);
        }
    }

    for item in &module.items {
        match &item.kind {
            ItemKind::Fn(f) => {
                let mut locals = BTreeMap::new();
                for p in &f.params {
                    if let Some(ty) = p.ty.as_ref().and_then(base_type_name) {
                        locals.insert(p.name.name.clone(), ty.to_owned());
                    }
                }
                if let Some(body) = &f.body {
                    walk_block(body, alias_to_dep, globs, used, &mut locals);
                }
            }
            ItemKind::Test(t) => {
                let mut locals = BTreeMap::new();
                walk_block(&t.body, alias_to_dep, globs, used, &mut locals);
            }
            ItemKind::Impl(imp) => {
                for assoc in &imp.items {
                    if let ItemKind::Fn(m) = &assoc.kind {
                        let mut locals = BTreeMap::new();
                        for p in &m.params {
                            if let Some(ty) = p.ty.as_ref().and_then(base_type_name) {
                                locals.insert(p.name.name.clone(), ty.to_owned());
                            }
                        }
                        if let Some(body) = &m.body {
                            walk_block(body, alias_to_dep, globs, used, &mut locals);
                        }
                    }
                }
            }
            ItemKind::Const(c) => {
                let mut locals = BTreeMap::new();
                if let Some(v) = &c.value {
                    walk_expr(v, alias_to_dep, globs, used, &mut locals);
                }
            }
            _ => {}
        }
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
