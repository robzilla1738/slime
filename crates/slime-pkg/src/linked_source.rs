//! Resolve each parsed source module in its own namespace. Only declarations
//! receive canonical names. References are looked up by HIR after local scope
//! resolution, and every syntax node keeps its original file and byte range.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use slime_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use slime_hir::ModuleScopes;
use slime_syntax::{
    ast::{Ident, Item, ItemKind, Module},
    parse_with_edition, Edition,
};

use crate::{graph::collect_imports, mangle_sym, ImportDecl, PackageGraph, ResolvedPackage};

type Names = BTreeMap<String, String>;

pub(crate) struct LinkedSource {
    pub module: Module,
    pub source_roots: HashMap<FileId, std::path::PathBuf>,
    pub source_editions: HashMap<FileId, Edition>,
    pub dependency_files: BTreeSet<FileId>,
    pub scopes: ModuleScopes,
    pub text: String,
}

#[derive(Default)]
struct Resolver {
    source_roots: HashMap<FileId, std::path::PathBuf>,
    source_editions: HashMap<FileId, Edition>,
    scopes: ModuleScopes,
    items: Vec<Item>,
    diagnostics: Vec<Diagnostic>,
    declarations: BTreeMap<FileId, Vec<(Span, String)>>,
    exports: BTreeMap<String, Names>,
    private: BTreeMap<String, BTreeSet<String>>,
    std_exports: BTreeMap<String, Names>,
    std_files: BTreeSet<FileId>,
}

impl LinkedSource {
    pub fn resolve(
        graph: &mut PackageGraph,
        sources: &mut SourceMap,
    ) -> Result<Self, Vec<Diagnostic>> {
        let mut linker = Resolver::default();
        let mut module = Module {
            edition: graph.packages[&graph.root_name].edition(),
            span: Span::DUMMY,
            inner_docs: vec![],
            attrs: vec![],
            items: vec![],
        };
        let mut dependency_files = BTreeSet::new();
        for name in &graph.topo_order {
            let pkg = graph.packages.get_mut(name).expect("resolved package");
            let root = *name == graph.root_name;
            let start = linker.items.len();
            let (parsed, exports) = linker.resolve_unit(pkg, root, sources);
            if root {
                module.span = parsed.span;
                module.inner_docs = parsed.inner_docs;
                module.attrs = parsed.attrs;
            } else {
                dependency_files.extend(linker.items[start..].iter().map(|item| item.span.file));
            }
            linker
                .private
                .insert(name.clone(), pkg.private_items.clone());
            linker.exports.insert(name.clone(), exports);
        }
        if linker.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(linker.diagnostics);
        }
        dependency_files.extend(linker.std_files);
        module.items = linker.items;
        // Retain a human-readable listing for API consumers. It is never
        // reparsed, and plays no part in resolution or source locations.
        let mut text = String::new();
        for (id, mut edits) in linker.declarations {
            let file = sources.get(id).expect("registered source");
            text.push_str(&format!("// === {} ===\n", file.name()));
            let mut cursor = 0;
            edits.sort_by_key(|(span, _)| span.start);
            for (span, name) in edits {
                text.push_str(&file.source()[cursor..span.start as usize]);
                text.push_str(&name);
                cursor = span.end as usize;
            }
            text.push_str(&file.source()[cursor..]);
            text.push('\n');
        }
        Ok(Self {
            module,
            source_roots: linker.source_roots,
            source_editions: linker.source_editions,
            scopes: linker.scopes,
            dependency_files,
            text,
        })
    }
}

impl Resolver {
    fn resolve_unit(
        &mut self,
        pkg: &mut ResolvedPackage,
        root: bool,
        sources: &mut SourceMap,
    ) -> (Module, Names) {
        let entry = pkg.entry_file.clone();
        let mut parsed = self.parse_file(pkg, &entry, &pkg.entry_source, sources);
        let directory = entry.parent().unwrap_or(&pkg.root).to_owned();
        let mut unit = Unit {
            pkg,
            root,
            sources,
            linker: self,
        };
        let exports = unit.resolve(
            std::mem::take(&mut parsed.items),
            parsed.span,
            &directory,
            "",
        );
        unit.pkg.public_items.extend(exports.keys().cloned());
        (parsed, exports)
    }

