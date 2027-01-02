//! Embedded `std.<module>` resolution and unresolved `use` diagnostics.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::OnceLock;

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_stdlib::StdModule;
use slime_syntax::ast::*;

use crate::hir::{HirFn, HirModule};
use crate::method_names::collect_method_names_in_item;

/// Reserved identity range for embedded standard-library modules. Keeping a
/// stable identity lets diagnostics point into library source even when no
/// package linker has registered a [`SourceMap`] entry for it first.
const STD_FILE_ID_BASE: u32 = 0x4000_0000;

fn std_module(name: &str) -> Option<(usize, &'static StdModule)> {
    slime_stdlib::ALL_MODULES
        .iter()
        .enumerate()
        .find(|(_, module)| module.name == name)
}

/// Returns the declared [`slime_syntax::Edition`] of an embedded `std/` module, if present.
pub fn std_module_edition(name: &str) -> Option<slime_syntax::Edition> {
    std_module(name).map(|(_, module)| module.edition)
}

/// Stable [`FileId`] for an embedded standard-library module.
fn std_file_id(index: usize) -> Option<FileId> {
    let offset = u32::try_from(index).ok()?;
    let id = STD_FILE_ID_BASE.checked_add(offset)?;
    (index < slime_stdlib::ALL_MODULES.len()).then_some(FileId(id))
}

pub(crate) fn embedded_file_id(name: &str) -> Option<FileId> {
    let (index, _) = std_module(name)?;
    std_file_id(index)
}

impl HirModule {
    /// Resolve a free helper loaded with a built-in method. Standalone and
    /// linked imports mangle the symbol differently. Within the defining
    /// module it has its original name. Verify its explicit root identity
    /// or its imported source file, never the symbol spelling alone.
    pub fn embedded_fn(&self, module: &str, name: &str) -> Option<&HirFn> {
        let file = embedded_file_id(module)?;
        let standalone = format!("std__{module}__{name}");
        let linked = format!("__pkg_std.{module}__{name}");
        let local = if self.std_module.as_deref() == Some(module) {
            self.symbols.get(name).copied()
        } else {
            None
        };
        self.fns.values().find(|f| {
            let imported = f.span.file == file && (f.name == standalone || f.name == linked);
            f.from_std
                && (imported || (Some(f.def_id) == local && f.name == name))
                && f.owner.is_none()
                && f.builtin_owner.is_none()
                && f.trait_id.is_none()
        })
    }
}

/// Registers every embedded module's source under its stable library identity.
pub fn register_std_sources(sources: &mut SourceMap) {
    // Only embedded sources are immutable for the life of this process.
    // Each editor revision keeps its own user files and any replacements.
    static INDEXED: OnceLock<SourceMap> = OnceLock::new();
    sources.extend_files(INDEXED.get_or_init(|| {
        let mut indexed = SourceMap::new();
        for (index, module) in slime_stdlib::ALL_MODULES.iter().enumerate() {
            if let Some(file) = std_file_id(index) {
                indexed.add_file_with_id(file, module.path, module.source());
            }
        }
        indexed
    }));
}

/// Records each referenced standard-library module's own language edition.
pub fn attach_std_source_editions(hir: &mut HirModule) {
    // Walk definitions once, including methods loaded implicitly by the HIR.
    for def in &hir.defs {
        let file = def.span.file;
        if let Some(module) = file.0.checked_sub(STD_FILE_ID_BASE)
            .and_then(|index| slime_stdlib::ALL_MODULES.get(index as usize))
        {
            hir.source_editions.insert(file, module.edition);
        }
    }
}

/// Parses a bundled `std.<name>` module as a library unit with its `test` blocks removed.
/// Returns `None` when `name` is not an embedded standard library module.
pub fn resolve_std_module(name: &str, _file: FileId) -> Option<slime_syntax::ParseResult> {
    let (index, module) = std_module(name)?;
    Some(parse_std_module(std_file_id(index)?, module))
}

/// Register the bundled source before parsing so all spans refer to its original bytes.
pub fn resolve_std_module_with_sources(
    name: &str,
    sources: &mut SourceMap,
) -> Option<slime_syntax::ParseResult> {
    let (index, module) = std_module(name)?;
    let file = std_file_id(index)?;
    sources.add_file_with_id(file, module.path, module.source())?;
    Some(parse_std_module(file, module))
}

/// Prepare a named standard-library import for [`prune_std_items`].
/// Only the requested roots and their dependencies have full bodies. Pass
/// every requested name, or `*` for a glob. Always register original text.
pub fn resolve_std_import(
    name: &str,
    roots: &BTreeSet<String>,
    sources: Option<&mut SourceMap>,
) -> Option<slime_syntax::ParseResult> {
    parse_lossless_import(name, roots, sources, ImportMode::Signatures)
}

/// Parse only declarations needed to bind the supplied roots. All requested
/// names (including private names) remain available for visibility checks.
/// Pass the entire union of requests, or `*` to expose all declarations.
pub fn resolve_std_bindings(
    name: &str,
    roots: &BTreeSet<String>,
    sources: Option<&mut SourceMap>,
) -> Option<slime_syntax::ParseResult> {
    parse_lossless_import(name, roots, sources, ImportMode::Bindings)
}

