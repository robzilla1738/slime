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
use slime_hir::{DefHash, Hasher, HirModule};
use slime_pkg::{
    parse_use_lines, resolve_package_graph, scan_top_level_visibility, ImportDecl, Manifest,
    PackageInterface, TargetKind,
};

use crate::db::{SlimeDb, UpdateReport};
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
    /// True iff the package's public interface hash (signatures, effects, visibility, types) changed.
    pub pub_iface_changed: bool,
    /// True iff private/implementation body hash changed while public interface stayed identical.
    pub private_body_changed: bool,
    /// Downstream packages invalidated and rechecked because of a public interface change.
    pub invalidated_dependents: Vec<String>,
    /// Downstream packages safely reused because only private/body code changed.
    pub reused_dependents: Vec<String>,
    /// Active compilation target.
    pub target: TargetKind,
}

/// Snapshot of one loaded package inside [`WorkspaceState`].
#[derive(Clone, Debug)]
pub struct LoadedPackage {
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
    /// Current public interface hash (spans, comments, and private bodies excluded).
    pub pub_iface_hash: DefHash,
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

        let mut ws = WorkspaceState {
            root_dir: dir,
            target,
            ..WorkspaceState::default()
        };

        let mut loaded_names = Vec::with_capacity(graph.topo_order.len());
        for pkg_name in &graph.topo_order {
            let rp = &graph.packages[pkg_name];
            let entry_canon = canonical_path_string(&rp.entry_file);
            let text = fs::read_to_string(&rp.entry_file).unwrap_or_default();
            let report = self.set_file(entry_canon.clone(), &text);
            let (pub_hash, body_hash) = self.compute_pkg_hashes(&rp.name, &rp.version, target, report.file, &rp.public_items);
            ws.path_to_pkg.insert(entry_canon.clone(), rp.name.clone());
            for dep_canon in rp.deps.values() {
                ws.rev_deps
                    .entry(dep_canon.clone())
                    .or_default()
                    .insert(rp.name.clone());
            }
            ws.packages.insert(
                rp.name.clone(),
                LoadedPackage {
                    name: rp.name.clone(),
                    version: rp.version.clone(),
                    root: rp.root.clone(),
                    entry_file: rp.entry_file.clone(),
                    deps: rp.deps.clone(),
                    pub_iface_hash: pub_hash,
                    body_hash,
                    public_items: rp.public_items.clone(),
                    private_items: rp.private_items.clone(),
                    imports: rp.imports.clone(),
                    cross_diagnostics: Vec::new(),
                },
            );
            loaded_names.push(rp.name.clone());
        }

        self.workspace = Some(ws);
        self.recheck_cross_pkg_set(&loaded_names);
        Ok(loaded_names)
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

