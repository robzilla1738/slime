//! Resolve each parsed source module in its own namespace. Only declarations
//! receive canonical names. References are looked up by HIR after local scope
//! resolution, and every syntax node keeps its original file and byte range.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use slime_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use slime_hir::ModuleScopes;
use slime_syntax::{
    ast::{AttrArg, Attribute, BinaryOp, Expr, ExprKind, Ident, Item, ItemKind, Module},
    parse_ast_with_edition, Edition,
};

use crate::{graph::collect_imports, mangle_sym, ImportDecl, PackageGraph, ResolvedPackage};

type Names = BTreeMap<String, String>;

struct ParsedStd {
    roots: BTreeSet<String>,
    file_id: FileId,
    span: Span,
    items: Vec<Item>,
}

#[derive(Default)]
struct StdRequest {
    all: bool,
    seeds: BTreeSet<String>,
}

pub(crate) struct LinkedSource {
    pub module: Module,
    pub source_roots: HashMap<FileId, std::path::PathBuf>,
    pub source_editions: HashMap<FileId, Edition>,
    pub dependency_files: BTreeSet<FileId>,
    pub package_files: BTreeMap<String, BTreeSet<FileId>>,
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
    std_parsed: BTreeMap<String, ParsedStd>,
    std_requests: BTreeMap<String, StdRequest>,
    cur_std_files: BTreeSet<FileId>,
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
        let mut package_files = BTreeMap::new();
        for name in &graph.topo_order {
            let pkg = graph.packages.get_mut(name).expect("resolved package");
            let root = *name == graph.root_name;
            let start = linker.items.len();
            let (parsed, exports) = linker.resolve_unit(pkg, root, sources);
            let mut pkg_files: BTreeSet<FileId> =
                linker.items[start..].iter().map(|item| item.span.file).collect();
            pkg_files.extend(std::mem::take(&mut linker.cur_std_files));
            if root {
                module.span = parsed.span;
                module.inner_docs = parsed.inner_docs;
                module.attrs = parsed.attrs;
            } else {
                dependency_files.extend(pkg_files.iter().copied());
            }
            package_files.insert(name.clone(), pkg_files);
            linker
                .private
                .insert(name.clone(), pkg.private_items.clone());
            linker.exports.insert(name.clone(), exports);
        }
        if linker.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(linker.diagnostics);
        }
        // Transfer the already resolved symbol tables to interface generation.
        for (name, exports) in linker.exports {
            graph.packages.get_mut(&name).expect("resolved package").public_symbols = exports;
        }
        // Converge method calls across user packages and requested std modules,
        // then prune and mangle surviving std declarations once per module.
        let mut referenced_methods = BTreeSet::new();
        for item in &linker.items {
            slime_hir::collect_method_names_in_item(item, &mut referenced_methods);
        }
        let mut std_deps: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
        let mut changed = true;
        while changed {
            changed = false;
            let mut pending_dep_loads: Vec<(String, String, String, String, Span)> = Vec::new();
            for (std_name, req) in &linker.std_requests {
                let Some(parsed) = linker.std_parsed.get(std_name) else {
                    continue;
                };
                let required_helpers: BTreeSet<String> =
                    slime_hir::required_std_helpers(std_name, &referenced_methods)
                        .iter()
                        .map(|&name| name.to_owned())
                        .collect();
                let filter = if req.all {
                    slime_hir::StdItemFilter::All
                } else {
                    slime_hir::StdItemFilter::Reachable {
                        seeds: &req.seeds,
                        referenced_methods: &referenced_methods,
                        required_helpers: &required_helpers,
                    }
                };
                let (live_preview, discovered) =
                    slime_hir::prune_std_items(parsed.items.clone(), filter);
                for method in discovered {
                    if referenced_methods.insert(method) {
                        changed = true;
                    }
                }
                for item in &live_preview {
                    let ItemKind::Use(u) = &item.kind else { continue };
                    let Some(target) = slime_hir::parse_std_use(u) else { continue };
                    match target {
                        slime_hir::StdUseTarget::Glob { module: dep } => {
                            pending_dep_loads.push((
                                std_name.clone(),
                                dep,
                                "*".to_owned(),
                                "*".to_owned(),
                                item.span,
                            ));
                        }
                        slime_hir::StdUseTarget::Items { module: dep, entries } => {
                            for (dep_item, alias) in entries {
                                pending_dep_loads.push((
                                    std_name.clone(),
                                    dep.clone(),
                                    dep_item,
                                    alias,
                                    item.span,
                                ));
                            }
                        }
                    }
                }
            }
            for (owner_std, dep_std, dep_item, alias, span) in pending_dep_loads {
                let needs_load = match linker.std_parsed.get(&dep_std) {
                    Some(existing) => {
                        dep_item != "*"
                            && !existing.roots.contains("*")
                            && !existing.roots.contains(&dep_item)
                    }
                    None => true,
                };
                if needs_load {
                    let all = BTreeSet::from(["*".to_owned()]);
                    let src_opt = if linker.std_parsed.contains_key(&dep_std) {
                        None
                    } else {
                        Some(&mut *sources)
                    };
                    let Some(parsed) = slime_hir::resolve_std_bindings_ast(&dep_std, &all, src_opt)
                    else {
                        linker.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot find standard library module `std.{dep_std}`"
                            ))
                            .with_code("E0211")
                            .with_primary(span, "unknown stdlib module"),
                        );
                        continue;
                    };
                    let std_id = parsed.module.span.file;
                    linker.scopes.mark_std_file(std_id);
                    if parsed.diagnostics.has_errors() {
                        linker.diagnostics.extend(parsed.diagnostics.into_vec());
                        continue;
                    }
                    linker.source_editions.insert(std_id, parsed.module.edition);
                    let std_span = parsed.module.span;
                    let mut items = parsed.module.items;
                    let mut exports = Names::new();
                    for std_item in &mut items {
                        let is_pub = std_item.vis.is_pub();
                        if let Some(ident) = declaration(std_item) {
                            let orig = ident.name.clone();
                            if is_pub {
                                exports.insert(
                                    orig.clone(),
                                    mangle_sym(&format!("std.{dep_std}"), &orig),
                                );
                            }
                        }
                    }
                    linker.std_parsed.insert(
                        dep_std.clone(),
                        ParsedStd {
                            roots: all,
                            file_id: std_id,
                            span: std_span,
                            items,
                        },
                    );
                    linker.std_exports.insert(dep_std.clone(), exports);
                    changed = true;
                }
                let req = linker.std_requests.entry(dep_std.clone()).or_default();
                if dep_item == "*" {
                    if !req.all {
                        req.all = true;
                        changed = true;
                    }
                } else if linker
                    .std_exports
                    .get(&dep_std)
                    .is_some_and(|e| e.contains_key(&dep_item))
                    && req.seeds.insert(dep_item.clone())
                {
                    changed = true;
                }
                let list = std_deps.entry(owner_std).or_default();
                let entry_key = (dep_std, dep_item, alias);
                if !list.contains(&entry_key) {
                    list.push(entry_key);
                }
            }
        }
        if linker.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(linker.diagnostics);
        }
        let mut active_std_files = BTreeSet::new();
        for (std_name, req) in std::mem::take(&mut linker.std_requests) {
            let Some(parsed) = linker.std_parsed.remove(&std_name) else {
                continue;
            };
            let required_helpers: BTreeSet<String> =
                slime_hir::required_std_helpers(&std_name, &referenced_methods)
                    .iter()
                    .map(|&name| name.to_owned())
                    .collect();
            let filter = if req.all {
                slime_hir::StdItemFilter::All
            } else {
                slime_hir::StdItemFilter::Reachable {
                    seeds: &req.seeds,
                    referenced_methods: &referenced_methods,
                    required_helpers: &required_helpers,
                }
            };
            let (mut pruned, _) = slime_hir::prune_std_items(parsed.items, filter);
            pruned.retain(|item| !matches!(item.kind, ItemKind::Use(_)));
            if pruned.is_empty() {
                continue;
            }
            active_std_files.insert(parsed.file_id);
            let mut kept_names = Names::new();
            if let Some(deps) = std_deps.get(&std_name) {
                for (dep_std, dep_item, alias) in deps {
                    let Some(dep_exports) = linker.std_exports.get(dep_std) else {
                        continue;
                    };
                    if dep_item == "*" {
                        for (k, v) in dep_exports {
                            kept_names.insert(k.clone(), v.clone());
                        }
                    } else if let Some(v) = dep_exports.get(dep_item) {
                        kept_names.insert(alias.clone(), v.clone());
                    }
                }
            }
            for mut std_item in pruned {
                if let Some(ident) = declaration(&mut std_item) {
                    let orig = ident.name.clone();
                    let mangled = mangle_sym(&format!("std.{std_name}"), &orig);
                    ident.name = mangled.clone();
                    kept_names.insert(orig, mangled);
                }
                linker.items.push(std_item);
            }
            linker.scopes.insert(parsed.span, kept_names);
        }
        dependency_files.extend(active_std_files);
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
            package_files,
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
            std_roots: BTreeMap::new(),
        };
        let mut scopes = BTreeMap::new();
        unit.collect(
            std::mem::take(&mut parsed.items),
            parsed.span,
            &directory,
            "",
            &mut scopes,
        );
        let exports = unit.bind(scopes);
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
        let parsed = parse_ast_with_edition(id, source, edition);
        self.diagnostics.extend(parsed.diagnostics);
        parsed.module
    }
}

