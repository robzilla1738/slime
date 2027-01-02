//! Per-file semantic index powering hover, go-to-definition, references, symbols,
//! completions, and incremental dependency/test-impact tracking.

mod relative;
mod relocate;

pub use relative::NavigationRows;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use slime_check::{CheckResult, Ty};
use slime_diagnostics::{FileId, Span};
use slime_hir::{
    DefId, HirBlock, HirCallArg, HirEnum, HirEnumPatPayload, HirExpr, HirExprKind,
    HirFn, HirId, HirModule, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirType,
    HirTypeKind, HirVariantKind, LocalId, Resolution, ValidatedAttrs,
};
use slime_syntax::ast::ParamMode;

use crate::hash::{def_key, fn_key};

/// Exact Slime reserved keywords (34 total, matching `docs/spec/01-grammar-and-types.md`).
pub const SLIME_KEYWORDS: [&str; 34] = [
    "assert", "break", "capability", "const", "continue", "else", "enum", "extern", "false",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "mut", "pub", "return",
    "self", "Self", "struct", "take", "test", "trait", "true", "type", "use", "uses", "where",
    "while", "with",
];

/// Source location returned by `goto_definition` and `references`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// File containing this location.
    pub file: FileId,
    /// Byte span within `file`.
    pub span: Span,
}

/// Kind of symbol for outline and completion UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// Function or method.
    Function,
    /// Method attached to a type or trait.
    Method,
    /// Struct declaration.
    Struct,
    /// Struct field.
    Field,
    /// Enum declaration.
    Enum,
    /// Enum variant.
    Variant,
    /// Trait declaration.
    Trait,
    /// Constant declaration.
    Constant,
    /// Type alias.
    TypeAlias,
    /// Capability declaration.
    Capability,
    /// Local variable or parameter.
    Variable,
    /// Test block.
    Test,
    /// Module declaration.
    Module,
}

/// Hierarchical document symbol entry (for `textDocument/documentSymbol`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSymbol {
    /// Display name.
    pub name: String,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// Optional concise type/signature detail.
    pub detail: Option<String>,
    /// Full item span.
    pub span: Span,
    /// Selection / name span.
    pub selection_span: Span,
    /// Child symbols (fields, variants, trait methods).
    pub children: Vec<DocumentSymbol>,
}

/// Rich hover payload returned at a byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverInfo {
    /// Hovered source span.
    pub span: Span,
    /// Symbol or expression display label.
    pub label: String,
    /// Resolved type string.
    pub type_str: String,
    /// Attribute tags (e.g., `["@gpu(vertex)", "@no_alloc"]`).
    pub attrs: Vec<String>,
    /// Required capabilities (`needs { ... }`).
    pub needs: Vec<String>,
    /// Formatted markdown hover text for LSP clients.
    pub markdown: String,
}

/// Completion item kind (subset aligned with LSP 3.17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    /// Language keyword.
    Keyword,
    /// Function or method.
    Function,
    /// Method on receiver type.
    Method,
    /// Struct / enum / trait / type alias.
    Type,
    /// Struct field.
    Field,
    /// Enum variant.
    Variant,
    /// Local binding or parameter.
    Variable,
    /// Constant.
    Constant,
    /// Built-in capability or trait.
    Module,
}

/// Single completion suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    /// Inserted text / label.
    pub label: String,
    /// Completion kind.
    pub kind: CompletionKind,
    /// Optional concise type or signature hint.
    pub detail: Option<String>,
}

/// Indexed reference or definition occurrence for navigation and reference search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolOccurrence {
    /// Source span of the reference or declaration.
    pub span: Span,
    /// Stable cross-edit key (e.g., `fn:step_arena`; empty for locals keyed by `target_local`).
    pub key: String,
    /// Target `DefId`, if resolved to a top-level/member definition.
    pub target_def: Option<DefId>,
    /// Target `LocalId`, if resolved to a local binding/parameter.
    pub target_local: Option<LocalId>,
    /// Target declaration span for `goto_definition`.
    pub target_span: Span,
    /// True if this occurrence is the declaration itself.
    pub is_def: bool,
}

/// Complete semantic index built from one checked [`HirModule`].
#[derive(Clone, Debug, Default)]
pub struct FileIndex {
    /// Top-level document symbols with nested children.
    pub symbols: Vec<DocumentSymbol>,
    navigation: relative::Navigation,
    /// Forward dependency graph: `caller_key -> callee_or_type_keys`.
    pub deps: BTreeMap<String, BTreeSet<String>>,
    /// Reverse dependency graph: `target_key -> dependent_keys`.
    pub rev_deps: BTreeMap<String, BTreeSet<String>>,
    /// Fine-grained projection dependency graph: `consumer_key -> projection_keys`
    /// (`struct_meta:`, `struct_shape:`, `field:S.f`, `enum_meta:`, `enum_variants:`,
    /// `variant:E.V`, `fn:...`, `const:...`, `type:...`, `trait:...`).
    pub proj_deps: BTreeMap<String, BTreeSet<String>>,
    /// Reverse fine-grained projection graph: `projection_key -> consumer_keys`.
    pub rev_proj_deps: BTreeMap<String, BTreeSet<String>>,
    /// Test keys mapped to display names.
    pub tests: BTreeMap<String, String>,
    /// Struct field names and types keyed by struct name.
    pub struct_fields: BTreeMap<String, Vec<(String, String)>>,
    /// Inherent + trait method names and signatures keyed by owner type name.
    pub type_methods: BTreeMap<String, Vec<(String, String)>>,
    user_fn_count: Option<usize>,
}

pub(crate) use relocate::PrevIndexSnapshot;

impl std::ops::Deref for FileIndex {
    type Target = NavigationRows;

    fn deref(&self) -> &Self::Target {
        self.navigation.all()
    }
}

impl FileIndex {
    /// Recover a single file's outline without indexing bodies or constructing
    /// a second, file-local semantic database for a package-checked buffer.
    pub fn buffer_symbols(outline: &slime_pkg::BufferOutline<'_>) -> Vec<DocumentSymbol> {
        fn relocate(symbol: &mut DocumentSymbol, outline: &slime_pkg::BufferOutline<'_>) {
            symbol.span = outline.relocate(symbol.span);
            symbol.selection_span = outline.relocate(symbol.selection_span);
            for child in &mut symbol.children {
                relocate(child, outline);
            }
        }
        let mut index = Self::default();
        index.collect_document_symbols(outline.declarations, &HashSet::new());
        index.symbols.retain(|symbol| symbol.span.file == outline.file);
        for symbol in &mut index.symbols {
            relocate(symbol, outline);
        }
        index.symbols.sort_by(cmp_symbol);
        index.symbols
    }

    /// Builds a [`FileIndex`] from a lowered [`HirModule`] and its [`CheckResult`].
    pub fn build(hir: &HirModule, check: &CheckResult) -> Self {
        Self::refresh(hir, check, "", None, &BTreeSet::new(), None, None, false).0
    }

    pub(crate) fn can_shift_spans_from(&self, file: FileId, old_end: u32, byte_delta: i64) -> bool {
        if byte_delta == 0 {
            return true;
        }
        fn check_sym(sym: &DocumentSymbol, file: FileId, old_end: u32, delta: i64) -> bool {
            let ok = |sp: Span| {
                sp == Span::DUMMY
                    || sp.file != file
                    || sp.start < old_end
                    || (i64::from(sp.start) + delta >= 0
                        && i64::from(sp.end) + delta <= i64::from(u32::MAX))
            };
            ok(sym.span)
                && ok(sym.selection_span)
                && sym.children.iter().all(|c| check_sym(c, file, old_end, delta))
        }
        self.symbols
            .iter()
            .all(|s| check_sym(s, file, old_end, byte_delta))
            && self.navigation.can_shift_spans_from(file, old_end, byte_delta)
    }

    pub(crate) fn shift_spans_from(&mut self, file: FileId, old_end: u32, byte_delta: i64) -> bool {
        if byte_delta == 0 {
            return true;
        }
        fn shift_sym(sym: &mut DocumentSymbol, file: FileId, old_end: u32, delta: i64) {
            let shift = |sp: &mut Span| {
                if *sp != Span::DUMMY && sp.file == file && sp.start >= old_end {
                    sp.start = (i64::from(sp.start) + delta) as u32;
                    sp.end = (i64::from(sp.end) + delta) as u32;
                }
            };
            shift(&mut sym.span);
            shift(&mut sym.selection_span);
            for child in &mut sym.children {
                shift_sym(child, file, old_end, delta);
            }
        }
        if !self.can_shift_spans_from(file, old_end, byte_delta) {
            return false;
        }
        if !self.navigation.shift_spans_from(file, old_end, byte_delta) {
            return false;
        }
        for sym in &mut self.symbols {
            shift_sym(sym, file, old_end, byte_delta);
        }
        true
    }