/// Resolve the same declarations as [`resolve_std_bindings`] without retaining
/// a token stream. The compiler needs the annotated tree and diagnostics only.
pub fn resolve_std_bindings_ast(
    name: &str,
    roots: &BTreeSet<String>,
    sources: Option<&mut SourceMap>,
) -> Option<slime_syntax::AstResult> {
    parse_import(name, roots, sources, ImportMode::Bindings, None)
}

enum ImportMode {
    Signatures,
    Bindings,
}

struct ImportBody {
    range: Range<usize>,
    callers: &'static str,
    declaration: Option<&'static ImportDecl>,
}

struct ImportDecl {
    range: Range<usize>,
    ident: Range<usize>,
}

fn parse_lossless_import(
    name: &str,
    roots: &BTreeSet<String>,
    sources: Option<&mut SourceMap>,
    mode: ImportMode,
) -> Option<slime_syntax::ParseResult> {
    let mut tokens = Vec::new();
    let ast = parse_import(name, roots, sources, mode, Some(&mut tokens))?;
    Some(slime_syntax::ParseResult {
        module: ast.module,
        diagnostics: ast.diagnostics,
        tokens,
    })
}

fn parse_import(
    name: &str,
    roots: &BTreeSet<String>,
    sources: Option<&mut SourceMap>,
    mode: ImportMode,
    mut tokens: Option<&mut Vec<slime_syntax::token::Token>>,
) -> Option<slime_syntax::AstResult> {
    let (index, module) = std_module(name)?;
    let file = std_file_id(index)?;
    if let Some(map) = sources {
        map.add_file_with_id(file, module.path, module.source())?;
    }
    // An invalid index can force a second, complete parse. Keep tokens only
    // for the tree we return, including when we take that recovery path.
    let mut parse = |text: &str| {
        let mut parsed = if let Some(out) = tokens.as_deref_mut() {
            let full = slime_syntax::parse_with_edition(file, text, module.edition);
            *out = full.tokens;
            slime_syntax::AstResult { module: full.module, diagnostics: full.diagnostics }
        } else {
            slime_syntax::parse_ast_with_edition(file, text, module.edition)
        };
        parsed.module.items.retain(|item| !matches!(item.kind, ItemKind::Test(_)));
        parsed
    };
    let bodies: &[ImportBody] = include!(concat!(env!("OUT_DIR"), "/std_bodies.rs"));
    if roots.contains("*") || bodies.is_empty() {
        return Some(parse(&module.source_no_tests()));
    }
    let source = module.source();
    let mut bytes = module.source_no_tests().into_owned().into_bytes();
    let helpers = all_helpers(name);
    let mut omitted = Vec::new();
    let mut names = Vec::new();
    for body in bodies {
        if body
            .callers
            .split_ascii_whitespace()
            .any(|s| roots.contains(s) || helpers.contains(&s))
        {
            continue;
        }
        if let (ImportMode::Bindings, Some(decl)) = (&mode, body.declaration) {
            names.push(&source[decl.ident.clone()]);
            bytes[decl.range.clone()].fill(b' ');
        } else {
            omitted.push(body.range.start);
            bytes[body.range.clone()].fill(b' ');
        }
    }
    let text = String::from_utf8(bytes).expect("body boundaries are complete syntax spans");
    let parsed = parse(&text);
    if !parsed.diagnostics.is_empty() {
        return Some(parse(&module.source_no_tests()));
    }
    if (!omitted.is_empty() || !names.is_empty())
        && !omissions_are_dead(&parsed.module.items, roots, helpers, &omitted, &names)
    {
        return Some(parse(&module.source_no_tests()));
    }
    Some(parsed)
}

/// The index is a hint. Check its omissions against the real resolver with
/// every method and intrinsic enabled. The first reachable omitted body
/// would itself be reached from intact syntax, so this check does not need
/// to inspect any omitted body. Future resolution rules remain safe.
fn omissions_are_dead(
    items: &[Item],
    seeds: &BTreeSet<String>,
    helpers: &[&str],
    omitted: &[usize],
    names: &[&str],
) -> bool {
    let mut methods = BTreeSet::new();
    for item in items {
        if let ItemKind::Impl(imp) = &item.kind {
            // Do not turn a local target into an extension impl by dropping
            // the last declaration under its name.
            if let TypeKind::Path(path) = &imp.target.kind {
                if path.segments.last().is_some_and(|s| names.contains(&s.ident.name.as_str())) {
                    return false;
                }
            }
            for member in &imp.items {
                if let ItemKind::Fn(f) = &member.kind {
                    methods.insert(f.name.name.clone());
                }
            }
        }
    }
    let helpers = helpers.iter().map(|&name| name.to_owned()).collect();
    let reach = indexed_reachability(
        items,
        StdItemFilter::Reachable {
            seeds,
            referenced_methods: &methods,
            required_helpers: &helpers,
        },
        names,
    );
    if names.iter().any(|name| reach.live_decls.contains(*name)) {
        return false;
    }
    items.iter().zip(reach.live_items).all(|(item, live)| {
        if !live {
            return true;
        }
        let idx = omitted.partition_point(|&pos| pos < item.span.start as usize);
        !omitted.get(idx).is_some_and(|&pos| pos < item.span.end as usize)
    })
}

fn parse_std_module(file: FileId, module: &StdModule) -> slime_syntax::ParseResult {
    let source = module.source_no_tests();
    let mut parsed = slime_syntax::parse_with_edition(file, &source, module.edition);
    parsed
        .module
        .items
        .retain(|item| !matches!(item.kind, ItemKind::Test(_)));
    parsed
}

