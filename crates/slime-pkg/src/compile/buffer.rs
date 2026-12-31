//! Resident package checking for an editor with one active overlay.
use super::{check_graph, LinkedSource, Manifest, PackageGraph, TargetKind};
use slime_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use slime_hir::HirModule;
#[cfg(unix)]
use std::collections::BTreeSet;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct DiskStamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
    nlink: u64,
    mode: u32,
}

#[cfg(unix)]
impl DiskStamp {
    fn read(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let stamp = Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            nlink: meta.nlink(),
            mode: meta.mode(),
        };
        // Require sub-second timestamps so rapid same-size edits never alias.
        (stamp.mtime_nsec != 0 || stamp.ctime_nsec != 0).then_some(stamp)
    }
}

#[cfg(unix)]
struct DiskWatch {
    root: PathBuf,
    entry: PathBuf,
    overlay_is_file: bool,
    files: Vec<(PathBuf, DiskStamp)>,
    members: BTreeSet<PathBuf>,
    aliases: Vec<(PathBuf, PathBuf)>,
    roots: Vec<PathBuf>,
}

#[cfg(unix)]
impl DiskWatch {
    fn capture(graph: &PackageGraph, entry: &Path) -> Option<Self> {
        let root = graph.packages.get(&graph.root_name)?.root.clone();
        let mut files = Vec::new();
        let mut members = BTreeSet::new();
        let mut aliases = Vec::new();
        let mut roots = Vec::with_capacity(graph.packages.len());
        for pkg in graph.packages.values() {
            roots.push(pkg.root.clone());
            let manifest = pkg.root.join("slime.toml");
            files.push((manifest.clone(), DiskStamp::read(&manifest)?));
            for alias in &pkg.resolution_aliases {
                aliases.push((alias.clone(), pkg.root.clone()));
            }
            members.insert(pkg.entry_file.clone());
            if pkg.entry_file != entry {
                files.push((pkg.entry_file.clone(), DiskStamp::read(&pkg.entry_file)?));
            }
            for src in pkg.sources.keys() {
                members.insert(src.clone());
                if src != entry {
                    files.push((src.clone(), DiskStamp::read(src)?));
                }
            }
        }
        Some(Self {
            root,
            entry: entry.to_owned(),
            overlay_is_file: DiskStamp::read(entry).is_some(),
            files,
            members,
            aliases,
            roots,
        })
    }

    fn matches(&self, path: &Path, target: TargetKind, graph_target: TargetKind) -> bool {
        if target != graph_target || path != self.entry {
            return false;
        }
        // Reject if a closer manifest appeared between the buffer and package root.
        let Some(mut dir) = path.parent() else {
            return false;
        };
        while dir != self.root {
            if dir.join("slime.toml").exists() {
                return false;
            }
            let Some(parent) = dir.parent() else {
                return false;
            };
            dir = parent;
        }
        // Accept an edited/saved overlay file only while it remains a regular file
        // (matching `load_graph`'s non-symlink source checks).
        if DiskStamp::read(path).is_some() != self.overlay_is_file {
            return false;
        }
        if !self
            .aliases
            .iter()
            .all(|(alias, root)| std::fs::canonicalize(alias).is_ok_and(|p| p == *root))
        {
            return false;
        }
        if !self
            .files
            .iter()
            .all(|(file, expected)| DiskStamp::read(file) == Some(*expected))
        {
            return false;
        }
        let mut seen = BTreeSet::new();
        let mut ok = true;
        crate::ResolvedPackage::visit_source_roots(
            self.roots.iter().map(PathBuf::as_path),
            |root, result| {
                match result {
                    Ok(paths) if std::fs::canonicalize(root).is_ok_and(|p| p == root) => {
                        for p in paths {
                            seen.insert(p);
                        }
                    }
                    _ => ok = false,
                }
            },
        );
        ok && seen == self.members
    }
}

/// One immutable, fully checked revision. Edits are always relative to this
/// revision, never to a partially checked or rejected change.
#[derive(Default)]
pub struct BufferSession {
    clean: Option<Clean>,
}

struct Clean {
    graph: PackageGraph,
    hir: HirModule,
    file: FileId,
    #[cfg(unix)]
    disk: Option<DiskWatch>,
}