    /// Fast path for `same_bindings` edits on pure fn/test modules (no structs,
    /// enums, traits, impls, type aliases, or consts).
    /// Only removes `excluded_old_spans`, shifts suffix entries past `old_range.end`,
    /// and re-indexes `reindex_ids` and `reindex_tests` (never scanning unchanged
    /// functions or tests).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refresh_same_bindings(
        hir: &HirModule,
        check: &CheckResult,
        mut previous: Self,
        old_range: std::ops::Range<u32>,
        byte_delta: i64,
        local_delta: i64,
        excluded_old_spans: &[Span],
        removed_fn_keys: &[String],
        preserved: &[(Span, Span)],
        reindex_ids: &[DefId],
        reindex_test_indices: &[usize],
        has_restored: bool,
    ) -> (Self, usize) {
        if !has_restored {
            return Self::finish_refresh(Self::default(), hir, check, &HashSet::new(), false);
        }
        let old_range_end = old_range.end;
        let Some(()) = relocate::restore_same_bindings(
            &mut previous,
            hir,
            old_range,
            byte_delta,
            local_delta,
            excluded_old_spans,
            preserved,
        ) else {
            return Self::finish_refresh(
                Self::default(),
                hir,
                check,
                &HashSet::new(),
                false,
            );
        };
        let kept_declarations = previous.navigation.declarations.len();
        Self::remove_edges_for_keys(&mut previous, removed_fn_keys);
        for &tidx in reindex_test_indices {
            if let Some(t) = hir.tests.get(tidx) {
                let key = format!("test:{}", t.name);
                Self::remove_single_edges(&mut previous, &key);
            }
        }
        let reindexed_fns = reindex_ids
            .iter()
            .filter(|id| hir.fns.get(id).is_some_and(|f| !hir.is_std_def(f.def_id)))
            .count();
        let reused_functions = previous
            .user_fn_count
            .unwrap_or_else(|| {
                hir.fns
                    .values()
                    .filter(|f| !hir.is_std_def(f.def_id))
                    .count()
            })
            .saturating_sub(reindexed_fns);

        let kept_symbols = previous.symbols.len();

        for &tidx in reindex_test_indices {
            if let Some(t) = hir.tests.get(tidx) {
                previous.tests.insert(format!("test:{}", t.name), t.name.clone());
                previous.symbols.push(DocumentSymbol {
                    name: t.name.clone(),
                    kind: SymbolKind::Test,
                    detail: None,
                    span: t.span,
                    selection_span: t.span,
                    children: Vec::new(),
                });
            }
        }
        for &did in reindex_ids {
            if let Some(f) = hir.fns.get(&did) {
                if !hir.is_std_def(did) && f.owner.is_none() && f.trait_id.is_none() {
                    previous.symbols.push(DocumentSymbol {
                        name: f.name.clone(),
                        kind: SymbolKind::Function,
                        detail: Some(format_fn_sig(hir, f)),
                        span: f.span,
                        selection_span: f.span,
                        children: Vec::new(),
                    });
                }
            }
        }

        let mut builder = IndexBuilder {
            rows: NavigationRows::default(),
            hir,
            check,
            idx: &mut previous,
            cur_def_key: None,
            restored: HashSet::new(),
            inserted_keys: Vec::new(),
            scope_stack: Vec::new(),
            enum_hint: None,
        };
        let mut updated_ids: Vec<DefId> = Vec::with_capacity(reindex_ids.len() + reindex_test_indices.len());
        for &did in reindex_ids {
            if let Some(f) = hir.fns.get(&did) {
                if !hir.is_std_def(did) {
                    updated_ids.push(did);
                    builder.visit_fn(f);
                }
            }
        }
        for &tidx in reindex_test_indices {
            if let Some(t) = hir.tests.get(tidx) {
                updated_ids.push(t.def_id);
                builder.visit_test(t);
            }
        }
        let inserted_keys = builder.inserted_keys;
        Self::insert_rev_edges_for(&mut previous, &inserted_keys);

        let _ = insert_sorted_tail(&mut previous.symbols, kept_symbols, cmp_symbol);
        if !previous.navigation.finish_incremental(
            hir,
            kept_declarations,
            &updated_ids,
            !preserved.is_empty(),
            byte_delta,
            old_range_end,
        ) {
            previous.navigation.finish(hir);
        }
        (previous, reused_functions)
    }

    /// Incremental index update for [`crate::patch::try_patch_single_file`]:
    /// removes only `excluded_old_spans`, shifts suffix spans, and re-indexes patched
    /// structs, enums, and functions without touching unchanged items.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refresh_patched(
        hir: &HirModule,
        check: &CheckResult,
        mut previous: Self,
        old_range: std::ops::Range<u32>,
        byte_delta: i64,
        excluded_old_spans: &[Span],
        removed_keys: &[String],
        changed_defs: &[DefId],
        reindex_fn_ids: &[DefId],
    ) -> (Self, usize) {
        let Some(()) = relocate::restore_same_bindings(
            &mut previous,
            hir,
            old_range,
            byte_delta,
            0,
            excluded_old_spans,
            &[],
        ) else {
            return Self::finish_refresh(
                Self::default(),
                hir,
                check,
                &HashSet::new(),
                false,
            );
        };
        Self::remove_edges_for_keys(&mut previous, removed_keys);
        let total_fns = hir
            .fns
            .values()
            .filter(|f| !hir.is_std_def(f.def_id))
            .count();
        previous.user_fn_count = Some(total_fns);
        let reindexed_fns = reindex_fn_ids
            .iter()
            .filter(|id| hir.fns.get(id).is_some_and(|f| !hir.is_std_def(f.def_id)))
            .count();
        let reused_functions = total_fns.saturating_sub(reindexed_fns);

        let kept_symbols = previous.symbols.len();

        for &did in changed_defs {
            if let Some(s) = hir.structs.get(&did) {
                previous.struct_fields.insert(
                    s.name.clone(),
                    s.fields
                        .iter()
                        .map(|f| (f.name.clone(), format_hir_type(hir, &f.ty)))
                        .collect(),
                );
                let children = s
                    .fields
                    .iter()
                    .map(|f| DocumentSymbol {
                        name: f.name.clone(),
                        kind: SymbolKind::Field,
                        detail: Some(format_hir_type(hir, &f.ty)),
                        span: f.span,
                        selection_span: f.span,
                        children: Vec::new(),
                    })
                    .collect();
                previous.symbols.push(DocumentSymbol {
                    name: s.name.clone(),
                    kind: SymbolKind::Struct,
                    detail: None,
                    span: s.span,
                    selection_span: s.span,
                    children,
                });
            } else if let Some(e) = hir.enums.get(&did) {
                let children = e
                    .variants
                    .iter()
                    .map(|v| DocumentSymbol {
                        name: v.name.clone(),
                        kind: SymbolKind::Variant,
                        detail: None,
                        span: v.span,
                        selection_span: v.span,
                        children: Vec::new(),
                    })
                    .collect();
                previous.symbols.push(DocumentSymbol {
                    name: e.name.clone(),
                    kind: SymbolKind::Enum,
                    detail: None,
                    span: e.span,
                    selection_span: e.span,
                    children,
                });
            } else if let Some(f) = hir.fns.get(&did) {
                if !hir.is_std_def(did) && f.owner.is_none() && f.trait_id.is_none() {
                    previous.symbols.push(DocumentSymbol {
                        name: f.name.clone(),
                        kind: SymbolKind::Function,
                        detail: Some(format_fn_sig(hir, f)),
                        span: f.span,
                        selection_span: f.span,
                        children: Vec::new(),
                    });
                }
            }
        }

        let mut builder = IndexBuilder {
            rows: NavigationRows::default(),
            hir,
            check,
            idx: &mut previous,
            cur_def_key: None,
            restored: HashSet::new(),
            inserted_keys: Vec::new(),
            scope_stack: Vec::new(),
            enum_hint: None,
        };
        for &did in changed_defs {
            if let Some(s) = hir.structs.get(&did) {
                builder.visit_struct(s);
            } else if let Some(e) = hir.enums.get(&did) {
                builder.visit_enum(e);
            }
        }
        for &did in reindex_fn_ids {
            if let Some(f) = hir.fns.get(&did) {
                if !hir.is_std_def(did) {
                    builder.visit_fn(f);
                }
            }
        }
        let inserted_keys = builder.inserted_keys;
        Self::insert_rev_edges_for(&mut previous, &inserted_keys);

        let _ = insert_sorted_tail(&mut previous.symbols, kept_symbols, cmp_symbol);
        previous.navigation.finish(hir);
        (previous, reused_functions)
    }

    fn remove_single_edges(idx: &mut Self, from: &str) {
        if let Some(tos) = idx.deps.remove(from) {
            for to in tos {
                if let Some(set) = idx.rev_deps.get_mut(&to) {
                    set.remove(from);
                    if set.is_empty() {
                        idx.rev_deps.remove(&to);
                    }
                }
            }
        }
        if let Some(tos) = idx.proj_deps.remove(from) {
            for to in tos {
                if let Some(set) = idx.rev_proj_deps.get_mut(&to) {
                    set.remove(from);
                    if set.is_empty() {
                        idx.rev_proj_deps.remove(&to);
                    }
                }
            }
        }
    }

    fn remove_edges_for_keys(idx: &mut Self, keys: &[String]) {
        for key in keys {
            Self::remove_single_edges(idx, key);
        }
    }

    fn insert_rev_edges_for(idx: &mut Self, inserted_keys: &[String]) {
        for from in inserted_keys {
            if let Some(tos) = idx.deps.get(from) {
                for to in tos {
                    idx.rev_deps
                        .entry(to.clone())
                        .or_default()
                        .insert(from.clone());
                }
            }
            if let Some(tos) = idx.proj_deps.get(from) {
                for to in tos {
                    idx.rev_proj_deps
                        .entry(to.clone())
                        .or_default()
                        .insert(from.clone());
                }
            }
        }
    }

    /// Relocate cached navigation using a lightweight prior snapshot captured
    /// before `slime_hir::relower_module` moved and updated the HIR in place.
    pub(crate) fn refresh_from_snapshot(
        hir: &HirModule,
        check: &CheckResult,
        text: &str,
        previous: (Self, &PrevIndexSnapshot, &str),
        reused: &BTreeSet<String>,
        reused_ids: Option<&BTreeSet<DefId>>,
    ) -> (Self, usize) {
        let mut idx = Self::default();
        let mut restored = HashSet::new();
        let mut order_preserved = false;
        if !reused.is_empty() {
            let (mut previous, snap, old_text) = previous;
            let outcome = relocate::restore_from_snapshot(
                &mut previous,
                snap,
                old_text,
                hir,
                text,
                reused,
                reused_ids,
            );
            restored = outcome.kept;
            order_preserved = outcome.order_preserved;
            if !restored.is_empty() {
                idx.symbols = previous.symbols;
                idx.navigation = previous.navigation;
                idx.deps = previous.deps;
                idx.rev_deps = previous.rev_deps;
                idx.proj_deps = previous.proj_deps;
                idx.rev_proj_deps = previous.rev_proj_deps;
                Self::remove_edges_for_keys(&mut idx, &outcome.removed_fn_keys);
                Self::remove_edges_for_keys(&mut idx, &snap.non_fn_keys);
            }
        }
        Self::finish_refresh(idx, hir, check, &restored, order_preserved)
    }

    /// Relocate cached source ranges for unchanged functions, retaining
    /// dependency edges independently of source trivia.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refresh(
        hir: &HirModule,
        check: &CheckResult,
        text: &str,
        previous: Option<(Self, &HirModule, &str)>,
        reused: &BTreeSet<String>,
        reused_ids: Option<&BTreeSet<DefId>>,
        precomputed_remap: Option<&HashMap<DefId, DefId>>,
        identity_bindings: bool,
    ) -> (Self, usize) {
        let mut idx = Self::default();
        let mut restored = HashSet::new();
        let mut order_preserved = false;
        if let Some((mut previous, old, old_text)) = previous.filter(|_| !reused.is_empty()) {
            let outcome = relocate::restore(
                &mut previous,
                old,
                old_text,
                hir,
                text,
                reused,
                reused_ids,
                precomputed_remap,
                identity_bindings,
            );
            restored = outcome.kept;
            order_preserved = outcome.order_preserved;
            if !restored.is_empty() {
                idx.symbols = previous.symbols;
                idx.navigation = previous.navigation;
                idx.deps = previous.deps;
                idx.rev_deps = previous.rev_deps;
                idx.proj_deps = previous.proj_deps;
                idx.rev_proj_deps = previous.rev_proj_deps;
                Self::remove_edges_for_keys(&mut idx, &outcome.removed_fn_keys);
                for s in old.structs.values() {
                    Self::remove_single_edges(&mut idx, &format!("struct:{}", s.name));
                }
                for e in old.enums.values() {
                    Self::remove_single_edges(&mut idx, &format!("enum:{}", e.name));
                }
                for t in old.traits.values() {
                    Self::remove_single_edges(&mut idx, &format!("trait:{}", t.name));
                }
                for ta in old.type_aliases.values() {
                    Self::remove_single_edges(&mut idx, &format!("type:{}", ta.name));
                }
                for c in old.consts.values() {
                    Self::remove_single_edges(&mut idx, &format!("const:{}", c.name));
                }
                for t in &old.tests {
                    Self::remove_single_edges(&mut idx, &format!("test:{}", t.name));
                }
            }
        }
        Self::finish_refresh(idx, hir, check, &restored, order_preserved)
    }

    fn finish_refresh(
        mut idx: Self,
        hir: &HirModule,
        check: &CheckResult,
        restored: &HashSet<DefId>,
        order_preserved: bool,
    ) -> (Self, usize) {
        let reused_functions = restored.len();
        let kept_symbols = idx.symbols.len();
        idx.collect_struct_and_method_tables(hir, check);
        idx.collect_document_symbols(hir, restored);

        let incremental_deps = !restored.is_empty();
        let mut builder = IndexBuilder {
            rows: NavigationRows::default(),
            hir,
            check,
            idx: &mut idx,
            cur_def_key: None,
            restored: restored.clone(),
            inserted_keys: Vec::new(),
            scope_stack: Vec::new(),
            enum_hint: None,
        };
        builder.visit_all();
        let inserted_keys = builder.inserted_keys;

        if incremental_deps {
            Self::insert_rev_edges_for(&mut idx, &inserted_keys);
        } else {
            for (from, tos) in &idx.deps {
                for to in tos {
                    idx.rev_deps
                        .entry(to.clone())
                        .or_default()
                        .insert(from.clone());
                }
            }
            for (from, tos) in &idx.proj_deps {
                for to in tos {
                    idx.rev_proj_deps
                        .entry(to.clone())
                        .or_default()
                        .insert(from.clone());
                }
            }
        }

        if order_preserved && kept_symbols > 0 {
            let _ = insert_sorted_tail(&mut idx.symbols, kept_symbols, cmp_symbol);
        } else {
            idx.symbols.sort_by(cmp_symbol);
        }
        idx.user_fn_count = Some(
            hir.fns
                .values()
                .filter(|f| !hir.is_std_def(f.def_id))
                .count(),
        );
        idx.navigation.finish(hir);
        (idx, reused_functions)
    }
}