/// Root requests for pruning a parsed embedded `std.<name>` module.
pub enum StdItemFilter<'a> {
    /// Keep every non-test item (used for `pub use std.<m>.*` or fallback).
    All,
    /// Keep only items transitively reachable from `seeds` (top-level decl
    /// names), matching inherent/built-in method names (`referenced_methods`),
    /// and `required_helpers` (intrinsic `embedded_fn` targets).
    Reachable {
        /// Top-level declaration names requested explicitly or via re-export.
        seeds: &'a BTreeSet<String>,
        /// Method call names referenced by importing code or retained `std` items.
        referenced_methods: &'a BTreeSet<String>,
        /// Free helper names required by compiler intrinsics.
        required_helpers: &'a BTreeSet<String>,
    },
}

/// Returns embedded free helper names required by compiler intrinsics when
/// `mod_name` is lowered for a program referencing `referenced_methods`.
pub fn required_std_helpers(
    mod_name: &str,
    referenced_methods: &BTreeSet<String>,
) -> &'static [&'static str] {
    let helpers = all_helpers(mod_name);
    let needed = !helpers.is_empty() && referenced_methods.iter().any(|method| {
        slime_diagnostics::builtins::std_helper_modules_for_method(method).contains(&mod_name)
    });
    if !needed {
        return &[];
    }
    helpers
}

fn all_helpers(mod_name: &str) -> &'static [&'static str] {
    match mod_name {
        "map" => &["erase_index"],
        "collections" => &["sort_unstable", "stable_order"],
        _ => &[],
    }
}

/// Check visibility of requested names before pruning the remaining syntax.
pub(crate) fn collect_pub_exports(items: &[Item]) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut exports = BTreeSet::new();
    let mut record = |name: &str, is_pub: bool| {
        if seen.insert(name.to_owned()) && is_pub {
            exports.insert(name.to_owned());
        }
    };
    for item in items {
        let is_pub = item.vis.is_pub();
        match &item.kind {
            ItemKind::Mod(m) => record(&m.name.name, is_pub),
            ItemKind::Fn(f) => record(&f.name.name, is_pub),
            ItemKind::Struct(s) => record(&s.name.name, is_pub),
            ItemKind::Enum(e) => record(&e.name.name, is_pub),
            ItemKind::Trait(t) => record(&t.name.name, is_pub),
            ItemKind::Capability(c) => record(&c.name.name, is_pub),
            ItemKind::TypeAlias(t) => record(&t.name.name, is_pub),
            ItemKind::Const(c) => record(&c.name.name, is_pub),
            ItemKind::Extern(ext) => {
                for sub in &ext.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        record(&f.name.name, is_pub);
                    }
                }
            }
            ItemKind::Use(_) | ItemKind::Impl(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
        }
    }
    exports
}

struct Reachability {
    live_items: Vec<bool>,
    live_decls: BTreeSet<String>,
    live_impl_methods: Vec<Vec<bool>>,
    discovered_methods: BTreeSet<String>,
}

struct ImplIndex {
    item_idx: usize,
    target_name: Option<String>,
    target_is_local: bool,
    trait_names: Vec<String>,
    is_trait_impl: bool,
    methods: Vec<(usize, String)>,
}

/// Computes newly discovered method calls reachable under `filter` without cloning AST nodes.
pub fn std_reachable_methods(items: &[Item], filter: StdItemFilter<'_>) -> BTreeSet<String> {
    compute_reachability(items, filter).discovered_methods
}

/// Filters `items` to those reachable under `filter`, preserving original source
/// order and spans. Returns the retained items and any additional method names
/// referenced by those retained items.
pub fn prune_std_items(
    items: Vec<Item>,
    filter: StdItemFilter<'_>,
) -> (Vec<Item>, BTreeSet<String>) {
    if matches!(filter, StdItemFilter::All) {
        let mut discovered = BTreeSet::new();
        let kept: Vec<Item> = items
            .into_iter()
            .filter(|item| !matches!(item.kind, ItemKind::Test(_)))
            .collect();
        for item in &kept {
            collect_method_names_in_item(item, &mut discovered);
        }
        return (kept, discovered);
    }

    let reach = compute_reachability(&items, filter);
    let mut impl_cursor = 0usize;
    let mut kept = Vec::new();
    for (idx, mut item) in items.into_iter().enumerate() {
        if matches!(item.kind, ItemKind::Test(_)) {
            continue;
        }
        match &mut item.kind {
            ItemKind::Impl(imp) => {
                let flags = &reach.live_impl_methods[impl_cursor];
                impl_cursor += 1;
                if !reach.live_items[idx] {
                    continue;
                }
                if imp.trait_ref.is_none() {
                    let mut m_pos = 0usize;
                    imp.items.retain(|sub| {
                        if matches!(sub.kind, ItemKind::Fn(_)) {
                            let keep = flags[m_pos];
                            m_pos += 1;
                            keep
                        } else {
                            true
                        }
                    });
                }
                kept.push(item);
            }
            ItemKind::Extern(ext) => {
                if !reach.live_items[idx] {
                    continue;
                }
                ext.items.retain(|sub| match &sub.kind {
                    ItemKind::Fn(f) => reach.live_decls.contains(&f.name.name),
                    _ => true,
                });
                if !ext.items.is_empty() {
                    kept.push(item);
                }
            }
            _ => {
                if reach.live_items[idx] {
                    kept.push(item);
                }
            }
        }
    }
    (kept, reach.discovered_methods)
}

