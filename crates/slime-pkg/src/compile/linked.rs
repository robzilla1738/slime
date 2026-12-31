//! Linked entry diagnostics for editor and compiler queries on the same live workspace.
use super::{check_graph, LinkedSource, PackageGraph, TargetKind};
use crate::graph::{topo_sort, ResolvedPackage};
use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use std::collections::{BTreeMap, BTreeSet};

/// Only facts whose spans belong to the requested entry can be presented
/// at offsets in the editor's active buffer.
#[derive(Default)]
pub struct LinkedEntry {
    /// Diagnostics with labels and fixes remapped into the active file.
    pub diagnostics: Vec<Diagnostic>,
    /// Asset requests observed by a successful linked type check.
    pub embeds: Vec<slime_check::EmbedRequest>,
    /// Inferred capability names by the source range of each function in the active file.
    pub inferred_caps: BTreeMap<(u32, u32), BTreeSet<String>>,
    /// Source ranges of non-`main` `pub fn` items that transitively require `Console`,
    /// keyed by linked source name (`"{pkg}/{rel_path}"`).
    pub console_fns_by_file: BTreeMap<String, BTreeSet<(u32, u32)>>,
}

/// Link the transitive inputs of a loaded entry, including unsaved dependency
/// edits. The temporary graph is never used for builds, caching or lockfiles.
pub fn check_linked_entry<'a>(
    root: &str,
    file: FileId,
    target: TargetKind,
    lookup: impl Fn(&str) -> Option<(&'a ResolvedPackage, &'a str)>,
) -> Option<LinkedEntry> {
    check_linked_entry_inner(root, file, target, lookup, false)
}

/// Same as [`check_linked_entry`], plus HIR unresolved-import checks and MIR
/// lowering/verification so batch tools like `slime fix` never miss MIR errors
/// (`@no_alloc`, exclusivity, etc.) on linked package entries.
pub fn check_linked_entry_with_mir<'a>(
    root: &str,
    file: FileId,
    target: TargetKind,
    lookup: impl Fn(&str) -> Option<(&'a ResolvedPackage, &'a str)>,
) -> Option<LinkedEntry> {
    check_linked_entry_inner(root, file, target, lookup, true)
}

fn check_linked_entry_inner<'a>(
    root: &str,
    file: FileId,
    target: TargetKind,
    lookup: impl Fn(&str) -> Option<(&'a ResolvedPackage, &'a str)>,
    run_mir: bool,
) -> Option<LinkedEntry> {
    let mut packages = BTreeMap::new();
    let mut edges = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(name) = pending.pop() {
        if packages.contains_key(&name) {
            continue;
        }
        let (snapshot, text) = lookup(&name)?;
        let mut package = snapshot.clone();
        text.clone_into(&mut package.entry_source);
        package.public_items.clear();
        package.private_items.clear();
        package.imports.clear();
        pending.extend(package.deps.values().cloned());
        edges.insert(name.clone(), package.deps.values().cloned().collect());
        packages.insert(name, package);
    }
    let entry = packages.get(root)?;
    let label = format!(
        "{root}/{}",
        entry.entry_file.strip_prefix(&entry.root).ok()?.display()
    );
    let mut graph = PackageGraph {
        target,
        root_name: root.to_owned(),
        packages,
        topo_order: topo_sort(&edges),
        warnings: Vec::new(),
    };
    let mut sources = SourceMap::new();
    let result = LinkedSource::resolve(&mut graph, &mut sources)
        .and_then(|linked| check_graph(&graph, linked, None, None));
    let source_names: BTreeMap<FileId, String> = sources
        .files()
        .map(|s| (s.id(), s.name().to_owned()))
        .collect();
    let active = sources.files().find(|source| source.name() == label)?.id();
    let mut report = LinkedEntry::default();
    let diagnostics = match result {
        Ok(checked) => {
            report.embeds.extend(checked.check.embed_requests.clone());
            for (id, caps) in &checked.check.inferred_caps {
                if let Some(f) = checked.hir.fns.get(id) {
                    if f.span.file == active {
                        report
                            .inferred_caps
                            .insert((f.span.start, f.span.end), caps.clone());
                    }
                }
            }
            if run_mir {
                // `infer_private_uses` omits `FnPrint`/`FnPrintln`/`FnDbg`; reuse the
                // shared transitive `Console` reachability scan from `slime-check`.
                for id in slime_check::console_reaching_fns(&checked.hir, &checked.check) {
                    if let Some(f) = checked.hir.fns.get(&id) {
                        if f.vis.is_pub() && f.name != "main" && f.body.is_some() {
                            if let Some(src_name) = source_names.get(&f.span.file) {
                                report
                                    .console_fns_by_file
                                    .entry(src_name.clone())
                                    .or_default()
                                    .insert((f.span.start, f.span.end));
                            }
                        }
                    }
                }
            }
            let mut diagnostics = checked.hir.diagnostics.as_slice().to_vec();
            diagnostics.extend_from_slice(checked.check.diagnostics.as_slice());
            if run_mir {
                let mut import_diags = Vec::new();
                slime_hir::check_unresolved_imports(&checked.hir, &mut import_diags);
                diagnostics.extend(import_diags);
                if !diagnostics.iter().any(Diagnostic::is_error) {
                    let normalize_resources = |pkg: &ResolvedPackage| -> BTreeSet<String> {
                        pkg.manifest
                            .resources
                            .iter()
                            .map(|p| p.to_string_lossy().replace('\\', "/"))
                            .collect()
                    };
                    let root_resources = normalize_resources(&graph.packages[&graph.root_name]);
                    let mut resources_by_file = Vec::new();
                    for (pkg_name, files) in &checked.package_files {
                        if let Some(pkg) = graph.packages.get(pkg_name) {
                            let set = normalize_resources(pkg);
                            for &fid in files {
                                resources_by_file.push((fid, set.clone()));
                            }
                        }
                    }
                    let mir_res = slime_lower::with_declared_resources_by_file(
                        resources_by_file,
                        Some(root_resources),
                        || {
                            slime_lower::lower_to_mir_with_profile(
                                &graph.root_name,
                                &checked.hir,
                                &checked.check,
                                slime_lower::BuildProfile::Dev,
                            )
                        },
                    )
                    .and_then(|mut mir| {
                        mir.target = Some(graph.target.as_str().to_owned());
                        slime_lower::verify_mir(&mut mir)?;
                        Ok(mir)
                    });
                    if let Err(mir_diags) = mir_res {
                        diagnostics.extend(mir_diags);
                    }
                }
            }
            diagnostics
        }
        Err(errors) => errors,
    };
    for mut diagnostic in diagnostics {
        // A dependency error can stop linking before the entry is checked.
        // Keep it visible, but never relabel its byte offsets as entry sites.
        if let Some((source, pos, _)) = diagnostic.primary_span().and_then(|s| sources.locate(s)) {
            if source.id() != active {
                diagnostic.message =
                    format!("{}:{}: {}", source.name(), pos.line, diagnostic.message);
            }
        }
        diagnostic.labels.retain_mut(|label| {
            if label.span.file != active {
                return false;
            }
            label.span.file = file;
            true
        });
        diagnostic.suggestions.retain_mut(|fix| {
            if fix.span.file != active {
                return false;
            }
            fix.span.file = file;
            true
        });
        report.diagnostics.push(diagnostic);
    }
    Some(report)
}