struct Unit<'a> {
    pkg: &'a mut ResolvedPackage,
    root: bool,
    sources: &'a mut SourceMap,
    linker: &'a mut Resolver,
    std_roots: BTreeMap<String, BTreeSet<String>>,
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

struct Scope {
    span: Span,
    names: Names,
    local_names: BTreeSet<String>,
    exports: Names,
    modules: BTreeMap<String, bool>,
    imports: Vec<PendingImport>,
}

struct PendingImport {
    decl: ImportDecl,
    span: Span,
    public: bool,
    local: Option<String>,
}

// Prefixes are empty at the root and end in a dot elsewhere. An explicit
// anchor never falls through to a dependency with a coincidentally similar name.
fn local_module(
    prefix: &str,
    scope: &Scope,
    path: &[String],
    scopes: &BTreeMap<String, Scope>,
) -> Result<Option<String>, (&'static str, String)> {
    let Some(first) = path.first() else {
        return Ok(None);
    };
    let mut rest = path;
    let mut base = prefix;
    match first.as_str() {
        "crate" => {
            rest = &rest[1..];
            base = "";
        }
        "super" => {
            while rest.first().is_some_and(|s| s == "super") {
                let parent = base
                    .strip_suffix('.')
                    .ok_or_else(|| ("E0203", "cannot import above the package root".to_owned()))?;
                base = &base[..parent.rfind('.').map_or(0, |i| i + 1)];
                rest = &rest[1..];
            }
        }
        _ if scope.modules.contains_key(first) => {}
        _ => return Ok(None),
    }
    let mut target = base.to_owned();
    for segment in rest {
        let Some(&public) = scopes.get(&target).and_then(|s| s.modules.get(segment)) else {
            return Err(("E0203", format!("cannot find module `{target}{segment}`")));
        };
        // Private child modules are visible to their parent and its descendants.
        if !public && !prefix.starts_with(&target) {
            return Err((
                "E0210",
                format!("cannot import through private module `{target}{segment}`"),
            ));
        }
        target.push_str(segment);
        target.push('.');
    }
    Ok(Some(target))
}