fn compute_reachability(items: &[Item], filter: StdItemFilter<'_>) -> Reachability {
    indexed_reachability(items, filter, &[])
}

fn indexed_reachability(items: &[Item], filter: StdItemFilter<'_>, omitted: &[&str]) -> Reachability {
    let StdItemFilter::Reachable {
        seeds,
        referenced_methods,
        required_helpers,
    } = filter
    else {
        let mut discovered_methods = BTreeSet::new();
        let mut live_items = Vec::with_capacity(items.len());
        let mut live_impl_methods = Vec::new();
        for item in items {
            let keep = !matches!(item.kind, ItemKind::Test(_));
            live_items.push(keep);
            if keep {
                collect_method_names_in_item(item, &mut discovered_methods);
            }
            if let ItemKind::Impl(imp) = &item.kind {
                let count = imp
                    .items
                    .iter()
                    .filter(|sub| matches!(sub.kind, ItemKind::Fn(_)))
                    .count();
                live_impl_methods.push(vec![keep; count]);
            }
        }
        return Reachability {
            live_items,
            live_decls: BTreeSet::new(),
            live_impl_methods,
            discovered_methods,
        };
    };

    // Keep omitted names as empty buckets. A reference from any live
    // declaration then marks the name live and forces a complete reparse.
    let mut decl_indices = HashMap::<&str, Vec<usize>>::with_capacity(items.len() + omitted.len());
    for &name in omitted {
        decl_indices.entry(name).or_default();
    }
    for (idx, item) in items.iter().enumerate() {
        match &item.kind {
            ItemKind::Mod(m) => decl_indices.entry(m.name.name.as_str()).or_default().push(idx),
            ItemKind::Fn(f) => decl_indices.entry(f.name.name.as_str()).or_default().push(idx),
            ItemKind::Struct(s) => decl_indices.entry(s.name.name.as_str()).or_default().push(idx),
            ItemKind::Enum(e) => decl_indices.entry(e.name.name.as_str()).or_default().push(idx),
            ItemKind::Trait(t) => decl_indices.entry(t.name.name.as_str()).or_default().push(idx),
            ItemKind::Capability(c) => {
                decl_indices.entry(c.name.name.as_str()).or_default().push(idx);
            }
            ItemKind::TypeAlias(t) => {
                decl_indices.entry(t.name.name.as_str()).or_default().push(idx);
            }
            ItemKind::Const(c) => decl_indices.entry(c.name.name.as_str()).or_default().push(idx),
            ItemKind::Extern(ext) => {
                for sub in &ext.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        decl_indices.entry(f.name.name.as_str()).or_default().push(idx);
                    }
                }
            }
            ItemKind::Use(u) => {
                for alias in std_use_item_aliases(u) {
                    decl_indices.entry(alias).or_default().push(idx);
                }
            }
            ItemKind::Impl(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
        }
    }

    let mut impls = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let ItemKind::Impl(imp) = &item.kind else {
            continue;
        };
        let target_name = match &imp.target.kind {
            TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.clone()),
            _ => None,
        };
        let target_is_local = target_name
            .as_deref()
            .is_some_and(|name| decl_indices.contains_key(name));
        let mut trait_names = Vec::new();
        if let Some(tr) = &imp.trait_ref {
            if let TypeKind::Path(p) = &tr.kind {
                for seg in &p.segments {
                    trait_names.push(seg.ident.name.clone());
                }
            }
        }
        let methods = imp
            .items
            .iter()
            .enumerate()
            .filter_map(|(sub_idx, sub)| {
                if let ItemKind::Fn(f) = &sub.kind {
                    Some((sub_idx, f.name.name.clone()))
                } else {
                    None
                }
            })
            .collect();
        impls.push(ImplIndex {
            item_idx: idx,
            target_name,
            target_is_local,
            trait_names,
            is_trait_impl: imp.trait_ref.is_some(),
            methods,
        });
    }

    let mut live_items = vec![false; items.len()];
    let mut live_decls = BTreeSet::new();
    let mut live_impl_methods: Vec<Vec<bool>> = impls
        .iter()
        .map(|info| vec![false; info.methods.len()])
        .collect();
    let mut impl_header_visited = vec![false; impls.len()];
    let mut live_methods = BTreeSet::new();
    let mut discovered_methods = BTreeSet::new();
    let mut worklist = Vec::new();

    for name in seeds.iter().chain(required_helpers.iter()) {
        enqueue_decl(
            name,
            &decl_indices,
            &mut live_decls,
            &mut live_items,
            &mut worklist,
        );
    }

    let mut walker = ReachWalker {
        decl_indices: &decl_indices,
        live_decls: &mut live_decls,
        live_items: &mut live_items,
        worklist: &mut worklist,
        live_methods: &mut live_methods,
        discovered_methods: &mut discovered_methods,
    };

    loop {
        let mut progressed = false;

        while let Some(idx) = walker.worklist.pop() {
            progressed = true;
            walker.walk_item(&items[idx]);
        }

        for (k, info) in impls.iter().enumerate() {
            let ItemKind::Impl(imp) = &items[info.item_idx].kind else {
                continue;
            };
            if info.is_trait_impl {
                if walker.live_items[info.item_idx] {
                    continue;
                }
                let trait_live = info
                    .trait_names
                    .iter()
                    .any(|name| walker.live_decls.contains(name));
                let target_live = info
                    .target_name
                    .as_deref()
                    .is_some_and(|name| walker.live_decls.contains(name));
                if trait_live || target_live {
                    walker.live_items[info.item_idx] = true;
                    progressed = true;
                    for name in &info.trait_names {
                        enqueue_decl(
                            name,
                            walker.decl_indices,
                            walker.live_decls,
                            walker.live_items,
                            walker.worklist,
                        );
                    }
                    if let Some(target) = &info.target_name {
                        enqueue_decl(
                            target,
                            walker.decl_indices,
                            walker.live_decls,
                            walker.live_items,
                            walker.worklist,
                        );
                    }
                    live_impl_methods[k].fill(true);
                    impl_header_visited[k] = true;
                    walker.walk_impl_header(imp);
                    for sub in &imp.items {
                        walker.walk_item(sub);
                    }
                }
                continue;
            }

            if info.target_is_local
                && !info
                    .target_name
                    .as_deref()
                    .is_some_and(|name| walker.live_decls.contains(name))
            {
                continue;
            }

            for (m_pos, (sub_idx, mname)) in info.methods.iter().enumerate() {
                if live_impl_methods[k][m_pos]
                    || !(referenced_methods.contains(mname) || walker.live_methods.contains(mname))
                {
                    continue;
                }
                live_impl_methods[k][m_pos] = true;
                walker.live_items[info.item_idx] = true;
                progressed = true;
                if !impl_header_visited[k] {
                    impl_header_visited[k] = true;
                    walker.walk_impl_header(imp);
                    for sub in &imp.items {
                        if !matches!(sub.kind, ItemKind::Fn(_)) {
                            walker.walk_item(sub);
                        }
                    }
                }
                walker.walk_item(&imp.items[*sub_idx]);
            }
        }

        if !progressed {
            break;
        }
    }

    Reachability {
        live_items,
        live_decls,
        live_impl_methods,
        discovered_methods,
    }
}