impl NavigationRows {
    /// Returns the tightest hover entry enclosing `offset` in O(log N + depth).
    pub fn hover_at(&self, offset: u32) -> Option<&HoverInfo> {
        let upper = self.hovers.partition_point(|h| h.span.start <= offset);
        let mut best: Option<&HoverInfo> = None;
        for i in (0..upper).rev() {
            if self.hover_max_end.get(i).copied().unwrap_or(0) <= offset {
                break;
            }
            let h = &self.hovers[i];
            if span_contains(h.span, offset) {
                let better = match best {
                    None => true,
                    Some(cur) => (h.span.len(), h.span.start) < (cur.span.len(), cur.span.start),
                };
                if better {
                    best = Some(h);
                }
            }
        }
        best
    }

    fn occurrence_at(&self, offset: u32) -> Option<&SymbolOccurrence> {
        let upper = self.occurrences.partition_point(|o| o.span.start <= offset);
        let mut best: Option<&SymbolOccurrence> = None;
        for i in (0..upper).rev() {
            if self.occ_max_end.get(i).copied().unwrap_or(0) <= offset {
                break;
            }
            let o = &self.occurrences[i];
            if span_contains(o.span, offset) {
                let better = match best {
                    None => true,
                    Some(cur) => {
                        (o.span.len(), o.span.start, !o.is_def)
                            < (cur.span.len(), cur.span.start, !cur.is_def)
                    }
                };
                if better {
                    best = Some(o);
                }
            }
        }
        best
    }

}

impl FileIndex {
    /// Return the tightest hover without projecting unrelated declarations.
    pub fn hover_at(&self, offset: u32) -> Option<&HoverInfo> {
        self.navigation.at(offset)
            .filter_map(|rows| rows.hover_at(offset))
            .min_by_key(|h| (h.span.len(), h.span.start))
    }

    fn occurrence_at(&self, offset: u32) -> Option<&SymbolOccurrence> {
        self.navigation.at(offset)
            .filter_map(|rows| rows.occurrence_at(offset))
            .min_by_key(|o| (o.span.len(), o.span.start, !o.is_def))
    }

    /// Returns the declaration [`Location`] of the symbol under `offset`.
    pub fn definition_at(&self, offset: u32) -> Option<Location> {
        let occ = self.occurrence_at(offset)?;
        Some(Location {
            file: occ.target_span.file,
            span: occ.target_span,
        })
    }

    /// Returns all reference and definition locations for the symbol under `offset`.
    pub fn references_at(&self, offset: u32) -> Vec<Location> {
        let Some(occ) = self.occurrence_at(offset) else {
            return Vec::new();
        };
        if occ.target_local.is_none() && occ.key.is_empty() {
            return Vec::new();
        }
        if let Some(local) = occ.target_local {
            return self
                .navigation
                .at(offset)
                .flat_map(|rows| rows.occurrences.iter())
                .filter(|o| o.target_local == Some(local))
                .map(|o| Location {
                    file: o.span.file,
                    span: o.span,
                })
                .collect();
        }
        self.navigation.find_by_key(&occ.key)
    }

    /// Looks up the innermost occurrence at `offset` via the interval index (avoids `all()`).
    pub(crate) fn occurrence_at_fast(&self, offset: u32) -> Option<&SymbolOccurrence> {
        self.occurrence_at(offset)
    }

    /// Returns all locations referencing a given [`DefId`] inside this file.
    pub fn references_of_def(&self, def_id: DefId) -> Vec<Location> {
        self.occurrences
            .iter()
            .filter(|o| o.target_def == Some(def_id))
            .map(|o| Location {
                file: o.span.file,
                span: o.span,
            })
            .collect()
    }

    /// Computes context-aware completions at `offset` given the file source text.
    pub fn completions_at(&self, source: &str, offset: u32) -> Vec<CompletionItem> {
        let mut collector = CompletionCollector::new(None, None);
        let _ = self.collect_completions_at(source, offset, &mut collector);
        collector.finish()
    }