/// Package diagnostics and the source positions for its outline.
pub struct BufferReport<'a> {
    /// Diagnostics for this revision, in the current buffer's coordinates.
    pub diagnostics: Vec<Diagnostic>,
    /// Absent when the editor needs syntax recovery or a module-local outline.
    pub outline: Option<BufferOutline<'a>>,
}

/// Declaration index of the checked snapshot plus the two possible shifts.
pub struct BufferOutline<'a> {
    /// Original checked declarations. Function bodies may be stale.
    pub declarations: &'a HirModule,
    /// Source file containing the entry declarations.
    pub file: FileId,
    edit: Edit,
    /// Whether the previous package check could be reused.
    pub reused: bool,
}

#[derive(Default)]
struct Edit {
    prefix: i64,
    after: u32,
    delta: i64,
}

impl BufferOutline<'_> {
    /// Map declaration bounds into the new source. Only the last byte of
    /// the edited function and declarations following it move with its body.
    pub fn relocate(&self, span: Span) -> Span {
        let offset = |n: u32| {
            let delta = if n >= self.edit.after {
                self.edit.delta
            } else {
                0
            };
            u32::try_from(i64::from(n) + self.edit.prefix + delta)
                .expect("validated declaration span")
        };
        Span::new(span.file, offset(span.start), offset(span.end))
    }
}

impl BufferReport<'_> {
    fn full(diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            diagnostics,
            outline: None,
        }
    }
}

// Only complete ordinary line comments can be dropped without changing
// the first token, doc attributes, or a surrounding comment/string.
fn prefix_len(mut source: &str) -> usize {
    let size = source.len();
    while let Some(comment) = source.strip_prefix("//") {
        let Some((line, rest)) = comment.split_once('\n') else {
            break;
        };
        if line.starts_with(['/', '!']) || line.contains('\r') {
            break;
        }
        source = rest;
    }
    size - source.len()
}

impl Clean {
    fn matches(&self, graph: &PackageGraph) -> bool {
        let prior = &self.graph;
        prior.target == graph.target
            && prior.root_name == graph.root_name
            && prior.topo_order == graph.topo_order
            && prior.packages.len() == graph.packages.len()
            && graph.packages.iter().all(|(name, pkg)| {
                prior.packages.get(name).is_some_and(|old| {
                    old.root == pkg.root
                        && old.entry_file == pkg.entry_file
                        && old.manifest_source == pkg.manifest_source
                        && old.deps == pkg.deps
                        && old.sources == pkg.sources
                        && (name == &graph.root_name || old.entry_source == pkg.entry_source)
                })
            })
    }

    fn outline(&self) -> BufferOutline<'_> {
        BufferOutline {
            declarations: &self.hir,
            file: self.file,
            edit: Edit::default(),
            reused: false,
        }
    }

    fn reuse(&self, text: &str) -> Option<(Edit, Vec<Diagnostic>)> {
        let old = &self.graph.packages[&self.graph.root_name].entry_source;
        let (a, b) = (prefix_len(old), prefix_len(text));
        let mut edit = Edit {
            prefix: b as i64 - a as i64,
            ..Edit::default()
        };
        let mut diagnostics = Vec::new();
        if old[a..] != text[b..] {
            let adjusted;
            let next = if a == b {
                text
            } else {
                adjusted = format!("{}{}", &old[..a], &text[b..]);
                &adjusted
            };
            let (span, mut errors) =
                crate::buffer_leaf::check_leaf(&self.hir, self.file, old, next, self.graph.target)?;
            edit.after = span.end;
            edit.delta = next.len() as i64 - old.len() as i64;
            let shift = |span: &mut Span| -> Option<()> {
                if span.file != self.file {
                    return None;
                }
                span.start = u32::try_from(i64::from(span.start) + edit.prefix).ok()?;
                span.end = u32::try_from(i64::from(span.end) + edit.prefix).ok()?;
                Some(())
            };
            for diagnostic in &mut errors {
                for label in &mut diagnostic.labels {
                    shift(&mut label.span)?;
                }
                for suggestion in &mut diagnostic.suggestions {
                    shift(&mut suggestion.span)?;
                }
            }
            diagnostics = errors;
        }
        Some((edit, diagnostics))
    }
}

/// Check a single buffer without retaining a snapshot.
pub fn check_buffer(path: &Path, text: &str, target: TargetKind) -> Option<Vec<Diagnostic>> {
    BufferSession::default()
        .check(path, text, target)
        .map(|report| report.diagnostics)
}