fn enqueue_decl(
    name: &str,
    decl_indices: &HashMap<&str, Vec<usize>>,
    live_decls: &mut BTreeSet<String>,
    live_items: &mut [bool],
    worklist: &mut Vec<usize>,
) {
    let Some(indices) = decl_indices.get(name) else {
        return;
    };
    live_decls.insert(name.to_owned());
    for &idx in indices {
        if !live_items[idx] {
            live_items[idx] = true;
            worklist.push(idx);
        }
    }
}

struct ReachWalker<'a> {
    decl_indices: &'a HashMap<&'a str, Vec<usize>>,
    live_decls: &'a mut BTreeSet<String>,
    live_items: &'a mut [bool],
    worklist: &'a mut Vec<usize>,
    live_methods: &'a mut BTreeSet<String>,
    discovered_methods: &'a mut BTreeSet<String>,
}

impl ReachWalker<'_> {
    fn visit_name(&mut self, name: &str) {
        enqueue_decl(
            name,
            self.decl_indices,
            self.live_decls,
            self.live_items,
            self.worklist,
        );
    }

    fn walk_attrs(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            for arg in &attr.args {
                self.walk_expr(&arg.value);
            }
        }
    }

    fn walk_impl_header(&mut self, imp: &ImplItem) {
        self.walk_generics(&imp.generics);
        if let Some(tr) = &imp.trait_ref {
            self.walk_type(tr);
        }
        self.walk_type(&imp.target);
        self.walk_where_clause(imp.where_clause.as_ref());
    }

    fn walk_item(&mut self, item: &Item) {
        self.walk_attrs(&item.attrs);
        match &item.kind {
            ItemKind::Mod(m) => {
                if let Some(items) = &m.body {
                    for sub in items {
                        self.walk_item(sub);
                    }
                }
            }
            ItemKind::Fn(f) => {
                self.walk_generics(&f.generics);
                for param in &f.params {
                    self.walk_attrs(&param.attrs);
                    if let Some(ty) = &param.ty {
                        self.walk_type(ty);
                    }
                    if let Some(refinement) = &param.refinement {
                        self.walk_expr(refinement);
                    }
                    if let Some(default) = &param.default {
                        self.walk_expr(default);
                    }
                }
                if let Some(ret) = &f.ret {
                    self.walk_type(ret);
                }
                if let Some(needs) = &f.needs {
                    for cap in &needs.capabilities {
                        self.walk_path(cap);
                    }
                }
                self.walk_where_clause(f.where_clause.as_ref());
                if let Some(body) = &f.body {
                    self.walk_block(body);
                }
            }
            ItemKind::Struct(s) => {
                self.walk_generics(&s.generics);
                self.walk_where_clause(s.where_clause.as_ref());
                match &s.body {
                    StructBody::Named(fields) => {
                        for field in fields {
                            self.walk_struct_field(field);
                        }
                    }
                    StructBody::Tuple(fields) => {
                        for field in fields {
                            self.walk_attrs(&field.attrs);
                            self.walk_type(&field.ty);
                        }
                    }
                    StructBody::Unit => {}
                }
            }
            ItemKind::Enum(e) => {
                self.walk_generics(&e.generics);
                self.walk_where_clause(e.where_clause.as_ref());
                for variant in &e.variants {
                    self.walk_attrs(&variant.attrs);
                    match &variant.kind {
                        EnumVariantKind::Unit => {}
                        EnumVariantKind::Tuple(fields) => {
                            for field in fields {
                                self.walk_attrs(&field.attrs);
                                self.walk_type(&field.ty);
                            }
                        }
                        EnumVariantKind::Struct(fields) => {
                            for field in fields {
                                self.walk_struct_field(field);
                            }
                        }
                    }
                    if let Some(disc) = &variant.discriminant {
                        self.walk_expr(disc);
                    }
                }
            }
            ItemKind::Trait(t) => {
                self.walk_generics(&t.generics);
                for st in &t.supertraits {
                    self.walk_type(st);
                }
                self.walk_where_clause(t.where_clause.as_ref());
                for sub in &t.items {
                    self.walk_item(sub);
                }
            }
            ItemKind::Impl(imp) => {
                self.walk_impl_header(imp);
                for sub in &imp.items {
                    self.walk_item(sub);
                }
            }
            ItemKind::Capability(c) => {
                for sub in &c.items {
                    self.walk_item(sub);
                }
            }
            ItemKind::TypeAlias(t) => {
                self.walk_generics(&t.generics);
                for bound in &t.bounds {
                    self.walk_type(bound);
                }
                self.walk_where_clause(t.where_clause.as_ref());
                if let Some(ty) = &t.ty {
                    self.walk_type(ty);
                }
            }
            ItemKind::Const(c) => {
                self.walk_type(&c.ty);
                if let Some(val) = &c.value {
                    self.walk_expr(val);
                }
            }
            ItemKind::Extern(ext) => {
                for sub in &ext.items {
                    let is_live = match &sub.kind {
                        ItemKind::Fn(f) => self.live_decls.contains(&f.name.name),
                        _ => true,
                    };
                    if is_live {
                        self.walk_item(sub);
                    }
                }
            }
            ItemKind::Use(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
        }
    }

    fn walk_struct_field(&mut self, field: &StructField) {
        self.walk_attrs(&field.attrs);
        self.walk_type(&field.ty);
        if let Some(refinement) = &field.refinement {
            self.walk_expr(refinement);
        }
        if let Some(default) = &field.default {
            self.walk_expr(default);
        }
    }

    fn walk_generics(&mut self, generics: &[GenericParam]) {
        for gp in generics {
            match gp {
                GenericParam::Type { bounds, default, .. } => {
                    for bound in bounds {
                        self.walk_type(bound);
                    }
                    if let Some(def) = default {
                        self.walk_type(def);
                    }
                }
                GenericParam::Const { ty, default, .. } => {
                    self.walk_type(ty);
                    if let Some(def) = default {
                        self.walk_expr(def);
                    }
                }
            }
        }
    }

    fn walk_where_clause(&mut self, wc: Option<&WhereClause>) {
        let Some(wc) = wc else { return };
        for pred in &wc.predicates {
            match pred {
                WherePredicate::TypeBound { ty, bounds, .. } => {
                    self.walk_type(ty);
                    for bound in bounds {
                        self.walk_type(bound);
                    }
                }
                WherePredicate::Refinement { expr, .. } => self.walk_expr(expr),
            }
        }
    }

    fn walk_path(&mut self, path: &Path) {
        for seg in &path.segments {
            self.visit_name(&seg.ident.name);
            self.walk_generic_args(&seg.generics);
        }
    }

    fn walk_generic_args(&mut self, args: &[GenericArg]) {
        for arg in args {
            match arg {
                GenericArg::Type(ty) => self.walk_type(ty),
                GenericArg::Const(expr) => self.walk_expr(expr),
            }
        }
    }

    fn walk_type(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Path(path) => self.walk_path(path),
            TypeKind::Tuple(tys) => {
                for t in tys {
                    self.walk_type(t);
                }
            }
            TypeKind::Array { elem, len } => {
                self.walk_type(elem);
                self.walk_expr(len);
            }
            TypeKind::Slice(elem) => self.walk_type(elem),
            TypeKind::Fn { params, ret, needs } => {
                for param in params {
                    self.walk_type(&param.ty);
                }
                if let Some(ret) = ret {
                    self.walk_type(ret);
                }
                if let Some(needs) = needs {
                    for cap in &needs.capabilities {
                        self.walk_path(cap);
                    }
                }
            }
            TypeKind::Refined { base, predicate } => {
                self.walk_type(base);
                self.walk_expr(predicate);
            }
            TypeKind::Attributed { attrs, inner } => {
                self.walk_attrs(attrs);
                self.walk_type(inner);
            }
            TypeKind::Infer | TypeKind::Error => {}
        }
    }

    fn walk_block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Let {
                    pattern,
                    ty,
                    init,
                    else_branch,
                    ..
                } => {
                    self.walk_pattern(pattern);
                    if let Some(ty) = ty {
                        self.walk_type(ty);
                    }
                    self.walk_expr(init);
                    if let Some(eb) = else_branch {
                        self.walk_block(eb);
                    }
                }
                StmtKind::Assign { target, value, .. } => {
                    self.walk_expr(target);
                    self.walk_expr(value);
                }
                StmtKind::Expr { expr, .. } => self.walk_expr(expr),
                StmtKind::Defer { body } | StmtKind::ErrDefer { body } => self.walk_expr(body),
                StmtKind::WorkgroupVar { ty, .. } => self.walk_type(ty),
                StmtKind::Item(item) => self.walk_item(item),
                StmtKind::Empty => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.walk_expr(tail);
        }
    }

    fn walk_pattern(&mut self, pat: &Pattern) {
        match &pat.kind {
            PatternKind::Ident { subpattern, .. } => {
                if let Some(sub) = subpattern {
                    self.walk_pattern(sub);
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.walk_pattern(s);
                }
                if let Some(e) = end {
                    self.walk_pattern(e);
                }
            }
            PatternKind::Path(path) => self.walk_path(path),
            PatternKind::EnumShorthand { payload, .. } => match payload {
                EnumPatPayload::Unit => {}
                EnumPatPayload::Tuple(fields) => {
                    for f in fields {
                        self.walk_pattern(f);
                    }
                }
                EnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(p) = &f.pattern {
                            self.walk_pattern(p);
                        }
                    }
                }
            },
            PatternKind::TupleStruct { path, fields } => {
                self.walk_path(path);
                for f in fields {
                    self.walk_pattern(f);
                }
            }
            PatternKind::Struct { path, fields, .. } => {
                self.walk_path(path);
                for f in fields {
                    if let Some(p) = &f.pattern {
                        self.walk_pattern(p);
                    }
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Slice(ps) | PatternKind::Or(ps) => {
                for p in ps {
                    self.walk_pattern(p);
                }
            }
            PatternKind::Wildcard | PatternKind::Literal { .. } | PatternKind::Error => {}
        }
    }

    fn walk_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Path(path) => self.walk_path(path),
            ExprKind::EnumShorthand { args: Some(args), .. } => {
                for arg in args {
                    self.walk_expr(&arg.value);
                }
            }
            ExprKind::Tuple(es) | ExprKind::Array(es) => {
                for e in es {
                    self.walk_expr(e);
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.walk_expr(value);
                self.walk_expr(count);
            }
            ExprKind::MapLit(entries) => {
                for entry in entries {
                    self.walk_expr(&entry.key);
                    self.walk_expr(&entry.value);
                }
            }
            ExprKind::StructLit { path, fields, rest } => {
                self.walk_path(path);
                for field in fields {
                    if let Some(val) = &field.value {
                        self.walk_expr(val);
                    }
                }
                if let Some(rest) = rest {
                    self.walk_expr(rest);
                }
            }
            ExprKind::Unary { expr: inner, .. }
            | ExprKind::Try { expr: inner }
            | ExprKind::FieldProject { base: inner, .. } => self.walk_expr(inner),
            ExprKind::Field { base, field } => {
                // Keep field accesses out of `discovered_methods` so struct
                // fields cannot pull unrelated built-in `std` modules.
                if let ExprKind::Path(p) = &base.kind {
                    if p.segments
                        .iter()
                        .any(|s| self.decl_indices.contains_key(s.ident.name.as_str()))
                    {
                        self.live_methods.insert(field.name.clone());
                    }
                }
                self.walk_expr(base);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.walk_expr(lhs);
                self.walk_expr(rhs);
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.walk_expr(s);
                }
                if let Some(e) = end {
                    self.walk_expr(e);
                }
            }
            ExprKind::MethodCall {
                base,
                method,
                turbofish,
                args,
            } => {
                self.live_methods.insert(method.name.clone());
                self.discovered_methods.insert(method.name.clone());
                self.walk_expr(base);
                self.walk_generic_args(turbofish);
                for arg in args {
                    self.walk_expr(&arg.value);
                }
            }
            ExprKind::TypeApply { expr: inner, args } => {
                self.walk_expr(inner);
                self.walk_generic_args(args);
            }
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => {
                self.walk_expr(callee);
                self.walk_generic_args(turbofish);
                for arg in args {
                    self.walk_expr(&arg.value);
                }
            }
            ExprKind::Index { base, index } => {
                self.walk_expr(base);
                self.walk_expr(index);
            }
            ExprKind::Block(block) | ExprKind::Loop { body: block, .. } => self.walk_block(block),
            ExprKind::ComptimeFor { target, body, .. } => {
                self.walk_type(target);
                self.walk_block(body);
            }
            ExprKind::When {
                then_branch,
                else_branch,
                ..
            } => {
                self.walk_block(then_branch);
                if let Some(other) = else_branch {
                    self.walk_expr(other);
                }
            }
            ExprKind::If {
                pattern,
                cond,
                then_branch,
                else_branch,
            } => {
                if let Some(pat) = pattern {
                    self.walk_pattern(pat);
                }
                self.walk_expr(cond);
                self.walk_block(then_branch);
                match else_branch {
                    Some(ElseBranch::Block(block)) => self.walk_block(block),
                    Some(ElseBranch::If(inner)) => self.walk_expr(inner),
                    None => {}
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.walk_expr(scrutinee);
                for arm in arms {
                    self.walk_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.walk_expr(guard);
                    }
                    self.walk_expr(&arm.body);
                }
            }
            ExprKind::For { binders, iter, body, .. } => {
                for binder in binders {
                    self.walk_pattern(&binder.pattern);
                }
                self.walk_expr(iter);
                self.walk_block(body);
            }
            ExprKind::While {
                pattern,
                cond,
                body,
                ..
            } => {
                if let Some(pat) = pattern {
                    self.walk_pattern(pat);
                }
                self.walk_expr(cond);
                self.walk_block(body);
            }
            ExprKind::Break { value, .. } | ExprKind::Return { value } => {
                if let Some(v) = value {
                    self.walk_expr(v);
                }
            }
            ExprKind::Yield { value } => self.walk_expr(value),
            ExprKind::Assert { cond, message } => {
                self.walk_expr(cond);
                if let Some(m) = message {
                    self.walk_expr(m);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                for param in params {
                    self.walk_pattern(&param.pattern);
                    if let Some(ty) = &param.ty {
                        self.walk_type(ty);
                    }
                }
                if let Some(ret) = ret {
                    self.walk_type(ret);
                }
                self.walk_expr(body);
            }
            ExprKind::Provide { providers, body } => {
                for p in providers {
                    self.walk_expr(p);
                }
                self.walk_block(body);
            }
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr { expr, .. } = part {
                        self.walk_expr(expr);
                    }
                }
            }
            ExprKind::Literal(_)
            | ExprKind::EnumShorthand { args: None, .. }
            | ExprKind::Continue { .. }
            | ExprKind::Error => {}
        }
    }
}