    fn parse_file(
        &mut self,
        pkg: &ResolvedPackage,
        path: &Path,
        source: &str,
        sources: &mut SourceMap,
    ) -> Module {
        let path = path.strip_prefix(&pkg.root).unwrap_or(path);
        let id = sources.add_file(format!("{}/{}", pkg.name, path.display()), source);
        self.declarations.entry(id).or_default();
        let edition = pkg.edition();
        self.source_editions.insert(id, edition);
        self.source_roots.insert(id, pkg.root.clone());
        let parsed = parse_with_edition(id, source, edition);
        self.diagnostics.extend(parsed.diagnostics);
        parsed.module
    }
}

struct Unit<'a> {
    pkg: &'a mut ResolvedPackage,
    root: bool,
    sources: &'a mut SourceMap,
    linker: &'a mut Resolver,
}

fn declaration(item: &mut Item) -> Option<&mut Ident> {
    match &mut item.kind {
        ItemKind::Fn(f) => Some(&mut f.name),
        ItemKind::Struct(s) => Some(&mut s.name),
        ItemKind::Enum(e) => Some(&mut e.name),
        ItemKind::Trait(t) => Some(&mut t.name),
        ItemKind::TypeAlias(t) => Some(&mut t.name),
        ItemKind::Const(c) => Some(&mut c.name),
        ItemKind::Capability(c) => Some(&mut c.name),
        _ => None,
    }
}