impl BufferSession {
    /// Resolve disk inputs anew, including manifests, aliases and package
    /// membership. Install the active text before linking. Loose files use
    /// the caller's file-local diagnostics.
    pub fn check(
        &mut self,
        path: &Path,
        text: &str,
        target: TargetKind,
    ) -> Option<BufferReport<'_>> {
        // Follow directory aliases (including /tmp on macOS) but leave the
        // source itself to the package walk's regular-file checks.
        let parent = path.parent()?;
        let directory = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let canonical = match directory.canonicalize() {
            Ok(dir) => dir.join(path.file_name()?),
            Err(error) => {
                return Some(BufferReport::full(vec![Diagnostic::error(format!(
                    "cannot resolve source directory: {error}"
                ))
                .with_code("E0201")]))
            }
        };
        let path = canonical.as_path();
        #[cfg(unix)]
        if self.clean.as_ref().is_some_and(|clean| {
            clean
                .disk
                .as_ref()
                .is_some_and(|disk| disk.matches(path, target, clean.graph.target))
        }) {
            if let Some((edit, diagnostics)) = self.clean.as_ref()?.reuse(text) {
                let outline = BufferOutline {
                    edit,
                    reused: true,
                    ..self.clean.as_ref()?.outline()
                };
                return Some(BufferReport {
                    diagnostics,
                    outline: Some(outline),
                });
            }
        }
        let (root, manifest) = match Manifest::for_source(path) {
            Ok(owner) => owner?,
            Err(error) => {
                return Some(BufferReport::full(vec![
                    Diagnostic::error(error).with_code("E0201")
                ]))
            }
        };
        let name = manifest.package?.name;
        let relative = path.strip_prefix(&root).ok()?;
        let label = format!("{name}/{}", relative.display());
        let mut graph = match crate::graph::load_graph(&root, target, None, Some((path, text))) {
            Ok(graph) => graph,
            Err(errors) => return Some(BufferReport::full(errors)),
        };
        let package = graph.packages.get(&name)?;
        let entry = path == package.entry_file;
        if !entry && !package.sources.contains_key(path) {
            return None;
        }
        if entry && self.clean.as_ref().is_some_and(|c| c.matches(&graph)) {
            if let Some((edit, diagnostics)) = self.clean.as_ref()?.reuse(text) {
                let outline = BufferOutline {
                    edit,
                    reused: true,
                    ..self.clean.as_ref()?.outline()
                };
                return Some(BufferReport {
                    diagnostics,
                    outline: Some(outline),
                });
            }
        }
        let mut sources = SourceMap::new();
        let result = LinkedSource::resolve(&mut graph, &mut sources)
            .and_then(|linked| check_graph(&graph, linked, None, None));
        let active = sources
            .files()
            .find(|file| file.name() == label)
            .map(|file| file.id());
        if !entry && active.is_none() {
            return None;
        }
        let mut diagnostics = match result {
            Ok(checked)
                if entry
                    && active.is_some()
                    && checked.check.embed_requests.is_empty()
                    && checked.check.diagnostics.is_empty()
                    && checked.hir.diagnostics.is_empty() =>
            {
                let clean = self.clean.insert(Clean {
                    #[cfg(unix)]
                    disk: DiskWatch::capture(&graph, path),
                    graph,
                    hir: checked.hir,
                    file: active?,
                });
                return Some(BufferReport {
                    diagnostics: Vec::new(),
                    outline: Some(clean.outline()),
                });
            }
            Ok(checked) => {
                let mut diagnostics = checked.hir.diagnostics.into_vec();
                diagnostics.extend(checked.check.diagnostics.into_vec());
                diagnostics
            }
            Err(errors) => errors,
        };
        for diagnostic in &mut diagnostics {
            // An offset from another source cannot be displayed in this buffer.
            if let Some((file, pos, _)) = diagnostic
                .primary_span()
                .and_then(|span| sources.locate(span))
            {
                if Some(file.id()) != active {
                    diagnostic.message =
                        format!("{}:{}: {}", file.name(), pos.line, diagnostic.message);
                }
            }
            diagnostic
                .labels
                .retain(|label| Some(label.span.file) == active);
            diagnostic
                .suggestions
                .retain(|fix| Some(fix.span.file) == active);
        }
        Some(BufferReport::full(diagnostics))
    }
}