/// Emits `E0211` directly on every unresolved `use` declaration left in `hir.imports`.
/// Call this only on standalone compilations where no package linker resolves external deps.
pub fn check_unresolved_imports(hir: &HirModule, diagnostics: &mut Vec<Diagnostic>) {
    for imp in &hir.imports {
        let target = if imp.is_glob {
            format!("{}.*", imp.path.join("."))
        } else if imp.items.is_empty() {
            imp.path.join(".")
        } else {
            format!("{}.{{{}}}", imp.path.join("."), imp.items.join(", "))
        };
        diagnostics.push(
            Diagnostic::error(format!("cannot resolve import `{target}`"))
                .with_code("E0211")
                .with_primary(imp.span, "unresolved import"),
        );
    }
}

/// Parsed target of a `use std.<module>...` import item.
pub enum StdUseTarget {
    /// Wildcard import (`use std.<module>.*`).
    Glob {
        /// Standard-library module name.
        module: String,
    },
    /// Named import (`use std.<module>.{...}` or `use std.<module>.item`).
    Items {
        /// Standard-library module name.
        module: String,
        /// `(exported_name, local_alias)` pairs requested by the import.
        entries: Vec<(String, String)>,
    },
}

fn std_use_item_aliases(u: &UseItem) -> Vec<&str> {
    let segs: Vec<&str> = u.path.segments.iter().map(|s| s.ident.name.as_str()).collect();
    if segs.first() != Some(&"std") || segs.len() < 2 {
        return Vec::new();
    }
    match (&u.suffix, segs.len()) {
        (Some(UseSuffix::Group(trees)), 2) => trees
            .iter()
            .filter_map(|tree| {
                tree.alias
                    .as_ref()
                    .map(|a| a.name.as_str())
                    .or_else(|| tree.segments.last().map(|s| s.name.as_str()))
            })
            .collect(),
        (None, 3) => vec![u.alias.as_ref().map_or(segs[2], |a| a.name.as_str())],
        _ => Vec::new(),
    }
}

