//! Embedded `std.<module>` resolution and unresolved `use` diagnostics.

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_syntax::ast::{ItemKind, UseItem, UseSuffix, UseTree};

use crate::hir::HirModule;

/// Parses a bundled `std.<name>` module as a library unit with its `test` blocks removed.
/// Returns `None` when `name` is not an embedded standard library module.
pub fn resolve_std_module(name: &str, file: FileId) -> Option<slime_syntax::ParseResult> {
    Some(parse_std_module(file, slime_stdlib::get_module(name)?.source))
}

/// Register the bundled source before parsing so all spans refer to its original bytes.
pub fn resolve_std_module_with_sources(
    name: &str,
    sources: &mut SourceMap,
) -> Option<slime_syntax::ParseResult> {
    let source = slime_stdlib::get_module(name)?.source;
    let file = sources.add_file(format!("std/{name}.slime"), source);
    Some(parse_std_module(file, source))
}

fn parse_std_module(file: FileId, source: &str) -> slime_syntax::ParseResult {
    let mut parsed = slime_syntax::parse(file, source);
    parsed
        .module
        .items
        .retain(|item| !matches!(item.kind, ItemKind::Test(_)));
    parsed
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

pub(crate) enum StdUseTarget {
    Glob { module: String },
    Items { module: String, entries: Vec<(String, String)> },
}

/// Extracts an embedded `std.<module>` import specification from a `use` item, if targeted.
pub(crate) fn parse_std_use(u: &UseItem) -> Option<StdUseTarget> {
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
