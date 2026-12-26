//! In-memory virtual filesystem and `use` resolver backed by embedded `slime-stdlib`.

use std::collections::{BTreeMap, BTreeSet};

use slime_diagnostics::{Diagnostic, SourceMap, Span};
use slime_hir::ModuleScopes;
use slime_syntax::ast::{Ident, Item, ItemKind, Module, UseSuffix};
use slime_syntax::{parse_with_edition, Edition};

pub(crate) struct VirtualProject {
    pub(crate) sources: SourceMap,
    pub(crate) module: Module,
    pub(crate) scopes: ModuleScopes,
    pub(crate) test_names: Vec<String>,
}

pub(crate) fn load_project(
    entry_name: &str,
    entry_source: &str,
    extra_files: &BTreeMap<String, String>,
    edition: Edition,
) -> Result<VirtualProject, (SourceMap, Vec<Diagnostic>)> {
    let mut sources = SourceMap::new();
    let mut diagnostics = Vec::new();
    let entry_id = sources.add_file(entry_name, entry_source);
    let parsed_entry = parse_with_edition(entry_id, entry_source, edition);
    diagnostics.extend(parsed_entry.diagnostics.into_vec());

    let has_imports = parsed_entry
        .module
        .items
        .iter()
        .any(|item| matches!(item.kind, ItemKind::Use(_)));

    let test_names: Vec<String> = parsed_entry
        .module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Test(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();

    if !has_imports && extra_files.is_empty() {
        if diagnostics.iter().any(Diagnostic::is_error) {
            return Err((sources, diagnostics));
        }
        return Ok(VirtualProject {
            sources,
            module: parsed_entry.module,
            scopes: ModuleScopes::default(),
            test_names,
        });
    }

    let mut resolver = Resolver {
        sources,
        extra_files,
        edition,
        diagnostics,
        scopes: ModuleScopes::default(),
        loaded: BTreeSet::new(),
        dep_items: Vec::new(),
        dep_exports: BTreeMap::new(),
    };

    let mut root_bindings = BTreeMap::new();
    let mut root_items = Vec::new();
    for item in parsed_entry.module.items {
        if let ItemKind::Use(import) = item.kind {
            let path: Vec<String> = import.path.segments.iter().map(|s| s.ident.name.clone()).collect();
            let mut decls = Vec::new();
            collect_imports(path, import.suffix.as_ref(), import.alias.as_ref(), &mut decls);
            for decl in decls {
                resolver.resolve_import(&decl, item.span, &mut root_bindings);
            }
            continue;
        }
        if let Some(name) = item_name(&item) {
            root_bindings.insert(name.to_owned(), name.to_owned());
        }
        root_items.push(item);
    }

    if resolver.diagnostics.iter().any(Diagnostic::is_error) {
        return Err((resolver.sources, resolver.diagnostics));
    }

    resolver.scopes.insert(parsed_entry.module.span, root_bindings);
    let mut items = resolver.dep_items;
    items.extend(root_items);

    Ok(VirtualProject {
        sources: resolver.sources,
        module: Module {
            edition,
            inner_docs: parsed_entry.module.inner_docs,
            attrs: parsed_entry.module.attrs,
            items,
            span: parsed_entry.module.span,
        },
        scopes: resolver.scopes,
        test_names,
    })
}

struct ImportDecl {
    path: Vec<String>,
    item: String,
    alias: String,
}

fn collect_imports(
    mut path: Vec<String>,
    suffix: Option<&UseSuffix>,
    alias: Option<&Ident>,
    out: &mut Vec<ImportDecl>,
) {
    let item = match suffix {
        Some(UseSuffix::Group(trees)) => {
            for tree in trees {
                let mut nested = path.clone();
                nested.extend(tree.segments.iter().map(|s| s.name.clone()));
                collect_imports(nested, tree.suffix.as_deref(), tree.alias.as_ref(), out);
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
    out.push(ImportDecl { path, item, alias });
}

struct Resolver<'a> {
    sources: SourceMap,
    extra_files: &'a BTreeMap<String, String>,
    edition: Edition,
    diagnostics: Vec<Diagnostic>,
    scopes: ModuleScopes,
    loaded: BTreeSet<String>,
    dep_items: Vec<Item>,
    dep_exports: BTreeMap<String, BTreeMap<String, String>>,
}

impl<'a> Resolver<'a> {
    fn resolve_import(
        &mut self,
        decl: &ImportDecl,
        span: Span,
        target: &mut BTreeMap<String, String>,
    ) {
        let Some((mod_key, mod_name, mod_source)) = self.lookup_module(&decl.path, &decl.item) else {
            let full = if decl.path.is_empty() {
                decl.item.clone()
            } else {
                format!("{}.{}", decl.path.join("."), decl.item)
            };
            self.diagnostics.push(
                Diagnostic::error(format!("cannot find virtual module for import `{full}`"))
                    .with_code("E0201")
                    .with_primary(span, "unknown module or stdlib import"),
            );
            return;
        };

        self.ensure_loaded(&mod_key, &mod_name, &mod_source);
        let Some(exports) = self.dep_exports.get(&mod_key) else {
            return;
        };

        // `use std.math` binds qualified references (`math.lerp`).
        if decl.path.join(".") != mod_key && decl.item != "*" {
            for (name, mangled) in exports {
                target.insert(format!("{}.{}", decl.alias, name), mangled.clone());
            }
            return;
        }

        if decl.item == "*" {
            for (name, mangled) in exports {
                target.insert(name.clone(), mangled.clone());
            }
            return;
        }

        match exports.get(&decl.item) {
            Some(mangled) => {
                target.insert(decl.alias.clone(), mangled.clone());
            }
            None => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "module `{mod_key}` does not export public item `{}`",
                        decl.item
                    ))
                    .with_code("E0202")
                    .with_primary(span, "item not found or private"),
                );
            }
        }
    }

    fn lookup_module(&self, path: &[String], item: &str) -> Option<(String, String, String)> {
        let full_key = if item == "*" {
            path.join(".")
        } else if path.is_empty() {
            item.to_owned()
        } else {
            format!("{}.{}", path.join("."), item)
        };
        if let Some(found) = self.find_source_for_key(&full_key) {
            return Some(found);
        }
        if !path.is_empty() {
            let parent_key = path.join(".");
            if let Some(found) = self.find_source_for_key(&parent_key) {
                return Some(found);
            }
        }
        None
    }

    fn find_source_for_key(&self, key: &str) -> Option<(String, String, String)> {
        if let Some(std_name) = key.strip_prefix("std.") {
            let module = slime_stdlib::get_module(std_name)?;
            return Some((key.to_owned(), module.path.to_owned(), module.source.to_owned()));
        }
        let path_slime = format!("{}.slime", key.replace('.', "/"));
        for candidate in [path_slime.as_str(), key] {
            if let Some(src) = self.extra_files.get(candidate) {
                return Some((key.to_owned(), candidate.to_owned(), src.clone()));
            }
        }
        None
    }

    fn ensure_loaded(&mut self, mod_key: &str, display_path: &str, source: &str) {
        if !self.loaded.insert(mod_key.to_owned()) {
            return;
        }
        let file_id = self.sources.add_file(display_path, source);
        // Embedded `std/` modules use Edition 0.4 string literals (e.g. JSON `"{"`/`"}"`).
        let mod_edition = if mod_key.starts_with("std.") {
            Edition::V04
        } else {
            self.edition
        };
        let parsed = parse_with_edition(file_id, source, mod_edition);
        self.diagnostics.extend(parsed.diagnostics.into_vec());

        let prefix = mod_key.replace('.', "__");
        let mut local_scope = BTreeMap::new();
        let mut exports = BTreeMap::new();
        let mut renamed_items = Vec::new();

        for mut item in parsed.module.items {
            // Skip nested test blocks inside imported std/virtual modules.
            if matches!(item.kind, ItemKind::Test(_)) {
                continue;
            }
            if let ItemKind::Use(import) = item.kind {
                let path: Vec<String> = import.path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let mut decls = Vec::new();
                collect_imports(path, import.suffix.as_ref(), import.alias.as_ref(), &mut decls);
                for decl in decls {
                    self.resolve_import(&decl, item.span, &mut local_scope);
                }
                continue;
            }
            if let Some(name) = item_name(&item).map(str::to_owned) {
                let mangled = format!("__{prefix}__{name}");
                local_scope.insert(name.clone(), mangled.clone());
                if item.vis.is_pub() {
                    exports.insert(name, mangled.clone());
                }
                rename_item_decl(&mut item, &mangled);
            }
            renamed_items.push(item);
        }

        self.scopes.insert(parsed.module.span, local_scope);
        self.dep_items.extend(renamed_items);
        self.dep_exports.insert(mod_key.to_owned(), exports);
    }
}

fn item_name(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::Fn(f) => Some(f.name.name.as_str()),
        ItemKind::Struct(s) => Some(s.name.name.as_str()),
        ItemKind::Enum(e) => Some(e.name.name.as_str()),
        ItemKind::Trait(t) => Some(t.name.name.as_str()),
        ItemKind::TypeAlias(ta) => Some(ta.name.name.as_str()),
        ItemKind::Const(c) => Some(c.name.name.as_str()),
        _ => None,
    }
}

fn rename_item_decl(item: &mut Item, mangled: &str) {
    match &mut item.kind {
        ItemKind::Fn(f) => f.name.name = mangled.to_owned(),
        ItemKind::Struct(s) => s.name.name = mangled.to_owned(),
        ItemKind::Enum(e) => e.name.name = mangled.to_owned(),
        ItemKind::Trait(t) => t.name.name = mangled.to_owned(),
        ItemKind::TypeAlias(ta) => ta.name.name = mangled.to_owned(),
        ItemKind::Const(c) => c.name.name = mangled.to_owned(),
        _ => {}
    }
}
