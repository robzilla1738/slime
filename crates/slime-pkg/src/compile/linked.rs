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
    /// Inferred capability names by the source range of each function.
    pub inferred_caps: BTreeMap<(u32, u32), BTreeSet<String>>,
}

/// Link the transitive inputs of a loaded entry, including unsaved dependency
/// edits. The temporary graph is never used for builds, caching or lockfiles.
pub fn check_linked_entry<'a>(
    root: &str,
    file: FileId,
    target: TargetKind,
    lookup: impl Fn(&str) -> Option<(&'a ResolvedPackage, &'a str)>,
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
    let active = sources.files().find(|source| source.name() == label)?.id();
    let mut report = LinkedEntry::default();
    let diagnostics = match result {
        Ok(checked) => {
            report.embeds.extend(checked.check.embed_requests);
            for (id, caps) in checked.check.inferred_caps {
                if let Some(f) = checked.hir.fns.get(&id) {
                    if f.span.file == active {
                        report
                            .inferred_caps
                            .insert((f.span.start, f.span.end), caps);
                    }
                }
            }
            let mut diagnostics = checked.hir.diagnostics.into_vec();
            diagnostics.extend(checked.check.diagnostics.into_vec());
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