        let mut ws = WorkspaceState {
            root_dir: dir.clone(),
            target,
            ..WorkspaceState::default()
        };
        let mut loaded = Vec::new();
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
            for pkg_name in &graph.topo_order {
                if ws.packages.contains_key(pkg_name) {
                    continue;
                }
                let rp = &graph.packages[pkg_name];
                let entry_canon = canonical_path_string(&rp.entry_file);
                let text = fs::read_to_string(&rp.entry_file).unwrap_or_default();
                let report = self.set_file(entry_canon.clone(), &text);
                let (pub_hash, body_hash) = self.compute_pkg_hashes(&rp.name, &rp.version, target, report.file, &rp.public_items);
                ws.path_to_pkg.insert(entry_canon, rp.name.clone());
                for dep_canon in rp.deps.values() {
                    ws.rev_deps
                        .entry(dep_canon.clone())
                        .or_default()
                        .insert(rp.name.clone());
                }
                ws.packages.insert(
                    rp.name.clone(),
                    LoadedPackage {
                        name: rp.name.clone(),
                        version: rp.version.clone(),
                        root: rp.root.clone(),
                        entry_file: rp.entry_file.clone(),
                        deps: rp.deps.clone(),
                        pub_iface_hash: pub_hash,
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
        if !all_errors.is_empty() {
            return Err(all_errors);
        }

        self.workspace = Some(ws);
        self.recheck_cross_pkg_set(&loaded);
        Ok(loaded)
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
        let file_report = self.set_file(key.clone(), &text);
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
                private_body_changed: false,
                invalidated_dependents: Vec::new(),
                reused_dependents: Vec::new(),
                target: self
                    .workspace
                    .as_ref()
                    .map(|w| w.target)
                    .unwrap_or(TargetKind::Native),
            };
        };

        let target = self
            .workspace
            .as_ref()
            .map(|w| w.target)
            .unwrap_or(TargetKind::Native);
        let version = self
            .workspace
            .as_ref()
            .and_then(|w| w.packages.get(&pkg_name))
            .map(|p| p.version.clone())
            .unwrap_or_else(|| "0.1.0".to_string());

        let (public_items, private_items) = scan_top_level_visibility(&text);
        let imports = parse_use_lines(&text);
        let (new_pub_hash, new_body_hash) =
            self.compute_pkg_hashes(&pkg_name, &version, target, fid, &public_items);

        let (pub_iface_changed, private_body_changed, all_deps) = {
            let Some(ws) = self.workspace.as_mut() else {
                return PackageUpdateReport {
                    package: None,
                    file: fid,
                    file_report,
                    pub_iface_changed: false,
                    private_body_changed: false,
                    invalidated_dependents: Vec::new(),
                    reused_dependents: Vec::new(),
                    target,
                };
            };
            ws.overlays.insert(key);
            let dependents = transitive_dependents(&ws.rev_deps, &pkg_name);
            let Some(pkg) = ws.packages.get_mut(&pkg_name) else {
                return PackageUpdateReport {
                    package: Some(pkg_name),
                    file: fid,
                    file_report,
                    pub_iface_changed: false,
                    private_body_changed: false,
                    invalidated_dependents: Vec::new(),
                    reused_dependents: Vec::new(),
                    target,
                };
            };
            let pub_changed = pkg.pub_iface_hash != new_pub_hash
                || pkg.public_items != public_items
                || pkg.private_items != private_items;
            let body_changed = !pub_changed && pkg.body_hash != new_body_hash;
            pkg.pub_iface_hash = new_pub_hash;
            pkg.body_hash = new_body_hash;
            pkg.public_items = public_items;
            pkg.private_items = private_items;
            pkg.imports = imports;
            (pub_changed, body_changed, dependents)
        };

        // Always refresh the edited package's own cross-package checks (in case its `use` lines changed).
        let mut to_recheck = vec![pkg_name.clone()];
        let (invalidated_dependents, reused_dependents) = if pub_iface_changed {
            to_recheck.extend(all_deps.iter().cloned());
            (all_deps, Vec::new())
        } else {
            (Vec::new(), all_deps)
        };
        self.recheck_cross_pkg_set(&to_recheck);

        PackageUpdateReport {
            package: Some(pkg_name),
            file: fid,
            file_report,
            pub_iface_changed,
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
        name: &str,
        version: &str,
        target: TargetKind,
        file: FileId,
        public_items: &BTreeSet<String>,
    ) -> (DefHash, DefHash) {
        let Some(hir) = self.hir(file) else {
            return (DefHash(0), DefHash(0));
        };
        let iface = PackageInterface::from_hir(name, version, &[target], hir, public_items);
        let mut ph = Hasher::new();
        ph.write_str(target.as_str());
        ph.write_str(&iface.to_json());
        // Include sorted public item set so adding/removing `pub` on constants/aliases also invalidates.
        ph.write_u64(public_items.len() as u64);
        for item in public_items {
            ph.write_str(item);
        }
        let body_hash = self.file_combined_hash(file).unwrap_or(DefHash(0));
        (ph.finish(), body_hash)
    }

    fn recheck_cross_pkg_set(&mut self, pkg_names: &[String]) {
        let Some(ws) = self.workspace.as_mut() else {
            return;
        };
        for pkg_name in pkg_names {
            ws.cross_checks_run += 1;
            let Some(pkg) = ws.packages.get(pkg_name) else {
                continue;
            };
            let imports = pkg.imports.clone();
            let deps = pkg.deps.clone();
            let mut diags = Vec::new();
            for imp in &imports {
                let Some(dep_alias) = imp.path.first() else {
                    continue;
                };
                let Some(dep_canon) = deps.get(dep_alias) else {
                    continue;
                };
                let Some(dep_pkg) = ws.packages.get(dep_canon) else {
                    continue;
                };
                if imp.item == "*" {
                    continue;
                }
                if dep_pkg.private_items.contains(&imp.item) {
                    diags.push(
                        Diagnostic::error(format!(
                            "cannot import private item `{}` from package `{dep_canon}` into `{pkg_name}` (line {})",
                            imp.item, imp.line
                        ))
                        .with_code("E0210"),
                    );
                } else if !dep_pkg.public_items.contains(&imp.item) {
                    diags.push(
                        Diagnostic::error(format!(
                            "item `{}` is not exported by package `{dep_canon}` (imported by `{pkg_name}` at line {})",
                            imp.item, imp.line
                        ))
                        .with_code("E0203"),
                    );
                }
            }
            if let Some(pkg_mut) = ws.packages.get_mut(pkg_name) {
                pkg_mut.cross_diagnostics = diags;
            }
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