    /// Populates `collector` with context-aware completions at `offset`.
    /// Returns `true` when `collector` reached its early-stop bound.
    pub(crate) fn collect_completions_at<'a>(
        &'a self,
        source: &str,
        offset: u32,
        collector: &mut CompletionCollector<'a>,
    ) -> bool {
        let mut off = (offset as usize).min(source.len());
        while off > 0 && !source.is_char_boundary(off) {
            off -= 1;
        }
        let prefix = &source[..off];
        let trimmed = prefix.trim_end_matches([' ', '\t']);

        // Member completion after `.` (fields, methods, or built-in type helpers).
        if let Some(before_dot) = trimmed.strip_suffix('.') {
            let ident_start = before_dot
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map(|i| i + 1)
                .unwrap_or(0);
            let recv_name = &before_dot[ident_start..];
            if !recv_name.is_empty() {
                let mut items = Vec::new();
                if let Some(h) = self.hover_at(ident_start as u32) {
                    self.push_member_completions(&h.type_str, &mut items);
                }
                if items.is_empty() {
                    self.push_member_completions(recv_name, &mut items);
                }
                if !items.is_empty() {
                    let mut member_items = dedup_completions(items);
                    if let Some(lim) = collector.limit {
                        if member_items.len() > lim {
                            if let Some(pre) = collector.prefix {
                                member_items.retain(|it| label_starts_with_ci(&it.label, pre));
                            }
                            member_items.truncate(lim);
                        }
                    }
                    collector.items = member_items;
                    return true;
                }
            }
        }

        // In-scope locals & parameters (innermost scopes first).
        for (scope_span, locals) in self
            .navigation
            .at(offset)
            .flat_map(|rows| rows.scopes.iter().rev())
        {
            if span_contains(*scope_span, offset) {
                for (name, ty) in locals {
                    if collector.push(name, CompletionKind::Variable, || Some(ty.clone())) {
                        return true;
                    }
                }
            }
        }

        // Top-level symbols.
        for sym in &self.symbols {
            let kind = match sym.kind {
                SymbolKind::Function | SymbolKind::Method => CompletionKind::Function,
                SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Trait
                | SymbolKind::TypeAlias => CompletionKind::Type,
                SymbolKind::Constant => CompletionKind::Constant,
                SymbolKind::Capability | SymbolKind::Module => CompletionKind::Module,
                SymbolKind::Field => CompletionKind::Field,
                SymbolKind::Variant => CompletionKind::Variant,
                SymbolKind::Variable => CompletionKind::Variable,
                SymbolKind::Test => continue,
            };
            if collector.push(&sym.name, kind, || sym.detail.clone()) {
                return true;
            }
        }

        // Keywords.
        for kw in SLIME_KEYWORDS {
            if collector.push(kw, CompletionKind::Keyword, || None) {
                return true;
            }
        }

        // Key built-in types & prelude functions.
        for (name, detail) in [
            ("i32", "primitive"),
            ("u32", "primitive"),
            ("f32", "primitive"),
            ("f64", "primitive"),
            ("bool", "primitive"),
            ("usize", "primitive"),
            ("vec2", "2x f32 vector"),
            ("vec3", "3x f32 vector"),
            ("vec4", "4x f32 vector"),
            ("mat4", "4x4 f32 matrix"),
            ("Option", "Option<T>"),
            ("Result", "Result<T, E>"),
            ("table", "SoA table<T>"),
            ("Id", "generational Id<T>"),
            ("Tape", "Tape<I>"),
            ("Run", "Run<W, I>"),
            ("Gpu", "capability"),
            ("Clock", "capability"),
            ("Input", "capability"),
            ("Audio", "capability"),
            ("min", "fn(a, b)"),
            ("max", "fn(a, b)"),
            ("clamp", "fn(x, lo, hi)"),
            ("simulate", "fn(init, tape, ticks:, params:)"),
        ] {
            if collector.push(name, CompletionKind::Type, || Some(detail.to_string())) {
                return true;
            }
        }

        false
    }

    /// Computes all transitive tests affected by changes to `changed_keys`.
    pub fn affected_tests_for(&self, changed_keys: &BTreeSet<String>) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        for k in changed_keys {
            if visited.insert(k.clone()) {
                queue.push_back(k.clone());
            }
        }
        let mut out = BTreeSet::new();
        while let Some(cur) = queue.pop_front() {
            if let Some(tname) = self.tests.get(&cur) {
                out.insert(tname.clone());
            }
            if let Some(callers) = self.rev_deps.get(&cur) {
                for c in callers {
                    if visited.insert(c.clone()) {
                        queue.push_back(c.clone());
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// Computes direct callers of `keys` (for signature-change invalidation reporting).
    pub fn direct_callers_of(&self, keys: &BTreeSet<String>) -> BTreeSet<String> {
        let mut callers = BTreeSet::new();
        for k in keys {
            if let Some(rev) = self.rev_deps.get(k) {
                for r in rev {
                    if !keys.contains(r) {
                        callers.insert(r.clone());
                    }
                }
            }
        }
        callers
    }

    fn push_member_completions(&self, type_str: &str, out: &mut Vec<CompletionItem>) {
        let base = type_str
            .split('<')
            .next()
            .unwrap_or(type_str)
            .trim();
        if let Some(fields) = self.struct_fields.get(base) {
            for (name, ty) in fields {
                out.push(CompletionItem {
                    label: name.clone(),
                    kind: CompletionKind::Field,
                    detail: Some(ty.clone()),
                });
            }
        }
        if let Some(methods) = self.type_methods.get(base) {
            for (name, sig) in methods {
                out.push(CompletionItem {
                    label: name.clone(),
                    kind: CompletionKind::Method,
                    detail: Some(sig.clone()),
                });
            }
        }
        match base {
            "table" => {
                for (m, d) in [
                    ("len", "fn(self) -> usize"),
                    ("insert", "fn(mut self, take value: T) -> Id<T>"),
                    ("try_insert", "fn(mut self, take value: T) -> Result<Id<T>, CapacityError>"),
                    ("get", "fn(self, id: Id<T>) -> Option<T>"),
                    ("remove", "fn(mut self, id: Id<T>) -> Option<T>"),
                    ("swap_remove", "fn(mut self, id: Id<T>) -> Option<T>"),
                    ("retain_mut", "fn(mut self, f: fn(mut T) -> bool)"),
                    ("pair_mut", "fn(mut self, a: Id<T>, b: Id<T>, f: fn(mut T, mut T) -> R) -> Option<R>"),
                    ("for_each_pair_mut", "fn(mut self, f: fn(mut T, mut T))"),
                    ("stats", "fn(self) -> TableStats"),
                ] {
                    out.push(CompletionItem {
                        label: m.to_string(),
                        kind: CompletionKind::Method,
                        detail: Some(d.to_string()),
                    });
                }
            }
            "vec2" | "vec3" | "vec4" | "vec2f" | "vec3f" | "vec4f" => {
                for f in ["x", "y", "z", "w", "xy", "xyz", "rgb"] {
                    out.push(CompletionItem {
                        label: f.to_string(),
                        kind: CompletionKind::Field,
                        detail: Some("component/swizzle".to_string()),
                    });
                }
                for (m, d) in [
                    ("len", "fn(self) -> f32"),
                    ("len_sq", "fn(self) -> f32"),
                    ("normalize", "fn(self) -> Self"),
                ] {
                    out.push(CompletionItem {
                        label: m.to_string(),
                        kind: CompletionKind::Method,
                        detail: Some(d.to_string()),
                    });
                }
            }
            "Option" => {
                for m in ["expect", "unwrap_or", "is_some", "is_none", "map"] {
                    out.push(CompletionItem {
                        label: m.to_string(),
                        kind: CompletionKind::Method,
                        detail: None,
                    });
                }
            }
            "Run" => {
                for m in ["at", "branch", "diff", "first", "contains", "final_state", "minimize"] {
                    out.push(CompletionItem {
                        label: m.to_string(),
                        kind: CompletionKind::Method,
                        detail: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn collect_struct_and_method_tables(&mut self, hir: &HirModule, _check: &CheckResult) {
        for s in hir.structs.values() {
            if hir.is_std_def(s.def_id) {
                continue;
            }
            let fields: Vec<(String, String)> = s
                .fields
                .iter()
                .map(|f| (f.name.clone(), format_hir_type(hir, &f.ty)))
                .collect();
            self.struct_fields.insert(s.name.clone(), fields);
        }
        for f in hir.fns.values() {
            if hir.is_std_def(f.def_id) {
                continue;
            }
            if let Some(owner) = f.owner {
                if let Some(owner_info) = hir.def(owner) {
                    let sig = format_fn_sig(hir, f);
                    self.type_methods
                        .entry(owner_info.name.clone())
                        .or_default()
                        .push((f.name.clone(), sig));
                }
            }
        }
        for methods in self.type_methods.values_mut() {
            methods.sort();
            methods.dedup();
        }
    }

    fn collect_document_symbols(&mut self, hir: &HirModule, restored: &HashSet<DefId>) {
        for s in hir.structs.values() {
            if hir.is_std_def(s.def_id) {
                continue;
            }
            let children = s
                .fields
                .iter()
                .map(|f| DocumentSymbol {
                    name: f.name.clone(),
                    kind: SymbolKind::Field,
                    detail: Some(format_hir_type(hir, &f.ty)),
                    span: f.span,
                    selection_span: f.span,
                    children: Vec::new(),
                })
                .collect();
            self.symbols.push(DocumentSymbol {
                name: s.name.clone(),
                kind: SymbolKind::Struct,
                detail: attrs_detail(&s.attrs),
                span: s.span,
                selection_span: s.span,
                children,
            });
        }
        for e in hir.enums.values() {
            if hir.is_std_def(e.def_id) {
                continue;
            }
            let children = e
                .variants
                .iter()
                .map(|v| DocumentSymbol {
                    name: v.name.clone(),
                    kind: SymbolKind::Variant,
                    detail: None,
                    span: v.span,
                    selection_span: v.span,
                    children: Vec::new(),
                })
                .collect();
            self.symbols.push(DocumentSymbol {
                name: e.name.clone(),
                kind: SymbolKind::Enum,
                detail: attrs_detail(&e.attrs),
                span: e.span,
                selection_span: e.span,
                children,
            });
        }
        for f in hir.fns.values() {
            if f.owner.is_some()
                || f.trait_id.is_some()
                || restored.contains(&f.def_id)
                || hir.is_std_def(f.def_id)
            {
                continue;
            }
            self.symbols.push(DocumentSymbol {
                name: f.name.clone(),
                kind: SymbolKind::Function,
                detail: Some(format_fn_sig(hir, f)),
                span: f.span,
                selection_span: f.span,
                children: Vec::new(),
            });
        }
        for t in hir.traits.values() {
            if hir.is_std_def(t.def_id) {
                continue;
            }
            let children = t
                .methods
                .iter()
                .filter_map(|mid| hir.fns.get(mid))
                .map(|m| DocumentSymbol {
                    name: m.name.clone(),
                    kind: SymbolKind::Method,
                    detail: Some(format_fn_sig(hir, m)),
                    span: m.span,
                    selection_span: m.span,
                    children: Vec::new(),
                })
                .collect();
            self.symbols.push(DocumentSymbol {
                name: t.name.clone(),
                kind: SymbolKind::Trait,
                detail: None,
                span: t.span,
                selection_span: t.span,
                children,
            });
        }
        for c in hir.consts.values() {
            if hir.is_std_def(c.def_id) {
                continue;
            }
            self.symbols.push(DocumentSymbol {
                name: c.name.clone(),
                kind: SymbolKind::Constant,
                detail: Some(format_hir_type(hir, &c.ty)),
                span: c.span,
                selection_span: c.span,
                children: Vec::new(),
            });
        }
        for ta in hir.type_aliases.values() {
            if hir.is_std_def(ta.def_id) {
                continue;
            }
            self.symbols.push(DocumentSymbol {
                name: ta.name.clone(),
                kind: SymbolKind::TypeAlias,
                detail: ta.target.as_ref().map(|t| format_hir_type(hir, t)),
                span: ta.span,
                selection_span: ta.span,
                children: Vec::new(),
            });
        }
        self.tests.clear();
        for t in &hir.tests {
            let key = format!("test:{}", t.name);
            self.tests.insert(key, t.name.clone());
            self.symbols.push(DocumentSymbol {
                name: t.name.clone(),
                kind: SymbolKind::Test,
                detail: None,
                span: t.span,
                selection_span: t.span,
                children: Vec::new(),
            });
        }
        for cap in hir.capabilities.values() {
            if hir.is_std_def(cap.def_id) {
                continue;
            }
            self.symbols.push(DocumentSymbol {
                name: cap.name.clone(),
                kind: SymbolKind::Capability,
                detail: None,
                span: cap.span,
                selection_span: cap.span,
                children: Vec::new(),
            });
        }
    }
}

struct IndexBuilder<'a> {
    rows: NavigationRows,
    hir: &'a HirModule,
    check: &'a CheckResult,
    idx: &'a mut FileIndex,
    cur_def_key: Option<String>,
    restored: HashSet<DefId>,
    inserted_keys: Vec<String>,
    scope_stack: Vec<Vec<(String, String)>>,
    enum_hint: Option<&'a HirEnum>,
}

impl<'a> IndexBuilder<'a> {
    fn set_def_key(&mut self, key: String) {
        self.inserted_keys.push(key.clone());
        self.cur_def_key = Some(key);
    }

    fn record_proj_dep(&mut self, proj_key: String) {
        if let Some(cur) = self.cur_def_key.as_ref() {
            if cur != &proj_key {
                self.idx
                    .proj_deps
                    .entry(cur.clone())
                    .or_default()
                    .insert(proj_key);
            }
        }
    }

    fn visit_fn(&mut self, f: &'a HirFn) {
        if self.hir.is_std_def(f.def_id) {
            return;
        }
        let key = fn_key(self.hir, f);
        self.set_def_key(key.clone());
        self.rows.occurrences.push(SymbolOccurrence {
            span: f.span,
            key,
            target_def: Some(f.def_id),
            target_local: None,
            target_span: f.span,
            is_def: true,
        });
        let sig = format_fn_sig(self.hir, f);
        let attrs = format_attr_tags(&f.attrs);
        self.push_hover(f.span, f.name.clone(), sig, attrs, f.needs.clone());

        self.scope_stack.push(Vec::new());
        for p in &f.params {
            if let Some(t) = &p.ty {
                self.visit_type(t);
            }
            let pty = p
                .ty
                .as_ref()
                .map(|t| format_hir_type(self.hir, t))
                .unwrap_or_else(|| "Self".to_string());
            self.push_local(p.local, &p.name, pty.clone(), p.span);
            self.push_hover(
                p.span,
                p.name.clone(),
                pty,
                format_attr_tags(&p.attrs),
                Vec::new(),
            );
            if let Some(r) = &p.refinement {
                self.visit_expr(r);
            }
            if let Some(d) = &p.default {
                self.visit_expr(d);
            }
        }
        if let Some(rt) = &f.ret {
            self.visit_type(rt);
        }
        if let Some(body) = &f.body {
            self.visit_block(body);
            self.snapshot_scope(body.span);
        }
        self.scope_stack.pop();
        self.idx.navigation.push(f.def_id, f.span, Some(f.local_ids.clone()), std::mem::take(&mut self.rows));
    }

    fn visit_test(&mut self, t: &'a slime_hir::HirTest) {
        self.set_def_key(format!("test:{}", t.name));
        self.scope_stack.push(Vec::new());
        for p in &t.params {
            self.visit_type(&p.ty);
            let pty = format_hir_type(self.hir, &p.ty);
            self.push_local(p.local, &p.name, pty, p.span);
        }
        self.visit_block(&t.body);
        self.snapshot_scope(t.body.span);
        self.scope_stack.pop();
        self.idx.navigation.push(t.def_id, t.span, None, std::mem::take(&mut self.rows));
    }

    fn visit_struct(&mut self, s: &'a slime_hir::HirStruct) {
        if self.hir.is_std_def(s.def_id) {
            return;
        }
        let key = format!("struct:{}", s.name);
        self.set_def_key(key.clone());
        self.rows.occurrences.push(SymbolOccurrence {
            span: s.span,
            key: key.clone(),
            target_def: Some(s.def_id),
            target_local: None,
            target_span: s.span,
            is_def: true,
        });
        let attrs = format_attr_tags(&s.attrs);
        let field_lines: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, format_hir_type(self.hir, &f.ty)))
            .collect();
        self.push_hover(
            s.span,
            format!("struct {}", s.name),
            format!("struct {} {{ {} }}", s.name, field_lines.join(", ")),
            attrs,
            Vec::new(),
        );
        for f in &s.fields {
            self.visit_type(&f.ty);
            if let Some(r) = &f.refinement {
                self.visit_expr(r);
            }
            if let Some(d) = &f.default {
                self.visit_expr(d);
            }
        }
        self.idx.navigation.push(s.def_id, s.span, None, std::mem::take(&mut self.rows));
    }

    fn visit_enum(&mut self, e: &'a HirEnum) {
        if self.hir.is_std_def(e.def_id) {
            return;
        }
        let key = format!("enum:{}", e.name);
        self.set_def_key(key.clone());
        self.rows.occurrences.push(SymbolOccurrence {
            span: e.span,
            key,
            target_def: Some(e.def_id),
            target_local: None,
            target_span: e.span,
            is_def: true,
        });
        let attrs = format_attr_tags(&e.attrs);
        self.push_hover(
            e.span,
            format!("enum {}", e.name),
            format!("enum {}", e.name),
            attrs,
            Vec::new(),
        );
        for v in &e.variants {
            match &v.kind {
                HirVariantKind::Unit => {}
                HirVariantKind::Tuple(tys) => {
                    for t in tys {
                        self.visit_type(t);
                    }
                }
                HirVariantKind::Struct(fields) => {
                    for f in fields {
                        self.visit_type(&f.ty);
                    }
                }
            }
        }
        self.idx.navigation.push(e.def_id, e.span, None, std::mem::take(&mut self.rows));
    }

    fn visit_all(&mut self) {
        for s in self.hir.structs.values() {
            if !self.hir.is_std_def(s.def_id) {
                self.visit_struct(s);
            }
        }

        for e in self.hir.enums.values() {
            if !self.hir.is_std_def(e.def_id) {
                self.visit_enum(e);
            }
        }

        for f in self.hir.fns.values() {
            if self.restored.contains(&f.def_id) || self.hir.is_std_def(f.def_id) {
                continue;
            }
            self.visit_fn(f);
        }

        for c in self.hir.consts.values() {
            if self.hir.is_std_def(c.def_id) {
                continue;
            }
            self.set_def_key(format!("const:{}", c.name));
            self.visit_type(&c.ty);
            if let Some(v) = &c.value {
                self.visit_expr(v);
            }
            self.idx.navigation.push(c.def_id, c.span, None, std::mem::take(&mut self.rows));
        }

        for t in &self.hir.tests {
            self.visit_test(t);
        }
    }

    fn visit_type(&mut self, ty: &HirType) {
        match &ty.kind {
            HirTypeKind::Named { res, name, args } => {
                self.record_res(ty.span, res, name);
                for a in args {
                    self.visit_type(a);
                }
            }
            HirTypeKind::Tuple(elems) => elems.iter().for_each(|e| self.visit_type(e)),
            HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => self.visit_type(elem),
            HirTypeKind::Fn { params, ret, .. } => {
                for (_, p) in params {
                    self.visit_type(p);
                }
                self.visit_type(ret);
            }
            HirTypeKind::Infer | HirTypeKind::Error => {}
        }
    }

    fn visit_block(&mut self, block: &HirBlock) {
        self.scope_stack.push(Vec::new());
        for s in &block.stmts {
            self.visit_stmt(s);
        }
        if let Some(tail) = &block.tail {
            self.visit_expr(tail);
        }
        self.snapshot_scope(block.span);
        self.scope_stack.pop();
    }

    fn visit_stmt(&mut self, stmt: &HirStmt) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern, ty, init, else_branch, ..
            } => {
                if let Some(t) = ty {
                    self.visit_type(t);
                }
                self.visit_expr(init);
                if let Some(fallback) = else_branch {
                    self.visit_block(fallback);
                }
                let init_ty = self
                    .ty_str(init.id)
                    .or_else(|| ty.as_ref().map(|t| format_hir_type(self.hir, t)))
                    .unwrap_or_else(|| "_".to_string());
                self.visit_pattern(pattern, Some(&init_ty));
            }
            HirStmtKind::Assign { target, value, .. } => {
                self.visit_expr(target);
                self.visit_expr(value);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => self.visit_expr(expr),
            HirStmtKind::WorkgroupVar { local, name, ty } => {
                self.visit_type(ty);
                let pty = format_hir_type(self.hir, ty);
                self.push_local(*local, name, pty, stmt.span);
            }
            HirStmtKind::Item => {}
        }
    }

    fn visit_expr(&mut self, expr: &HirExpr) {
        if let Some(ty_str) = self.ty_str(expr.id) {
            if matches!(
                expr.kind,
                HirExprKind::Path { .. }
                    | HirExprKind::Field { .. }
                    | HirExprKind::MethodCall { .. }
                    | HirExprKind::Call { .. }
            ) {
                let (label, attrs, needs) = self.hover_meta_for_expr(expr);
                self.push_hover(expr.span, label, ty_str, attrs, needs);
            }
        }

        match &expr.kind {
            HirExprKind::Path { segments, res } => {
                let name = segments.join(".");
                self.record_res(expr.span, res, &name);
            }
            HirExprKind::EnumShorthand { name, args } => {
                if let Some(ty) = self.check.expr_types.get(&expr.id) {
                    if let Some(e) = self.resolve_enum_ty(ty) {
                        self.record_proj_dep(format!("enum_meta:{}", e.name));
                        self.record_proj_dep(format!("variant:{}.{name}", e.name));
                    }
                }
                if let Some(args) = args {
                    self.visit_call_args(args);
                }
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                es.iter().for_each(|e| self.visit_expr(e));
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.visit_expr(value);
                self.visit_expr(count);
            }
            HirExprKind::MapLit(pairs) => {
                for (k, v) in pairs {
                    self.visit_expr(k);
                    self.visit_expr(v);
                }
            }
            HirExprKind::StructLit {
                res,
                name,
                fields,
                rest,
            } => {
                self.record_res(expr.span, res, name);
                if let Resolution::Def(def_id) = res {
                    if let Some(s) = self.hir.structs.get(def_id) {
                        self.record_proj_dep(format!("struct_meta:{}", s.name));
                        if rest.is_none() {
                            self.record_proj_dep(format!("struct_shape:{}", s.name));
                        }
                        for (fname, _, _) in fields {
                            self.record_proj_dep(format!("field:{}.{fname}", s.name));
                        }
                    }
                }
                for (_, fe, _) in fields {
                    self.visit_expr(fe);
                }
                if let Some(r) = rest {
                    self.visit_expr(r);
                }
            }
            HirExprKind::Unary { expr: inner, .. } | HirExprKind::Try(inner) => {
                self.visit_expr(inner);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.visit_expr(lhs);
                self.visit_expr(rhs);
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.visit_expr(s);
                }
                if let Some(e) = end {
                    self.visit_expr(e);
                }
            }
            HirExprKind::Field {
                base,
                field,
                field_span,
            } => {
                self.visit_expr(base);
                if let Some(base_ty) = self.check.expr_types.get(&base.id) {
                    if let Some(s) = self.resolve_struct_ty(base_ty) {
                        self.record_proj_dep(format!("struct_meta:{}", s.name));
                        self.record_proj_dep(format!("field:{}.{field}", s.name));
                    }
                }
                if let Some(t) = self.ty_str(expr.id) {
                    self.push_hover(*field_span, field.clone(), t, Vec::new(), Vec::new());
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                method_span,
                type_args,
                args,
            } => {
                self.visit_expr(base);
                type_args.iter().for_each(|t| self.visit_type(t));
                self.visit_call_args(args);
                if let Some(t) = self.check.expr_types.get(&base.id) {
                    self.record_method_ref(*method_span, t, method);
                }
            }
            HirExprKind::TypeApply { expr: inner, type_args } => {
                self.visit_expr(inner);
                type_args.iter().for_each(|t| self.visit_type(t));
            }
            HirExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                self.visit_expr(callee);
                type_args.iter().for_each(|t| self.visit_type(t));
                self.visit_call_args(args);
            }
            HirExprKind::Index { base, index } => {
                self.visit_expr(base);
                self.visit_expr(index);
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.visit_block(b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.visit_expr(cond);
                self.visit_block(then_branch);
                if let Some(el) = else_branch {
                    self.visit_expr(el);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.visit_expr(scrutinee);
                let enum_def = self
                    .check
                    .expr_types
                    .get(&scrutinee.id)
                    .and_then(|t| self.resolve_enum_ty(t));
                let has_catch_all = arms
                    .iter()
                    .any(|arm| arm.guard.is_none() && pattern_is_catch_all(&arm.pattern));
                if let Some(e) = enum_def {
                    self.record_proj_dep(format!("enum_meta:{}", e.name));
                    if !has_catch_all {
                        self.record_proj_dep(format!("enum_variants:{}", e.name));
                    }
                }
                let prev_hint = self.enum_hint;
                for arm in arms {
                    self.scope_stack.push(Vec::new());
                    self.enum_hint = enum_def;
                    self.visit_pattern(&arm.pattern, None);
                    self.enum_hint = prev_hint;
                    if let Some(g) = &arm.guard {
                        self.visit_expr(g);
                    }
                    self.visit_expr(&arm.body);
                    self.snapshot_scope(arm.span);
                    self.scope_stack.pop();
                }
                self.enum_hint = prev_hint;
            }
            HirExprKind::For {
                binders,
                iter,
                body,
                ..
            } => {
                self.visit_expr(iter);
                self.scope_stack.push(Vec::new());
                for (_, pat) in binders {
                    self.visit_pattern(pat, None);
                }
                self.visit_block(body);
                self.scope_stack.pop();
            }
            HirExprKind::While { cond, body, .. } => {
                self.visit_expr(cond);
                self.visit_block(body);
            }
            HirExprKind::Break { value: v, .. } | HirExprKind::Return(v) => {
                if let Some(x) = v {
                    self.visit_expr(x);
                }
            }
            HirExprKind::Yield(v) => self.visit_expr(v),
            HirExprKind::Assert { cond, message } => {
                self.visit_expr(cond);
                if let Some(m) = message {
                    self.visit_expr(m);
                }
            }
            HirExprKind::Closure { params, ret, body } => {
                self.scope_stack.push(Vec::new());
                for (_, pat, ty) in params {
                    if let Some(t) = ty {
                        self.visit_type(t);
                    }
                    let ty_hint = ty.as_ref().map(|t| format_hir_type(self.hir, t));
                    self.visit_pattern(pat, ty_hint.as_deref());
                }
                if let Some(r) = ret {
                    self.visit_type(r);
                }
                self.visit_expr(body);
                self.snapshot_scope(body.span);
                self.scope_stack.pop();
            }
            HirExprKind::Provide { providers, body } => {
                providers.iter().for_each(|p| self.visit_expr(p));
                self.visit_block(body);
            }
            HirExprKind::FieldProject { base, .. } => self.visit_expr(base),
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.visit_expr(inner);
                    }
                }
            }
            HirExprKind::When {
                then_branch,
                else_branch,
                ..
            } => {
                self.visit_block(then_branch);
                if let Some(other) = else_branch {
                    self.visit_expr(other);
                }
            }
            HirExprKind::ComptimeFor {
                target,
                kind,
                body,
                ..
            } => {
                self.visit_type(target);
                if let slime_hir::HirTypeKind::Named {
                    res: Resolution::Def(did),
                    ..
                } = &target.kind
                {
                    match kind {
                        slime_syntax::ast::ReflectKind::Fields => {
                            if let Some(s) = self.hir.structs.get(did) {
                                self.record_proj_dep(format!("struct_shape:{}", s.name));
                            }
                        }
                        slime_syntax::ast::ReflectKind::Variants => {
                            if let Some(e) = self.hir.enums.get(did) {
                                self.record_proj_dep(format!("enum_variants:{}", e.name));
                            }
                        }
                        slime_syntax::ast::ReflectKind::Block => {}
                    }
                }
                self.scope_stack.push(Vec::new());
                self.visit_block(body);
                self.scope_stack.pop();
            }
            HirExprKind::Literal(_) | HirExprKind::Continue { .. } | HirExprKind::Error => {}
        }
    }

    fn visit_call_args(&mut self, args: &[HirCallArg]) {
        for a in args {
            self.visit_expr(&a.value);
        }
    }

    fn visit_pattern(&mut self, pat: &HirPattern, ty_hint: Option<&str>) {
        match &pat.kind {
            HirPatternKind::Binding {
                local,
                name,
                subpattern,
                ..
            } => {
                let ty = self
                    .ty_str(pat.id)
                    .or_else(|| ty_hint.map(ToOwned::to_owned))
                    .unwrap_or_else(|| "_".to_string());
                self.push_local(*local, name, ty.clone(), pat.span);
                self.push_hover(pat.span, name.clone(), ty, Vec::new(), Vec::new());
                if let Some(sp) = subpattern {
                    self.visit_pattern(sp, None);
                }
            }
            HirPatternKind::Path(res, segs) => {
                self.record_res(pat.span, res, &segs.join("."));
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                if let Some(e) = self.enum_hint {
                    self.record_proj_dep(format!("enum_meta:{}", e.name));
                    self.record_proj_dep(format!("variant:{}.{name}", e.name));
                }
                let prev_hint = self.enum_hint.take();
                match payload {
                    HirEnumPatPayload::Unit => {}
                    HirEnumPatPayload::Tuple(ps) => {
                        ps.iter().for_each(|p| self.visit_pattern(p, None));
                    }
                    HirEnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            if let Some(local) = f.shorthand_local {
                                self.push_local(local, &f.name, "_".to_string(), f.span);
                            }
                            if let Some(p) = &f.pattern {
                                self.visit_pattern(p, None);
                            }
                        }
                    }
                }
                self.enum_hint = prev_hint;
            }
            HirPatternKind::TupleStruct {
                res,
                segments,
                fields,
            } => {
                self.record_res(pat.span, res, &segments.join("."));
                let prev_hint = self.enum_hint.take();
                fields.iter().for_each(|p| self.visit_pattern(p, None));
                self.enum_hint = prev_hint;
            }
            HirPatternKind::Struct {
                res,
                segments,
                fields,
                has_rest,
            } => {
                self.record_res(pat.span, res, &segments.join("."));
                if let Resolution::Def(def_id) = res {
                    if let Some(s) = self.hir.structs.get(def_id) {
                        self.record_proj_dep(format!("struct_meta:{}", s.name));
                        if !has_rest {
                            self.record_proj_dep(format!("struct_shape:{}", s.name));
                        }
                        for f in fields {
                            self.record_proj_dep(format!("field:{}.{}", s.name, f.name));
                        }
                    }
                }
                let prev_hint = self.enum_hint.take();
                for f in fields {
                    if let Some(local) = f.shorthand_local {
                        self.push_local(local, &f.name, "_".to_string(), f.span);
                    }
                    if let Some(p) = &f.pattern {
                        self.visit_pattern(p, None);
                    }
                }
                self.enum_hint = prev_hint;
            }
            HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
                ps.iter().for_each(|p| self.visit_pattern(p, None));
            }
            HirPatternKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.visit_pattern(s, None);
                }
                if let Some(e) = end {
                    self.visit_pattern(e, None);
                }
            }
            HirPatternKind::Wildcard | HirPatternKind::Literal { .. } | HirPatternKind::Error => {}
        }
    }

    fn resolve_struct_ty(&self, ty: &Ty) -> Option<&'a slime_hir::HirStruct> {
        let mut cur = ty;
        while let Ty::TypeRef(inner) = cur {
            cur = inner;
        }
        if let Ty::Named(def_id, _) = cur {
            self.hir.structs.get(def_id)
        } else {
            None
        }
    }

    fn resolve_enum_ty(&self, ty: &Ty) -> Option<&'a HirEnum> {
        let mut cur = ty;
        while let Ty::TypeRef(inner) = cur {
            cur = inner;
        }
        if let Ty::Named(def_id, _) = cur {
            self.hir.enums.get(def_id)
        } else {
            None
        }
    }

    fn record_res(&mut self, span: Span, res: &Resolution, _name: &str) {
        match res {
            Resolution::Def(def_id) => {
                if let Some(info) = self.hir.def(*def_id) {
                    if let Some(key) = def_key(self.hir, *def_id) {
                        if let Some(cur) = self.cur_def_key.as_ref() {
                            if cur != &key {
                                self.idx
                                    .deps
                                    .entry(cur.clone())
                                    .or_default()
                                    .insert(key.clone());
                            }
                        }
                        let proj_key = match info.kind {
                            slime_hir::DefKind::Struct => format!("struct_meta:{}", info.name),
                            slime_hir::DefKind::Enum => format!("enum_meta:{}", info.name),
                            _ => key.clone(),
                        };
                        self.record_proj_dep(proj_key);
                        if !self.hir.is_std_def(*def_id) {
                            self.rows.occurrences.push(SymbolOccurrence {
                                span,
                                key,
                                target_def: Some(*def_id),
                                target_local: None,
                                target_span: info.span,
                                is_def: false,
                            });
                        }
                    }
                }
            }
            Resolution::Local(local_id) => {
                if let Some(linfo) = self.hir.local(*local_id) {
                    self.rows.occurrences.push(SymbolOccurrence {
                        span,
                        key: String::new(),
                        target_def: None,
                        target_local: Some(*local_id),
                        target_span: linfo.span,
                        is_def: false,
                    });
                }
            }
            Resolution::Variant(enum_def, vidx) => {
                if let Some(e) = self.hir.enums.get(enum_def) {
                    if let Some(v) = e.variants.get(*vidx) {
                        let ekey = format!("enum:{}", e.name);
                        if let Some(cur) = self.cur_def_key.as_ref() {
                            self.idx
                                .deps
                                .entry(cur.clone())
                                .or_default()
                                .insert(ekey.clone());
                        }
                        self.record_proj_dep(format!("enum_meta:{}", e.name));
                        self.record_proj_dep(format!("variant:{}.{}", e.name, v.name));
                        if !self.hir.is_std_def(v.def_id) && !self.hir.is_std_def(*enum_def) {
                            self.rows.occurrences.push(SymbolOccurrence {
                                span,
                                key: format!("variant:{}:{}", e.name, v.name),
                                target_def: Some(v.def_id),
                                target_local: None,
                                target_span: v.span,
                                is_def: false,
                            });
                        }
                    }
                }
            }
            Resolution::SelfType(Some(def_id)) => {
                if let Some(info) = self.hir.def(*def_id) {
                    if let Some(key) = def_key(self.hir, *def_id) {
                        if !self.hir.is_std_def(*def_id) {
                            self.rows.occurrences.push(SymbolOccurrence {
                                span,
                                key,
                                target_def: Some(*def_id),
                                target_local: None,
                                target_span: info.span,
                                is_def: false,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn record_method_ref(&mut self, span: Span, base_ty: &Ty, method: &str) {
        let id = match base_ty {
            Ty::Named(def_id, _) => *def_id,
            Ty::TypeRef(inner) => match inner.as_ref() {
                Ty::Named(def_id, _) => *def_id,
                _ => return,
            },
            _ => return,
        };
        let target_def = self
            .hir
            .inherent_methods
            .get(&(id, method.to_string()))
            .copied()
            .or_else(|| {
                self.hir
                    .trait_impl_methods
                    .get(&(id, method.to_string()))
                    .map(|(_, mid)| *mid)
            });
        if let Some(mid) = target_def {
            if let Some(info) = self.hir.def(mid) {
                if let Some(key) = def_key(self.hir, mid) {
                    if let Some(cur) = self.cur_def_key.as_ref() {
                        if cur != &key {
                            self.idx
                                .deps
                                .entry(cur.clone())
                                .or_default()
                                .insert(key.clone());
                        }
                    }
                    self.record_proj_dep(key.clone());
                    if !self.hir.is_std_def(mid) {
                        self.rows.occurrences.push(SymbolOccurrence {
                            span,
                            key,
                            target_def: Some(mid),
                            target_local: None,
                            target_span: info.span,
                            is_def: false,
                        });
                    }
                }
            }
        }
    }

    fn push_local(&mut self, id: LocalId, name: &str, ty: String, span: Span) {
        self.rows.occurrences.push(SymbolOccurrence {
            span,
            key: String::new(),
            target_def: None,
            target_local: Some(id),
            target_span: span,
            is_def: true,
        });
        if let Some(top) = self.scope_stack.last_mut() {
            top.push((name.to_string(), ty));
        }
    }

    fn snapshot_scope(&mut self, span: Span) {
        let mut locals = Vec::new();
        for frame in &self.scope_stack {
            locals.extend(frame.iter().cloned());
        }
        if !locals.is_empty() {
            self.rows.scopes.push((span, locals));
        }
    }

    fn ty_str(&self, id: HirId) -> Option<String> {
        self.check.expr_types.get(&id).map(|t| t.display(self.hir))
    }

    fn hover_meta_for_expr(&self, expr: &HirExpr) -> (String, Vec<String>, Vec<String>) {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(id),
                segments,
            } => {
                if let Some(f) = self.hir.fns.get(id) {
                    return (
                        f.name.clone(),
                        format_attr_tags(&f.attrs),
                        f.needs.clone(),
                    );
                }
                if let Some(info) = self.hir.def(*id) {
                    return (
                        info.name.clone(),
                        format_attr_tags(&info.attrs),
                        Vec::new(),
                    );
                }
                (segments.join("."), Vec::new(), Vec::new())
            }
            HirExprKind::Path { segments, .. } => (segments.join("."), Vec::new(), Vec::new()),
            HirExprKind::Field { field, .. } => (field.clone(), Vec::new(), Vec::new()),
            HirExprKind::MethodCall { method, .. } => (method.clone(), Vec::new(), Vec::new()),
            _ => ("expr".to_string(), Vec::new(), Vec::new()),
        }
    }

    fn push_hover(
        &mut self,
        span: Span,
        label: String,
        type_str: String,
        attrs: Vec<String>,
        needs: Vec<String>,
    ) {
        let mut md = String::new();
        md.push_str("```slime\n");
        if !attrs.is_empty() {
            md.push_str(&attrs.join(" "));
            md.push('\n');
        }
        md.push_str(&type_str);
        if !needs.is_empty() && !type_str.contains("uses {") {
            md.push_str(&format!(" uses {{ {} }}", needs.join(", ")));
        }
        md.push_str("\n```");
        self.rows.hovers.push(HoverInfo {
            span,
            label,
            type_str,
            attrs,
            needs,
            markdown: md,
        });
    }
}

fn pattern_is_catch_all(pat: &HirPattern) -> bool {
    match &pat.kind {
        HirPatternKind::Wildcard => true,
        HirPatternKind::Binding { subpattern: None, .. } => true,
        HirPatternKind::Binding { subpattern: Some(sp), .. } => pattern_is_catch_all(sp),
        HirPatternKind::Or(ps) => ps.iter().any(pattern_is_catch_all),
        _ => false,
    }
}

fn cmp_symbol(a: &DocumentSymbol, b: &DocumentSymbol) -> std::cmp::Ordering {
    (a.span.start, a.span.end, &a.name).cmp(&(b.span.start, b.span.end, &b.name))
}

fn cmp_hover(a: &HoverInfo, b: &HoverInfo) -> std::cmp::Ordering {
    (a.span.start, a.span.len()).cmp(&(b.span.start, b.span.len()))
}

fn cmp_occ(a: &SymbolOccurrence, b: &SymbolOccurrence) -> std::cmp::Ordering {
    (a.span.start, a.span.len(), !a.is_def).cmp(&(b.span.start, b.span.len(), !b.is_def))
}

fn cmp_scope(a: &(Span, Vec<(String, String)>), b: &(Span, Vec<(String, String)>)) -> std::cmp::Ordering {
    (a.0.start, std::cmp::Reverse(a.0.end)).cmp(&(b.0.start, std::cmp::Reverse(b.0.end)))
}

/// Inserts the newly appended tail `items[split..]` into the already-sorted
/// prefix `items[..split]`, returning the earliest index modified so prefix-max
/// arrays only recompute from that point onward.
fn insert_sorted_tail<T, F>(items: &mut Vec<T>, split: usize, mut cmp: F) -> usize
where
    F: FnMut(&T, &T) -> std::cmp::Ordering,
{
    if split >= items.len() {
        return items.len();
    }
    let mut tail = items.split_off(split);
    if tail.len() == 1 {
        let item = tail.pop().expect("len == 1");
        let pos = items.partition_point(|x| cmp(x, &item) != std::cmp::Ordering::Greater);
        items.insert(pos, item);
        return pos;
    }
    tail.sort_by(|a, b| cmp(a, b));
    let first_pos = items.partition_point(|x| cmp(x, &tail[0]) != std::cmp::Ordering::Greater);
    if first_pos == items.len() {
        items.extend(tail);
        return first_pos;
    }
    // 2. Fast path for `body`/`sig` edits near the top: do a single backward
    // memmove per batch instead of `tail.len()` individual `Vec::insert` calls!
    if tail.len() <= 64 {
        let mut positions = Vec::with_capacity(tail.len());
        let mut cursor = first_pos;
        for item in &tail {
            let rel = items[cursor..].partition_point(|x| cmp(x, item) != std::cmp::Ordering::Greater);
            cursor += rel;
            positions.push(cursor);
        }
        let orig_len = items.len();
        let add = tail.len();
        items.reserve(add);
        let suffix = items.split_off(first_pos);
        let mut sit = suffix.into_iter();
        let mut cur_orig = first_pos;
        for (pos, item) in positions.into_iter().zip(tail) {
            while cur_orig < pos {
                items.push(sit.next().expect("orig element"));
                cur_orig += 1;
            }
            items.push(item);
        }
        items.extend(sit);
        debug_assert_eq!(items.len(), orig_len + add);
        return first_pos;
    }
    // General linear merge for large batches.
    let suffix = items.split_off(first_pos);
    let mut merged = Vec::with_capacity(suffix.len() + tail.len());
    let mut sit = suffix.into_iter().peekable();
    let mut tit = tail.into_iter().peekable();
    while let (Some(a), Some(b)) = (sit.peek(), tit.peek()) {
        if cmp(a, b) != std::cmp::Ordering::Greater {
            merged.push(sit.next().expect("peeked"));
        } else {
            merged.push(tit.next().expect("peeked"));
        }
    }
    merged.extend(sit);
    merged.extend(tit);
    items.extend(merged);
    first_pos
}

fn rebuild_hover_max_end(idx: &mut NavigationRows, from: usize) {
    let start = from.min(idx.hovers.len());
    idx.hover_max_end.truncate(start);
    idx.hover_max_end.reserve(idx.hovers.len() - start);
    let mut max_end = start
        .checked_sub(1)
        .and_then(|i| idx.hover_max_end.get(i).copied())
        .unwrap_or(0);
    for h in &idx.hovers[start..] {
        if !h.span.is_empty() && h.span.end > max_end {
            max_end = h.span.end;
        }
        idx.hover_max_end.push(max_end);
    }
}

fn rebuild_occ_max_end(idx: &mut NavigationRows, from: usize) {
    let start = from.min(idx.occurrences.len());
    idx.occ_max_end.truncate(start);
    idx.occ_max_end.reserve(idx.occurrences.len() - start);
    let mut max_end = start
        .checked_sub(1)
        .and_then(|i| idx.occ_max_end.get(i).copied())
        .unwrap_or(0);
    for o in &idx.occurrences[start..] {
        if !o.span.is_empty() && o.span.end > max_end {
            max_end = o.span.end;
        }
        idx.occ_max_end.push(max_end);
    }
}

fn span_contains(span: Span, offset: u32) -> bool {
    if span.is_empty() {
        return false;
    }
    offset >= span.start && offset < span.end
}

fn format_attr_tags(attrs: &ValidatedAttrs) -> Vec<String> {
    let mut tags = Vec::new();
    if attrs.is_copy {
        tags.push("@copy".to_string());
    }
    if attrs.is_linear {
        tags.push("@linear".to_string());
    }
    if attrs.is_world {
        tags.push("@world".to_string());
    }
    if attrs.is_step {
        tags.push("@step".to_string());
    }
    if attrs.is_render {
        tags.push("@render".to_string());
    }
    if attrs.is_params {
        tags.push("@params".to_string());
    }
    if attrs.is_no_alloc {
        tags.push("@no_alloc".to_string());
    }
    if attrs.is_uniform {
        tags.push("@uniform".to_string());
    }
    if let Some(stage) = attrs.gpu_stage {
        let s = match stage {
            slime_hir::GpuStage::Vertex => "vertex",
            slime_hir::GpuStage::Fragment => "fragment",
            slime_hir::GpuStage::Compute => "compute",
        };
        tags.push(format!("@gpu({s})"));
    }
    if let Some(ws) = attrs.workgroup_size {
        tags.push(format!("@workgroup_size({}, {}, {})", ws[0], ws[1], ws[2]));
    }
    if let Some(loc) = attrs.location {
        tags.push(format!("@location({loc})"));
    }
    if let Some(bi) = &attrs.builtin {
        tags.push(format!("@builtin({bi})"));
    }
    if let Some(st) = attrs.storage {
        let s = match st {
            slime_hir::StorageAccess::Read => "read",
            slime_hir::StorageAccess::ReadWrite => "read_write",
        };
        tags.push(format!("@storage({s})"));
    }
    if let Some(exp) = &attrs.export {
        match exp {
            None => tags.push("@export".to_string()),
            Some(sym) => tags.push(format!("@export(\"{sym}\")")),
        }
    }
    for b in &attrs.budgets {
        tags.push(format!("@budget({} <= {})", b.metric, b.limit));
    }
    tags
}

fn attrs_detail(attrs: &ValidatedAttrs) -> Option<String> {
    let tags = format_attr_tags(attrs);
    if tags.is_empty() {
        None
    } else {
        Some(tags.join(" "))
    }
}

fn format_fn_sig(hir: &HirModule, f: &HirFn) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            let mode = match p.mode {
                ParamMode::Read => "",
                ParamMode::Mut => "mut ",
                ParamMode::Take => "take ",
            };
            if p.is_self {
                format!("{mode}self")
            } else {
                let ty = p
                    .ty
                    .as_ref()
                    .map(|t| format_hir_type(hir, t))
                    .unwrap_or_else(|| "_".to_string());
                format!("{mode}{}: {ty}", p.name)
            }
        })
        .collect();
    let ret = f
        .ret
        .as_ref()
        .map(|t| format!(" -> {}", format_hir_type(hir, t)))
        .unwrap_or_default();
    let needs = if f.needs.is_empty() {
        String::new()
    } else {
        format!(" uses {{ {} }}", f.needs.join(", "))
    };
    format!("fn {}({}){ret}{needs}", f.name, params.join(", "))
}

fn format_hir_type(_hir: &HirModule, ty: &HirType) -> String {
    match &ty.kind {
        HirTypeKind::Named { name, args, .. } => {
            if args.is_empty() {
                name.clone()
            } else {
                let parts: Vec<String> = args.iter().map(|a| format_hir_type(_hir, a)).collect();
                format!("{name}<{}>", parts.join(", "))
            }
        }
        HirTypeKind::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|e| format_hir_type(_hir, e)).collect();
            format!("({})", parts.join(", "))
        }
        HirTypeKind::Array { elem, len } => match len {
            Some(n) => format!("[{}; {n}]", format_hir_type(_hir, elem)),
            None => format!("[{}]", format_hir_type(_hir, elem)),
        },
        HirTypeKind::Slice(elem) => format!("[{}]", format_hir_type(_hir, elem)),
        HirTypeKind::Fn { params, ret, needs } => {
            let ps: Vec<String> = params
                .iter()
                .map(|(m, t)| {
                    let prefix = match m {
                        ParamMode::Read => "",
                        ParamMode::Mut => "mut ",
                        ParamMode::Take => "take ",
                    };
                    format!("{prefix}{}", format_hir_type(_hir, t))
                })
                .collect();
            let ns = if needs.is_empty() {
                String::new()
            } else {
                format!(" uses {{ {} }}", needs.join(", "))
            };
            format!("fn({}) -> {}{ns}", ps.join(", "), format_hir_type(_hir, ret))
        }
        HirTypeKind::Infer => "_".to_string(),
        HirTypeKind::Error => "<error>".to_string(),
    }
}