impl Unit<'_> {
    fn resolve(&mut self, items: Vec<Item>, span: Span, directory: &Path, prefix: &str) -> Names {
        crate::trust::record_items_stats(self.pkg, &items);
        let mut names = Names::new();
        let mut exports = Names::new();
        let mut modules = BTreeSet::new();
        let mut imports = Vec::new();
        for mut item in items {
            let public = item.vis.is_pub();
            match item.kind {
                ItemKind::Mod(m) => {
                    let child = m.name.name;
                    if names.contains_key(&child) || !modules.insert(child.clone()) {
                        self.error(item.span, "E0211", format!("duplicate module `{child}`"));
                        continue;
                    }
                    let child_dir = directory.join(&child);
                    let (body, child_span) = if let Some(items) = m.body {
                        (items, item.span)
                    } else {
                        let candidates = [
                            child_dir.with_extension("slime"),
                            child_dir.join("mod.slime"),
                        ];
                        let mut files = candidates
                            .iter()
                            .filter(|p| self.pkg.sources.contains_key(*p));
                        let Some(path) = files.next() else {
                            self.error(
                                item.span,
                                "E0203",
                                format!("cannot find module `{child}` in `{}`", self.pkg.name),
                            );
                            continue;
                        };
                        if files.next().is_some() {
                            self.error(
                                item.span,
                                "E0211",
                                format!(
                                    "ambiguous module `{child}`: both file and directory exist"
                                ),
                            );
                            continue;
                        }
                        let source = self.pkg.sources.get(path).expect("hashed module");
                        let parsed = self.linker.parse_file(self.pkg, path, source, self.sources);
                        (parsed.items, parsed.span)
                    };
                    let children =
                        self.resolve(body, child_span, &child_dir, &format!("{prefix}{child}."));
                    for (name, target) in children {
                        let key = format!("{child}.{name}");
                        names.insert(key.clone(), target.clone());
                        if public {
                            exports.insert(key, target);
                        } else {
                            self.pkg.private_items.insert(format!("{prefix}{key}"));
                        }
                    }
                    continue;
                }
                ItemKind::Use(import) => {
                    let line = self
                        .sources
                        .locate(item.span)
                        .map_or(1, |(_, pos, _)| pos.line);
                    let path = import
                        .path
                        .segments
                        .into_iter()
                        .map(|s| s.ident.name)
                        .collect();
                    let mut group = Vec::new();
                    collect_imports(
                        path,
                        import.suffix.as_ref(),
                        import.alias.as_ref(),
                        line,
                        &mut group,
                    );
                    for imp in group {
                        if prefix.is_empty() {
                            self.pkg.imports.push(imp.clone());
                        }
                        imports.push((imp, item.span));
                    }
                    continue;
                }
                ItemKind::Test(_) if !self.root => continue,
                _ => {}
            }
            if let Some(ident) = declaration(&mut item) {
                let original = ident.name.clone();
                if modules.contains(&original) {
                    self.error(
                        ident.span,
                        "E0211",
                        format!("item `{original}` conflicts with a module"),
                    );
                    continue;
                }
                let path = format!("{prefix}{original}");
                if !public {
                    self.pkg.private_items.insert(path.clone());
                }
                if !self.root || !prefix.is_empty() {
                    ident.name = mangle_sym(&self.pkg.name, &path);
                    self.linker
                        .declarations
                        .entry(ident.span.file)
                        .or_default()
                        .push((ident.span, ident.name.clone()));
                }
                if public {
                    exports.insert(original.clone(), ident.name.clone());
                }
                names.insert(original, ident.name.clone());
            } else if let ItemKind::Extern(ext) = &item.kind {
                for sub in &ext.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        names.insert(f.name.name.clone(), f.name.name.clone());
                    }
                }
            }
            self.linker.items.push(item);
        }
        for (imp, span) in imports {
            self.import(&imp, span, &modules, &mut names);
        }
        self.linker.scopes.insert(span, names);
        exports
    }

    fn import(
        &mut self,
        imp: &ImportDecl,
        span: Span,
        modules: &BTreeSet<String>,
        names: &mut Names,
    ) {
        let Some((first, rest)) = imp.path.split_first() else {
            return self.error(
                span,
                "E0202",
                format!("import `{}` requires a module or dependency", imp.item),
            );
        };
        let (table, path) = if modules.contains(first) {
            (&*names, imp.path.join("."))
        } else if let Some(dep) = self.pkg.deps.get(first) {
            let Some(exports) = self.linker.exports.get(dep) else {
                return self.error(span, "E0202", format!("unresolved dependency `{first}`"));
            };
            (exports, rest.join("."))
        } else if first == "std" && rest.len() == 1 {
            let std_name = &rest[0];
            if !self.linker.std_exports.contains_key(std_name) {
                let Some(parsed) = slime_hir::resolve_std_module_with_sources(std_name, self.sources)
                else {
                    return self.error(
                        span,
                        "E0211",
                        format!("cannot find standard library module `std.{std_name}`"),
                    );
                };
                let std_id = parsed.module.span.file;
                self.linker.std_files.insert(std_id);
                if parsed.diagnostics.has_errors() {
                    self.linker.diagnostics.extend(parsed.diagnostics.into_vec());
                    return;
                }
                self.linker.source_editions.insert(std_id, parsed.module.edition);
                let std_span = parsed.module.span;
                let mut all_names = Names::new();
                let mut exports = Names::new();
                for mut std_item in parsed.module.items {
                    let is_pub = std_item.vis.is_pub();
                    if let Some(ident) = declaration(&mut std_item) {
                        let orig = ident.name.clone();
                        let mangled = mangle_sym(&format!("std.{std_name}"), &orig);
                        ident.name = mangled.clone();
                        all_names.insert(orig.clone(), mangled.clone());
                        if is_pub {
                            exports.insert(orig, mangled);
                        }
                    }
                    self.linker.items.push(std_item);
                }
                self.linker.scopes.insert(std_span, all_names);
                self.linker.std_exports.insert(std_name.clone(), exports);
            }
            (&self.linker.std_exports[std_name], String::new())
        } else {
            return self.error(
                span,
                "E0202",
                format!(
                    "package `{}` imports unknown dependency or module `{first}`",
                    self.pkg.name
                ),
            );
        };
        let prefix = if path.is_empty() {
            path
        } else {
            format!("{path}.")
        };
        let imported: Vec<_> = if imp.item == "*" {
            table
                .iter()
                .filter_map(|(key, target)| {
                    let name = key.strip_prefix(&prefix)?;
                    (!name.contains('.')).then(|| (name.to_owned(), target.clone()))
                })
                .collect()
        } else {
            let key = format!("{prefix}{}", imp.item);
            let Some(target) = table.get(&key) else {
                let private = if modules.contains(first) {
                    self.pkg.private_items.contains(&key)
                } else {
                    self.pkg
                        .deps
                        .get(first)
                        .and_then(|dep| self.linker.private.get(dep))
                        .is_some_and(|items| items.contains(&key))
                };
                return if private {
                    self.error(
                        span,
                        "E0210",
                        format!("cannot import private item `{key}` from `{first}`"),
                    )
                } else {
                    self.error(
                        span,
                        "E0203",
                        format!("item `{key}` is not exported by `{first}`"),
                    )
                };
            };
            vec![(imp.alias.clone(), target.clone())]
        };
        if imported.is_empty() && !prefix.is_empty() {
            return self.error(
                span,
                "E0203",
                format!("no visible items in module `{}`", imp.path.join(".")),
            );
        }
        for (name, target) in imported {
            if modules.contains(&name)
                || names.get(&name).is_some_and(|existing| *existing != target)
            {
                self.error(
                    span,
                    "E0211",
                    format!("ambiguous import `{name}` in `{}`", self.pkg.name),
                );
            } else {
                names.insert(name, target);
            }
        }
    }

    fn error(&mut self, span: Span, code: &'static str, message: String) {
        self.linker.diagnostics.push(
            Diagnostic::error(message)
                .with_code(code)
                .with_primary(span, "while resolving this declaration"),
        );
    }
}

