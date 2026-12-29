//! Embedded `std.<module>` resolution and unresolved `use` diagnostics.

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_stdlib::StdModule;
use slime_syntax::ast::{ItemKind, UseItem, UseSuffix, UseTree};

use crate::hir::{HirFn, HirModule};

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
    for (index, module) in slime_stdlib::ALL_MODULES.iter().enumerate() {
        if let Some(file) = std_file_id(index) {
            sources.add_file_with_id(file, module.path, module.source);
        }
    }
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
    sources.add_file_with_id(file, module.path, module.source)?;
    Some(parse_std_module(file, module))
}

fn parse_std_module(file: FileId, module: &StdModule) -> slime_syntax::ParseResult {
    let mut parsed = slime_syntax::parse_with_edition(file, module.source, module.edition);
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