pub(crate) fn label_starts_with_ci(label: &str, prefix: &str) -> bool {
    label.len() >= prefix.len()
        && label.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Deduplicating completion accumulator that enforces the `> limit` prefix-filter
/// contract lazily without cloning discarded candidates on huge workspaces.
pub(crate) struct CompletionCollector<'a> {
    seen: HashSet<&'a str>,
    prefix: Option<&'a str>,
    limit: Option<usize>,
    overflowed: bool,
    items: Vec<CompletionItem>,
}

impl<'a> CompletionCollector<'a> {
    pub(crate) fn new(prefix: Option<&'a str>, limit: Option<usize>) -> Self {
        let cap = limit.map_or(0, |n| n.min(256));
        Self {
            seen: HashSet::with_capacity(cap),
            prefix,
            limit,
            overflowed: false,
            items: Vec::with_capacity(cap),
        }
    }

    pub(crate) fn push(
        &mut self,
        label: &'a str,
        kind: CompletionKind,
        detail: impl FnOnce() -> Option<String>,
    ) -> bool {
        let Some(lim) = self.limit else {
            if self.seen.insert(label) {
                self.items.push(CompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: detail(),
                });
            }
            return false;
        };
        if self.overflowed {
            if let Some(pre) = self.prefix {
                if !label_starts_with_ci(label, pre) {
                    return false;
                }
            }
            if !self.seen.insert(label) {
                return false;
            }
            self.items.push(CompletionItem {
                label: label.to_string(),
                kind,
                detail: detail(),
            });
            return self.items.len() >= lim;
        }
        if !self.seen.insert(label) {
            return false;
        }
        if self.items.len() < lim {
            self.items.push(CompletionItem {
                label: label.to_string(),
                kind,
                detail: detail(),
            });
            return self.prefix.is_none() && self.items.len() == lim;
        }
        self.overflowed = true;
        if let Some(pre) = self.prefix {
            self.items.retain(|it| label_starts_with_ci(&it.label, pre));
            if label_starts_with_ci(label, pre) && self.items.len() < lim {
                self.items.push(CompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: detail(),
                });
            }
            return self.items.len() >= lim;
        }
        true
    }

    pub(crate) fn finish(self) -> Vec<CompletionItem> {
        self.items
    }
}