impl Unit<'_> {
    fn collect(
        &mut self,
        items: Vec<Item>,
        span: Span,
        directory: &Path,
        prefix: &str,
        scopes: &mut BTreeMap<String, Scope>,
    ) {
        crate::trust::record_items_stats(self.pkg, &items);
        let mut names = Names::new();
        let mut local_names = BTreeSet::new();
        let mut exports = Names::new();
        let mut modules = BTreeMap::new();
        let mut imports = Vec::new();
        for mut item in items {
            let public = item.vis.is_pub();
            match item.kind {
                ItemKind::Mod(m) => {
                    let child = m.name.name;
                    for attr in item.attrs.iter().filter(|a| a.name.name == "when") {
                        match slime_syntax::targets::parse_when_attr(attr) {
                            Ok(cond) => {
                                let mut used = std::collections::BTreeSet::new();
                                cond.collect_features(&mut used);
                                for feat in used {
                                    if !self.pkg.manifest.features.contains_key(&feat) {
                                        self.error(
                                            attr.span,
                                            "E0218",
                                            format!(
                                                "undeclared feature `{feat}` in target condition"
                                            ),
                                        );
                                    }
                                }
                                if !cond.is_feature_monotone() {
                                    self.error(
                                        item.span,
                                        "E0219",
                                        format!(
                                            "non-additive feature condition on module `{child}`: enabling a feature would remove it"
                                        ),
                                    );
                                }
                            }
                            Err(diag) => {
                                self.error(attr.span, "E0218", diag.message);
                            }
                        }
                    }
                    if names.contains_key(&child) || modules.contains_key(&child) {
                        self.error(item.span, "E0211", format!("duplicate module `{child}`"));
                        continue;
                    }
                    let child_dir = directory.join(&child);
                    let (mut body, child_span) = if let Some(items) = m.body {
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
                    if let Some(outer_when) = mod_when_expr(&item.attrs) {
                        for sub in &mut body {
                            if !matches!(sub.kind, ItemKind::Use(_) | ItemKind::Capability(_) | ItemKind::Error(_)) {
                                attach_outer_when(&mut sub.attrs, &outer_when);
                            }
                        }
                    }
                    modules.insert(child.clone(), public);
                    self.collect(
                        body,
                        child_span,
                        &child_dir,
                        &format!("{prefix}{child}."),
                        scopes,
                    );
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
                        imports.push(PendingImport {
                            decl: imp,
                            span: item.span,
                            public,
                            local: None,
                        });
                    }
                    continue;
                }
                ItemKind::Test(_) if !self.root => continue,
                _ => {}
            }
            if let Some(ident) = declaration(&mut item) {
                let original = ident.name.clone();
                if modules.contains_key(&original) {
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
                local_names.insert(original.clone());
                names.insert(original, ident.name.clone());
            } else if let ItemKind::Extern(ext) = &item.kind {
                for sub in &ext.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        let fname = f.name.name.clone();
                        if sub.vis.is_pub() {
                            exports.insert(fname.clone(), fname.clone());
                        }
                        names.insert(fname.clone(), fname);
                    }
                }
            }
            self.linker.items.push(item);
        }
        scopes.insert(
            prefix.to_owned(),
            Scope {
                span,
                names,
                local_names,
                exports,
                modules,
                imports,
            },
        );
    }

    // Bind imports only after every module has a declaration table. Dependencies
    // are imports, not containment: two siblings can share a parent regardless
    // of the order of their declarations. Re-exports follow the same graph.
    fn bind(&mut self, mut scopes: BTreeMap<String, Scope>) -> Names {
        let mut edges = BTreeMap::new();
        let paths: Vec<_> = scopes.keys().cloned().collect();
        for path in paths {
            let mut deps = BTreeSet::new();
            let mut imports = std::mem::take(&mut scopes.get_mut(&path).expect("collected scope").imports);
            imports.retain_mut(|import| {
                match local_module(&path, &scopes[&path], &import.decl.path, &scopes) {
                    Ok(target) => {
                        if let Some(dep) = &target {
                            deps.insert(dep.clone());
                        } else if let [prefix, name] = import.decl.path.as_slice() {
                            if prefix == "std" && !self.pkg.deps.contains_key(prefix) {
                                self.std_roots
                                    .entry(name.clone())
                                    .or_default()
                                    .insert(import.decl.item.clone());
                            }
                        }
                        import.local = target;
                        true
                    }
                    Err((code, message)) => {
                        self.error(import.span, code, message);
                        false
                    }
                }
            });
            scopes.get_mut(&path).expect("collected scope").imports = imports;
            edges.insert(path, deps.into_iter().collect());
        }
        let mut bound = BTreeSet::new();
        for path in crate::graph::topo_sort(&edges) {
            if edges[&path].iter().any(|dep| !bound.contains(dep)) {
                let cycle = crate::graph::find_shortest_cycle(&edges).expect("back edge");
                let origin = &scopes[&cycle[0]];
                let span = origin
                    .imports
                    .iter()
                    .find(|i| i.local.as_ref() == Some(&cycle[1]))
                    .map_or(origin.span, |i| i.span);
                let names: Vec<_> = cycle
                    .iter()
                    .map(|p| {
                        if p.is_empty() {
                            "crate"
                        } else {
                            p.trim_end_matches('.')
                        }
                    })
                    .collect();
                self.error(
                    span,
                    "E0212",
                    format!("module import cycle: {}", names.join(" -> ")),
                );
                return Names::new();
            }
            let mut scope = scopes.remove(&path).expect("collected scope");
            for import in std::mem::take(&mut scope.imports) {
                let local = import
                    .local
                    .as_ref()
                    .map(|target| (target.as_str(), &scopes[target].exports));
                self.import(&import.decl, import.span, import.public, local, &mut scope);
            }
            bound.insert(path.clone());
            scopes.insert(path, scope);
        }

        // Child prefixes sort after their parents. Publish qualified names
        // bottom-up, retaining private declarations in their original scope.
        while let Some((prefix, scope)) = scopes.pop_last() {
            self.linker.scopes.insert(scope.span, scope.names);
            let Some(path) = prefix.strip_suffix('.') else {
                return scope.exports;
            };
            let (parent, child) = path.split_at(path.rfind('.').map_or(0, |i| i + 1));
            let outer = scopes.get_mut(parent).expect("collected parent");
            for (name, target) in scope.exports {
                let key = format!("{child}.{name}");
                outer.names.insert(key.clone(), target.clone());
                if outer.modules[child] {
                    outer.exports.insert(key, target);
                } else {
                    self.pkg.private_items.insert(format!("{parent}{key}"));
                }
            }
        }
        unreachable!("every package has a root module")
    }

    fn import(
        &mut self,
        imp: &ImportDecl,
        span: Span,
        public: bool,
        local: Option<(&str, &Names)>,
        scope: &mut Scope,
    ) {
        let Some((first, rest)) = imp.path.split_first() else {
            return self.error(
                span,
                "E0202",
                format!("import `{}` requires a module or dependency", imp.item),
            );
        };
        let (table, path) = if let Some((_, exports)) = local {
            (exports, String::new())
        } else if let Some(dep) = self.pkg.deps.get(first) {
            let Some(exports) = self.linker.exports.get(dep) else {
                return self.error(span, "E0202", format!("unresolved dependency `{first}`"));
            };
            (exports, rest.join("."))
        } else if first == "std" && rest.len() == 1 {
            let std_name = &rest[0];
            // Bind the entire unit's imports in one parse. If a later package
            // adds a new root, load all declarations and refresh the export
            // table once, preserving names already bound by other packages.
            let cached = self.linker.std_parsed.get(std_name);
            if !cached.is_some_and(|module| {
                module.roots.contains("*") || module.roots.contains(&imp.item)
            }) {
                let (roots, sources) = if cached.is_some() {
                    (BTreeSet::from(["*".to_owned()]), None)
                } else {
                    // Keep the union available if the module is missing or
                    // malformed and a second import needs its own diagnostic.
                    let roots = self.std_roots[std_name].clone();
                    (roots, Some(&mut *self.sources))
                };
                let Some(parsed) = slime_hir::resolve_std_bindings_ast(std_name, &roots, sources)
                else {
                    return self.error(
                        span,
                        "E0211",
                        format!("cannot find standard library module `std.{std_name}`"),
                    );
                };
                let std_id = parsed.module.span.file;
                self.linker.scopes.mark_std_file(std_id);
                if parsed.diagnostics.has_errors() {
                    self.linker.diagnostics.extend(parsed.diagnostics.into_vec());
                    return;
                }
                self.linker.source_editions.insert(std_id, parsed.module.edition);
                let std_span = parsed.module.span;
                let mut items = parsed.module.items;
                let mut exports = Names::new();
                for std_item in &mut items {
                    let is_pub = std_item.vis.is_pub();
                    if let Some(ident) = declaration(std_item) {
                        let orig = ident.name.clone();
                        if is_pub {
                            let mangled = mangle_sym(&format!("std.{std_name}"), &orig);
                            exports.insert(orig, mangled);
                        }
                    }
                }
                self.linker.std_parsed.insert(
                    std_name.clone(),
                    ParsedStd {
                        roots,
                        file_id: std_id,
                        span: std_span,
                        items,
                    },
                );
                self.linker.std_exports.insert(std_name.clone(), exports);
            }
            self.linker
                .cur_std_files
                .insert(self.linker.std_parsed[std_name].file_id);
            let req = self.linker.std_requests.entry(std_name.clone()).or_default();
            if imp.item == "*" {
                req.all = true;
            } else if self.linker.std_exports[std_name].contains_key(&imp.item) {
                req.seeds.insert(imp.item.clone());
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
                let private = if let Some((path, _)) = local {
                    self.pkg.private_items.contains(&format!("{path}{key}"))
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
        if imported.is_empty() && (!prefix.is_empty() || local.is_some()) {
            return self.error(
                span,
                "E0203",
                format!("no visible items in module `{}`", imp.path.join(".")),
            );
        }
        for (name, target) in imported {
            if imp.item == "*" && scope.local_names.contains(&name) {
                continue;
            }
            let from_same_module =
                (imp.item == name || imp.item == "*") && imp.path.last() == Some(&name);
            let conflict = if !from_same_module && scope.modules.contains_key(&name) {
                Some(format!("already declared as module `{name}`"))
            } else {
                scope
                    .names
                    .get(&name)
                    .filter(|existing| **existing != target)
                    .map(|existing| format!("already defined as `{existing}`"))
            };
            if let Some(note) = conflict {
                self.linker.diagnostics.push(
                    Diagnostic::error(format!("ambiguous import `{name}` in `{}`", self.pkg.name))
                        .with_code("E0211")
                        .with_primary(span, "while resolving this declaration")
                        .with_note(note),
                );
            } else {
                if public {
                    scope.exports.insert(name.clone(), target.clone());
                }
                scope.names.insert(name, target);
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

fn mod_when_expr(attrs: &[Attribute]) -> Option<Expr> {
    let mut acc: Option<Expr> = None;
    for attr in attrs {
        if attr.name.name != "when" || !attr.has_parens || attr.args.len() != 1 {
            continue;
        }
        let arg = &attr.args[0];
        if arg.name.is_some() || arg.op.is_some() {
            continue;
        }
        acc = Some(match acc {
            Some(lhs) => {
                let span = lhs.span;
                Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: Box::new(lhs),
                        rhs: Box::new(arg.value.clone()),
                    },
                    span,
                }
            }
            None => arg.value.clone(),
        });
    }
    acc
}

fn attach_outer_when(attrs: &mut Vec<Attribute>, outer: &Expr) {
    let when_indices: Vec<usize> = attrs
        .iter()
        .enumerate()
        .filter(|(_, a)| a.name.name == "when")
        .map(|(idx, _)| idx)
        .collect();
    match when_indices.as_slice() {
        [] => attrs.push(Attribute {
            name: Ident {
                name: "when".to_owned(),
                span: outer.span,
            },
            args: vec![AttrArg {
                name: None,
                op: None,
                value: outer.clone(),
                span: outer.span,
            }],
            has_parens: true,
            span: outer.span,
        }),
        [idx] => {
            let attr = &mut attrs[*idx];
            if attr.has_parens
                && attr.args.len() == 1
                && attr.args[0].name.is_none()
                && attr.args[0].op.is_none()
            {
                let inner = attr.args[0].value.clone();
                let span = inner.span;
                attr.args[0].value = Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: Box::new(outer.clone()),
                        rhs: Box::new(inner),
                    },
                    span,
                };
            }
        }
        _ => {}
    }
}