/// Extracts an embedded `std.<module>` import specification from a `use` item, if targeted.
pub fn parse_std_use(u: &UseItem) -> Option<StdUseTarget> {
    let segs: Vec<&str> = u.path.segments.iter().map(|s| s.ident.name.as_str()).collect();
    if segs.first() != Some(&"std") || segs.len() < 2 {
        return None;
    }
    let module = segs[1].to_owned();
    match (&u.suffix, segs.len()) {
        (Some(UseSuffix::Glob(_)), 2) => Some(StdUseTarget::Glob { module }),
        (Some(UseSuffix::Group(trees)), 2) => {
            let mut entries = Vec::with_capacity(trees.len());
            collect_group_entries(trees, &mut entries);
            Some(StdUseTarget::Items { module, entries })
        }
        (None, 3) => {
            let item = segs[2].to_owned();
            let alias = u.alias.as_ref().map_or_else(|| item.clone(), |a| a.name.clone());
            Some(StdUseTarget::Items {
                module,
                entries: vec![(item, alias)],
            })
        }
        _ => None,
    }
}

fn collect_group_entries(trees: &[UseTree], out: &mut Vec<(String, String)>) {
    for tree in trees {
        if let Some(last) = tree.segments.last() {
            let item = last.name.clone();
            let alias = tree
                .alias
                .as_ref()
                .map_or_else(|| item.clone(), |a| a.name.clone());
            out.push((item, alias));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_index_cannot_hide_requested_or_transitive_functions() {
        let parsed = slime_syntax::parse_with_edition(
            FileId(0),
            "pub fn entry() -> u8 { helper() }\nfn helper() -> u8 { missing() }\n",
            slime_syntax::Edition::V04,
        );
        assert!(parsed.diagnostics.is_empty());
        let items = &parsed.module.items;
        let roots = BTreeSet::from(["entry".to_owned()]);
        assert!(omissions_are_dead(items, &roots, &[], &[], &["unused"]));
        assert!(!omissions_are_dead(items, &roots, &[], &[], &["missing"]));
        assert!(!omissions_are_dead(items, &roots, &[], &[], &["entry"]));
        assert!(!omissions_are_dead(items, &roots, &["intrinsic"], &[], &["intrinsic"]));
    }
}