fn dedup_completions(items: Vec<CompletionItem>) -> Vec<CompletionItem> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.label.clone()) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod storage_tests {
    use crate::SlimeDb;
    use std::sync::Arc;

    #[test]
    fn moving_a_declaration_reuses_its_relative_navigation() {
        let mut db = SlimeDb::new();
        let name = "move.slime";
        let f = "fn twice(n: u32) -> u32 { n + n }\n";
        let g = "fn other(x: u32) -> u32 { twice(x) }\n";
        let id = db.set_file(name, format!("{g}{f}")).file;
        assert!(db.diagnostics(id).is_empty());
        let before = db.file_index(id).unwrap();
        let n = f.rfind('n').unwrap() as u32;
        let absolute = g.len() as u32 + n;
        assert_eq!(before.hover_at(absolute).unwrap().label, "n");
        let original = before.navigation.declaration_at(absolute).unwrap().rows.clone();
        assert!(original.hovers.iter().any(|h| h.span.start == n));
        assert!(original.occurrences.iter().any(|o| o.span.start == n));
        assert!(!original.scopes.is_empty());
        for text in [format!("{f}{g}"), format!("// 🍃\n{f}{g}"), format!("{g}{f}")] {
            let report = db.set_file(name, &text);
            let now = db.file_index(id).unwrap();
            let offset = text.find(f).unwrap() as u32 + n;
            let current = now.navigation.declaration_at(offset).unwrap();
            assert_eq!(current.base, offset - n);
            assert!(Arc::ptr_eq(&original, &current.rows), "{text} {report:?}");
            assert_eq!(now.hover_at(offset).unwrap().span.start, offset);
            assert_eq!(now.definition_at(offset).unwrap().span.start,
                       text.find("n: u32").unwrap() as u32);
        }
    }
}