/// Names and diagnostics for one unsaved entry file. The verified graph and
/// lockfile digest always refer to the original snapshot.
pub struct OverlayBindings {
    /// Public declarations including module-qualified names.
    pub public_items: BTreeSet<String>,
    /// Non-exported declarations.
    pub private_items: BTreeSet<String>,
    /// Imports at the package root.
    pub imports: Vec<ImportDecl>,
    /// Diagnostics from parsing and resolving this unit.
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolvedPackage {
    /// Resolve an entry buffer against live dependency names, using the same
    /// syntax, scope and visibility rules as a clean package build. Other files
    /// are read from the original package snapshot, never from disk.
    pub fn overlay_bindings<'a>(
        &self,
        source: &str,
        file: FileId,
        dependencies: impl Iterator<Item = (&'a str, &'a BTreeSet<String>, &'a BTreeSet<String>)>,
    ) -> OverlayBindings {
        let mut resolver = Resolver::default();
        for (name, public, private) in dependencies {
            let exports = public
                .iter()
                .map(|key| (key.clone(), mangle_sym(name, key)))
                .collect();
            resolver.exports.insert(name.to_owned(), exports);
            resolver.private.insert(name.to_owned(), private.clone());
        }
        let mut unit = self.clone();
        unit.public_items.clear();
        unit.private_items.clear();
        unit.imports.clear();
        source.clone_into(&mut unit.entry_source);
        let mut sources = SourceMap::new();
        resolver.resolve_unit(&mut unit, true, &mut sources);
        for diagnostic in &mut resolver.diagnostics {
            // The editor indexes the entry separately. Module-local spans
            // cannot be interpreted as offsets within that entry.
            diagnostic.labels.retain_mut(|label| {
                if label.span.file == FileId(0) {
                    label.span.file = file;
                    true
                } else {
                    if let Some((name, pos, _)) = sources.locate(label.span) {
                        diagnostic
                            .notes
                            .push(format!("in {} at line {}", name.name(), pos.line));
                    }
                    false
                }
            });
        }
        OverlayBindings {
            public_items: unit.public_items,
            private_items: unit.private_items,
            imports: unit.imports,
            diagnostics: resolver.diagnostics,
        }
    }
}
