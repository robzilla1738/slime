//! Unified semantic queries shared by CLI, LSP, and MCP over a single [`SlimeDb`] snapshot.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::OnceLock;

use slime_diagnostics::builtins::{cap_grant_hint, query_builtins};
use slime_diagnostics::{apply_non_overlapping_edits, FileId, SourceFile, SourceMap, Span, Suggestion};
use slime_hir::{
    DefKind, HirBlock, HirExpr, HirExprKind, HirFn, HirModule, HirStmtKind, HirType,
    HirTypeKind, LocalId, Resolution,
};
use slime_syntax::ast::ParamMode;
use slime_syntax::token::TokenKind;

use crate::db::SlimeDb;
use crate::index::{CompletionKind, DocumentSymbol, FileIndex, SymbolKind, SymbolOccurrence};

/// Cached embedded `std/` source map so std spans always resolve without re-registering.
pub fn std_source_map() -> &'static SourceMap {
    static MAP: OnceLock<SourceMap> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut sm = SourceMap::new();
        slime_hir::register_std_sources(&mut sm);
        sm
    })
}

/// Workspace-wide symbol search entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSymbolInfo {
    /// Unqualified symbol name.
    pub name: String,
    /// Optional enclosing type/trait name.
    pub container_name: Option<String>,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// File containing the symbol.
    pub file: FileId,
    /// File path or URI recorded in `SlimeDb`.
    pub path: String,
    /// Selection span of the symbol name.
    pub span: Span,
    /// Optional signature/detail string.
    pub detail: Option<String>,
}

/// Validated rename target returned by [`SlimeDb::prepare_rename`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameTarget {
    /// File containing the cursor.
    pub file: FileId,
    /// Span of the identifier under the cursor.
    pub span: Span,
    /// Current identifier spelling.
    pub placeholder: String,
    /// Whether this target is a local binding/parameter.
    pub is_local: bool,
}

/// One validated text replacement emitted by [`SlimeDb::plan_rename`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedEdit {
    /// File containing the edit.
    pub file: FileId,
    /// Path or URI recorded in `SlimeDb`.
    pub path: String,
    /// Byte span to replace.
    pub span: Span,
    /// Expected text currently occupying `span`.
    pub expected_old_text: String,
    /// Replacement identifier text.
    pub new_text: String,
}

/// Complete collision-checked rename plan with stale-text hashes per file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamePlan {
    /// Original symbol name.
    pub old_name: String,
    /// New symbol name.
    pub new_name: String,
    /// `path -> sha256_hex(source)` for every touched file at planning time.
    pub file_sha256: BTreeMap<String, String>,
    /// Non-overlapping semantic edits.
    pub edits: Vec<PlannedEdit>,
}

/// Rich type-at-point answer derived from HIR, checker, and index state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeAtPoint {
    /// Display label of the hovered symbol or expression.
    pub label: String,
    /// Resolved type string.
    pub type_str: String,
    /// Byte span of the symbol/expression.
    pub span: Span,
    /// Validated attributes attached to the declaration, if any.
    pub attrs: Vec<String>,
    /// Declared capability requirements (`uses { ... }`).
    pub declared_uses: Vec<String>,
    /// Inferred transitive capability requirements.
    pub inferred_uses: Vec<String>,
    /// Whether the declaration/type is `@copy`.
    pub is_copy: bool,
    /// Whether the declaration/type is `@linear`.
    pub is_linear: bool,
    /// Whether a local binding is mutable.
    pub is_mut: bool,
    /// Origin category (`source`, `std`, `linked_package`, `builtin`).
    pub origin_kind: &'static str,
}

/// Provenance / expansion origin of the symbol or call at an offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpansionOrigin {
    /// Origin classification (`source`, `std`, `linked_package`, `generic_specialization`, `builtin`).
    pub kind: &'static str,
    /// Symbol or callee name.
    pub name: String,
    /// Origin source file ID, when mapped.
    pub origin_file: Option<FileId>,
    /// Origin file path or name, when known.
    pub origin_path: Option<String>,
    /// Origin span, when known.
    pub origin_span: Option<Span>,
    /// Generic type parameter names declared on the target.
    pub generic_params: Vec<String>,
    /// Inferred/instantiated type arguments at this call/use site.
    pub type_args: Vec<String>,
    /// Human-readable expansion chain steps.
    pub chain: Vec<String>,
}

/// One type- and effect-aware next-call candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextCallInfo {
    /// Completion label.
    pub label: String,
    /// Completion kind.
    pub kind: CompletionKind,
    /// Signature or type detail.
    pub detail: Option<String>,
    /// Capabilities required by this call.
    pub requires_caps: Vec<String>,
    /// Capabilities missing from the enclosing function's `uses { ... }`.
    pub missing_caps: Vec<String>,
    /// True when callable directly at the cursor without adding capabilities.
    pub callable_now: bool,
    /// Whether this call mutates its receiver.
    pub mutates: bool,
    /// Whether this call consumes (`take`) its receiver.
    pub consumes: bool,
    /// Warning emitted when calling an allocating operation inside `@no_alloc`.
    pub alloc_warning: Option<String>,
    /// Reason this candidate is blocked in the current context, if any.
    pub blocked_reason: Option<String>,
}

/// Full legal-next-calls response for a cursor position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegalNextCalls {
    /// Enclosing function or test name, if inside one.
    pub enclosing_fn: Option<String>,
    /// Capabilities declared on the enclosing function.
    pub available_caps: Vec<String>,
    /// Whether the enclosing function is `@no_alloc`.
    pub is_no_alloc: bool,
    /// Whether the enclosing function is `@gpu(...)`.
    pub is_gpu: bool,
    /// Ranked candidates (callable items first).
    pub calls: Vec<NextCallInfo>,
}

/// Ownership and borrow provenance chain for the symbol at an offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerChain {
    /// Enclosing function or test name.
    pub enclosing_fn: Option<String>,
    /// Target symbol or binding name.
    pub symbol: String,
    /// Ownership/passing mode (`read`, `mut`, `take`, `let`, `let mut`, `item`).
    pub mode: String,
    /// Whether declared mutable.
    pub is_mut: bool,
    /// Whether the type is `@copy`.
    pub is_copy: bool,
    /// Whether the type is `@linear`.
    pub is_linear: bool,
    /// Whether the type is `@world`.
    pub is_world: bool,
    /// Explicit `from` loan sources on a parameter.
    pub from_sources: Vec<String>,
    /// Explicit `return_from` sources on the enclosing function.
    pub return_from: Vec<String>,
    /// Declaration span of the owning binding or item.
    pub owner_span: Option<Span>,
    /// Ordered hierarchy from outermost owner to innermost binding.
    pub chain: Vec<String>,
}

/// Shortest transitive call chain from a function to a required capability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityPath {
    /// Root function name.
    pub function: String,
    /// Required capability name (e.g. `Fs`, `Clock`).
    pub capability: String,
    /// True if listed in the root function's `uses { ... }` clause.
    pub declared: bool,
    /// True if inferred but not declared on the root function.
    pub missing: bool,
    /// CLI grant hint (e.g. `--grant-fs <DIR>` or `"none"`).
    pub grant_hint: &'static str,
    /// Transitive call chain ending at the capability requirement.
    pub path: Vec<String>,
}

/// Minimal rebuild and relevant test summary for a file or changed symbol set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimalRebuildInfo {
    /// Snapshot digest for this file.
    pub snapshot_digest: Option<String>,
    /// Direct callers of the queried symbol set.
    pub direct_callers: Vec<String>,
    /// Tests transitively affected by the queried symbol set (or all tests when unrestricted).
    pub affected_tests: Vec<String>,
    /// All tests registered in the file.
    pub all_tests: Vec<String>,
    /// Dependent workspace packages, if loaded.
    pub dependent_packages: Vec<String>,
}

/// Parameter descriptor inside [`SignatureHelpInfo`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureParam {
    /// Parameter display label (e.g. `mut x: i32`).
    pub label: String,
    /// Passing mode (`read`, `mut`, `take`).
    pub mode: &'static str,
}

/// Active call signature help at a cursor position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelpInfo {
    /// Full signature label.
    pub label: String,
    /// Ordered parameters.
    pub parameters: Vec<SignatureParam>,
    /// 0-based active parameter index.
    pub active_parameter: usize,
    /// Capabilities required by the callee.
    pub requires_caps: Vec<String>,
}

/// Kind of inline inlay hint emitted for editors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlayHintKind {
    /// Ownership/borrow mode hint (`mut`, `take`, `borrow`).
    Borrow,
    /// Function trap/alloc/GPU cost hint.
    Cost,
}

/// One inline editor inlay hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHintInfo {
    /// Byte offset where the hint attaches.
    pub offset: u32,
    /// Short rendered text.
    pub label: String,
    /// Hint category.
    pub kind: InlayHintKind,
}

impl SlimeDb {
    /// Resolves a `SourceFile` from this database, falling back to cached embedded `std/` sources.
    pub fn resolve_source_file(&self, file: FileId) -> Option<&SourceFile> {
        self.source_map()
            .get(file)
            .filter(|sf| !sf.name().is_empty() || self.file_path(file).is_some())
            .or_else(|| std_source_map().get(file))
    }

    /// Returns a combined source map containing all loaded user files and embedded std sources.
    pub fn full_source_map(&self) -> SourceMap {
        let mut sm = SourceMap::new();
        for sf in self.source_map().files() {
            if !sf.name().is_empty() {
                let _ = sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
            }
        }
        for sf in std_source_map().files() {
            let _ = sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
        }
        sm
    }

    /// Computes a deterministic SHA-256 snapshot digest shared by CLI, LSP, and MCP.
    pub fn snapshot_digest(&self, file: FileId) -> Option<String> {
        let src = self.source(file)?;
        let path = self.file_path(file).unwrap_or("");
        let edition = self.hir(file).map(|h| h.edition.as_str()).unwrap_or("0.4");
        let mut buf = String::with_capacity(path.len() + src.len() + 64);
        buf.push_str("v1\0");
        buf.push_str(path);
        buf.push('\0');
        buf.push_str(edition);
        buf.push('\0');
        if let Some(ws) = self.workspace() {
            if let Some(pkg_name) = ws.path_to_pkg.get(path) {
                if let Some(pkg) = ws.packages.get(pkg_name) {
                    buf.push_str(pkg_name);
                    buf.push('\0');
                    buf.push_str(pkg.snapshot_digest());
                    buf.push('\0');
                    for dep_name in pkg.deps.values() {
                        if let Some(dep) = ws.packages.get(dep_name) {
                            buf.push_str(dep_name);
                            buf.push(':');
                            buf.push_str(&dep.pub_iface_hash.0.to_string());
                            buf.push('\0');
                        }
                    }
                }
            }
        }
        buf.push_str(src);
        Some(slime_pkg::sha256_hex(buf.as_bytes()))
    }

    /// Searches symbols across every open/loaded file in deterministic rank order.
    pub fn workspace_symbols(&self, query: &str) -> Vec<WorkspaceSymbolInfo> {
        let needle = query.trim().to_ascii_lowercase();
        let mut ranked = Vec::new();
        for sf in self.source_map().files() {
            let fid = sf.id();
            let Some(path) = self.file_path(fid) else {
                continue;
            };
            let syms = self.document_symbols(fid);
            for sym in &syms {
                collect_ws_symbols(sym, None, fid, path, &needle, &mut ranked);
            }
        }
        ranked.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.name.cmp(&b.1.name))
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.1.span.start.cmp(&b.1.span.start))
        });
        ranked.into_iter().map(|(_, info)| info).collect()
    }

    /// Cross-package reference search covering the defining file and importing workspace packages.
    pub fn references_cross_pkg(&self, file: FileId, offset: u32) -> Vec<crate::index::Location> {
        let Some(idx) = self.file_index(file) else {
            return Vec::new();
        };
        let occ = occurrence_at_in_index(idx, offset);
        if let Some(occ) = occ {
            if occ.target_local.is_some() {
                return idx.references_at(offset);
            }
        }
        // Check if cursor sits on a workspace-imported symbol or a public exported definition.
        let src = self.source(file).unwrap_or("");
        let ident = ident_at_offset_str(src, offset);
        if let (Some(ws), Some(path), Some(ident)) = (self.workspace(), self.file_path(file), ident.as_deref()) {
            if let Some((def_pkg_name, def_fid, sym_name)) =
                self.resolve_cross_pkg_target(ws, path, file, ident, offset)
            {
                let mut out = Vec::new();
                let mut seen = BTreeSet::new();
                let mut push_loc = |loc: crate::index::Location| {
                    if seen.insert((loc.file.0, loc.span.start, loc.span.end)) {
                        out.push(loc);
                    }
                };
                if let Some(def_idx) = self.file_index(def_fid) {
                    if let Some(def_hir) = self.hir(def_fid) {
                        if let Some(&did) = def_hir.symbols.get(&sym_name) {
                            for loc in def_idx.references_of_def(did) {
                                push_loc(loc);
                            }
                        }
                    }
                }
                for pkg in ws.packages.values() {
                    let pkg_key = canonical_path_string(&pkg.entry_file);
                    let Some(pkg_fid) = self.file_id(&pkg_key) else {
                        continue;
                    };
                    if pkg_fid == def_fid {
                        continue;
                    }
                    let Some(pkg_src) = self.source(pkg_fid) else {
                        continue;
                    };
                    for imp in &pkg.imports {
                        let Some(dep_alias) = imp.path.first() else {
                            continue;
                        };
                        if pkg.deps.get(dep_alias).map(String::as_str) != Some(def_pkg_name.as_str()) {
                            continue;
                        }
                        let local_name = if imp.item == "*" {
                            sym_name.as_str()
                        } else if imp.item == sym_name {
                            imp.alias.as_str()
                        } else {
                            continue;
                        };
                        if !pkg_src.contains(local_name) && !pkg_src.contains(&sym_name) {
                            continue;
                        }
                        if let Some(pkg_idx) = self.file_index(pkg_fid) {
                            for occ in &pkg_idx.occurrences {
                                if pkg_src.get(occ.span.start as usize..occ.span.end as usize)
                                    == Some(local_name)
                                    && occ.target_local.is_none()
                                {
                                    push_loc(crate::index::Location {
                                        file: pkg_fid,
                                        span: occ.span,
                                    });
                                }
                            }
                            let edition = self
                                .hir(pkg_fid)
                                .map_or(slime_syntax::Edition::V04, |h| h.edition);
                            let lexed = slime_syntax::lex_with_edition(pkg_fid, pkg_src, edition);
                            let toks = &lexed.tokens;
                            let mut in_use = false;
                            let mut use_dep_matches = false;
                            let mut use_braces = 0usize;
                            for (i, tok) in toks.iter().enumerate() {
                                if tok.kind == TokenKind::Use {
                                    in_use = true;
                                    use_dep_matches = toks
                                        .get(i + 1)
                                        .is_some_and(|t| matches!(&t.kind, TokenKind::Ident(n) if n == dep_alias));
                                    use_braces = 0;
                                    continue;
                                }
                                if in_use {
                                    match &tok.kind {
                                        TokenKind::LBrace => {
                                            use_braces += 1;
                                            continue;
                                        }
                                        TokenKind::RBrace => {
                                            use_braces = use_braces.saturating_sub(1);
                                            if use_braces == 0 {
                                                in_use = false;
                                                use_dep_matches = false;
                                            }
                                            continue;
                                        }
                                        TokenKind::Semi => {
                                            in_use = false;
                                            use_dep_matches = false;
                                            continue;
                                        }
                                        _ if use_braces == 0
                                            && tok
                                                .leading_trivia
                                                .iter()
                                                .any(|tr| tr.text.contains('\n')) =>
                                        {
                                            in_use = false;
                                            use_dep_matches = false;
                                        }
                                        _ => {}
                                    }
                                }
                                let TokenKind::Ident(name) = &tok.kind else {
                                    continue;
                                };
                                if in_use {
                                    let prev_is_dot_or_comma_or_brace = i > 0
                                        && matches!(
                                            toks[i - 1].kind,
                                            TokenKind::Dot | TokenKind::Comma | TokenKind::LBrace
                                        );
                                    if use_dep_matches && prev_is_dot_or_comma_or_brace && name == &sym_name {
                                        push_loc(crate::index::Location {
                                            file: pkg_fid,
                                            span: tok.span,
                                        });
                                    }
                                    continue;
                                }
                                if name != local_name {
                                    continue;
                                }
                                // Skip field/method accesses and locally bound names.
                                if i > 0 && toks[i - 1].kind == TokenKind::Dot {
                                    continue;
                                }
                                let shadowed = pkg_idx.scopes.iter().any(|(sp, locals)| {
                                    span_contains(*sp, tok.span.start)
                                        && locals.iter().any(|(n, _)| n == local_name)
                                });
                                let is_local_occ = occurrence_at_in_index(pkg_idx, tok.span.start)
                                    .is_some_and(|o| o.target_local.is_some() || o.target_def.is_some());
                                if !shadowed && !is_local_occ {
                                    push_loc(crate::index::Location {
                                        file: pkg_fid,
                                        span: tok.span,
                                    });
                                }
                            }
                        }
                    }
                }
                if !out.is_empty() {
                    out.sort_unstable_by_key(|l| (l.file.0, l.span.start, l.span.end));
                    return out;
                }
            }
        }
        self.references(file, offset)
    }

    /// Validates whether the identifier at `offset` can be semantically renamed.
    pub fn prepare_rename(&self, file: FileId, offset: u32) -> Option<RenameTarget> {
        let src = self.source(file)?;
        let hir = self.hir(file)?;
        if let Some(ast) = self.syntax_ast(file) {
            if let Some((_s, field, sp)) = crate::refactor::field_decl_at(ast, offset) {
                return Some(RenameTarget {
                    file,
                    span: sp,
                    placeholder: field,
                    is_local: false,
                });
            }
            if let Some((_e, variant, sp)) = crate::refactor::variant_decl_at(ast, offset) {
                return Some(RenameTarget {
                    file,
                    span: sp,
                    placeholder: variant,
                    is_local: false,
                });
            }
        }
        let idx = self.file_index(file)?;
        let occ = occurrence_at_in_index(idx, offset)?;
        if occ.span.file != file || occ.span.file.is_dummy() || std_source_map().get(occ.span.file).is_some() {
            return None;
        }
        if let Some(did) = occ.target_def {
            if hir.is_std_def(did) {
                return None;
            }
        }
        let span = if occ.is_def {
            let name = def_name_for_occ(hir, occ)?;
            narrow_item_span_to_ident(src, hir.edition, occ.span, name, occ.target_local.is_some())?
        } else {
            occ.span
        };
        if !span_contains(span, offset) && offset != span.end {
            return None;
        }
        let text = src.get(span.start as usize..span.end as usize)?;
        if text.is_empty() || !is_single_ident(text, hir.edition) {
            return None;
        }
        Some(RenameTarget {
            file,
            span,
            placeholder: text.to_owned(),
            is_local: occ.target_local.is_some(),
        })
    }

    /// Computes a collision-checked, meaning-preserving rename plan across open/workspace files.
    pub fn plan_rename(&self, file: FileId, offset: u32, new_name: &str) -> Result<RenamePlan, String> {
        let hir = self.hir(file).ok_or_else(|| "file is not indexed".to_owned())?;
        let idx = self.file_index(file).ok_or_else(|| "file index missing".to_owned())?;
        if !is_single_ident(new_name, hir.edition) {
            return Err(format!("`{new_name}` is not a valid non-keyword Slime identifier"));
        }
        if let Some(ast) = self.syntax_ast(file) {
            if let Some((struct_name, old_field, _)) = crate::refactor::field_decl_at(ast, offset) {
                let rp = self.plan_rename_field(file, &struct_name, &old_field, new_name)?;
                return Ok(RenamePlan {
                    old_name: old_field,
                    new_name: new_name.to_owned(),
                    file_sha256: rp.file_sha256,
                    edits: rp
                        .edits
                        .into_iter()
                        .map(|e| PlannedEdit {
                            file: e.file,
                            path: e.path,
                            span: e.span,
                            expected_old_text: e.expected_old_text,
                            new_text: e.new_text,
                        })
                        .collect(),
                });
            }
            if let Some((enum_name, old_variant, _)) = crate::refactor::variant_decl_at(ast, offset) {
                let rp = self.plan_rename_enum_variant(file, &enum_name, &old_variant, new_name)?;
                return Ok(RenamePlan {
                    old_name: old_variant,
                    new_name: new_name.to_owned(),
                    file_sha256: rp.file_sha256,
                    edits: rp
                        .edits
                        .into_iter()
                        .map(|e| PlannedEdit {
                            file: e.file,
                            path: e.path,
                            span: e.span,
                            expected_old_text: e.expected_old_text,
                            new_text: e.new_text,
                        })
                        .collect(),
                });
            }
        }
        let target = self
            .prepare_rename(file, offset)
            .ok_or_else(|| "symbol at position cannot be renamed".to_owned())?;
        let occ = occurrence_at_in_index(idx, offset)
            .ok_or_else(|| "no renameable symbol at position".to_owned())?;
        if new_name == target.placeholder {
            return Err("new name matches existing name".to_owned());
        }

        let mut edits = Vec::new();
        let mut touched = BTreeMap::new();
        let mut seen_spans = BTreeSet::new();

        if let Some(local_id) = occ.target_local {
            let src = self.source(file).ok_or_else(|| "source missing".to_owned())?;
            let path = self.file_path(file).unwrap_or("").to_owned();
            // Reject collision with any other local in the enclosing function or shadowed outer ref.
            let enclosing_fn = find_enclosing_hir_fn(hir, offset);
            if let Some(f) = enclosing_fn {
                for id in f.local_ids.clone() {
                    if LocalId(id) == local_id {
                        continue;
                    }
                    if let Some(info) = hir.local(LocalId(id)) {
                        if info.name == new_name {
                            return Err(format!(
                                "rename to `{new_name}` collides with local binding `{new_name}` in `{}`",
                                f.name
                            ));
                        }
                    }
                }
            }
            let local_occs: Vec<&SymbolOccurrence> = idx
                .occurrences
                .iter()
                .filter(|o| o.target_local == Some(local_id))
                .collect();
            for (scope_span, locals) in &idx.scopes {
                if local_occs.iter().any(|o| span_contains(*scope_span, o.span.start))
                    && locals.iter().any(|(n, _)| n == new_name && n != &target.placeholder)
                {
                    return Err(format!(
                        "rename to `{new_name}` collides with existing binding `{new_name}` in scope"
                    ));
                }
            }
            // Refuse if renaming the local would capture a referenced outer/top-level symbol.
            if let Some(f) = enclosing_fn {
                if idx.occurrences.iter().any(|o| {
                    o.target_local.is_none()
                        && span_contains(f.span, o.span.start)
                        && src.get(o.span.start as usize..o.span.end as usize) == Some(new_name)
                }) {
                    return Err(format!(
                        "rename to `{new_name}` would shadow referenced symbol `{new_name}` in `{}`",
                        f.name
                    ));
                }
            }
            let shorthands = self
                .syntax_ast(file)
                .map(|ast| crate::refactor::shorthand_field_spans(ast, &target.placeholder))
                .unwrap_or_default();
            for o in local_occs {
                let edit_span = if o.is_def {
                    narrow_item_span_to_ident(src, hir.edition, o.span, &target.placeholder, true)
                        .unwrap_or(o.span)
                } else {
                    o.span
                };
                let slice = src
                    .get(edit_span.start as usize..edit_span.end as usize)
                    .ok_or_else(|| "occurrence span out of UTF-8 bounds".to_owned())?;
                if slice != target.placeholder {
                    return Err(format!(
                        "refusing rename: occurrence text `{slice}` does not match `{}`",
                        target.placeholder
                    ));
                }
                let new_text = if !o.is_def && shorthands.contains(&(edit_span.start, edit_span.end)) {
                    format!("{}: {new_name}", target.placeholder)
                } else {
                    new_name.to_owned()
                };
                if seen_spans.insert((file.0, edit_span.start, edit_span.end)) {
                    edits.push(PlannedEdit {
                        file,
                        path: path.clone(),
                        span: edit_span,
                        expected_old_text: target.placeholder.clone(),
                        new_text,
                    });
                }
            }
            touched.insert(path, slime_pkg::sha256_hex(src.as_bytes()));
        } else {
            // Top-level or member definition/reference rename (including cross-package workspace).
            if let Some(def_id) = occ.target_def {
                let def_info = hir.def(def_id);
                if let Some(info) = def_info {
                    match info.kind {
                        DefKind::Fn => {
                            if let Some(f) = hir.fns.get(&def_id) {
                                if let Some(owner_id) = f.owner {
                                    if hir.inherent_methods.contains_key(&(owner_id, new_name.to_owned())) {
                                        return Err(format!(
                                            "rename to `{new_name}` collides with existing method `{new_name}`"
                                        ));
                                    }
                                } else if hir.symbols.contains_key(new_name) {
                                    return Err(format!(
                                        "rename to `{new_name}` collides with existing symbol `{new_name}`"
                                    ));
                                }
                            }
                        }
                        DefKind::Struct | DefKind::Enum | DefKind::Trait | DefKind::Const | DefKind::TypeAlias | DefKind::Capability => {
                            if hir.symbols.contains_key(new_name) {
                                return Err(format!(
                                    "rename to `{new_name}` collides with existing symbol `{new_name}`"
                                ));
                            }
                        }
                        DefKind::Variant
                            if hir.enums.values().any(|e| {
                                e.variants.iter().any(|v| v.def_id == def_id)
                                    && e.variants.iter().any(|v| v.name == new_name)
                            }) =>
                        {
                            return Err(format!(
                                "rename to `{new_name}` collides with existing enum variant `{new_name}`"
                            ));
                        }
                        _ => {}
                    }
                }
            } else if occ.key.starts_with("field:") {
                if let Some((owner_name, _)) = occ.key.strip_prefix("field:").and_then(|s| s.split_once('.')) {
                    if idx
                        .struct_fields
                        .get(owner_name)
                        .is_some_and(|fs| fs.iter().any(|(n, _)| n == new_name))
                    {
                        return Err(format!(
                            "rename to `{new_name}` collides with existing field `{owner_name}.{new_name}`"
                        ));
                    }
                }
            }

            let locs = self.references_cross_pkg(file, offset);
            if locs.is_empty() {
                return Err("no renameable occurrences found".to_owned());
            }
            for loc in locs {
                if loc.file.is_dummy() || std_source_map().get(loc.file).is_some() {
                    continue;
                }
                let Some(lsrc) = self.source(loc.file) else {
                    continue;
                };
                let lpath = self.file_path(loc.file).unwrap_or("").to_owned();
                if loc.file != file {
                    // Check cross-package symbol collision before editing another package.
                    if let Some(lhir) = self.hir(loc.file) {
                        if lhir.symbols.contains_key(new_name) {
                            return Err(format!(
                                "rename to `{new_name}` collides with symbol `{new_name}` in `{lpath}`"
                            ));
                        }
                    }
                }
                // Check local shadow in any function spanning this occurrence.
                if let Some(lhir) = self.hir(loc.file) {
                    if let Some(f) = find_enclosing_hir_fn(lhir, loc.span.start) {
                        if f.local_ids.clone().any(|id| {
                            lhir.local(LocalId(id)).is_some_and(|info| info.name == new_name)
                        }) {
                            return Err(format!(
                                "rename to `{new_name}` is shadowed by local `{new_name}` in `{}`",
                                f.name
                            ));
                        }
                    }
                }
                let edit_span = self
                    .hir(loc.file)
                    .and_then(|lhir| {
                        narrow_item_span_to_ident(lsrc, lhir.edition, loc.span, &target.placeholder, false)
                    })
                    .unwrap_or(loc.span);
                let Some(slice) = lsrc.get(edit_span.start as usize..edit_span.end as usize) else {
                    return Err("occurrence span out of UTF-8 bounds".to_owned());
                };
                if slice != target.placeholder {
                    // Skip mismatched alias spellings without corrupting user code.
                    return Err(format!(
                        "refusing rename: occurrence `{slice}` does not match `{}`",
                        target.placeholder
                    ));
                }
                if seen_spans.insert((loc.file.0, edit_span.start, edit_span.end)) {
                    touched
                        .entry(lpath.clone())
                        .or_insert_with(|| slime_pkg::sha256_hex(lsrc.as_bytes()));
                    edits.push(PlannedEdit {
                        file: loc.file,
                        path: lpath,
                        span: edit_span,
                        expected_old_text: target.placeholder.clone(),
                        new_text: new_name.to_owned(),
                    });
                }
            }
        }
        if !target.is_local {
            // Update backticked doc links referencing the renamed symbol across touched files.
            let mut doc_files = BTreeSet::new();
            doc_files.insert(file);
            for e in &edits {
                doc_files.insert(e.file);
            }
            for dfid in doc_files {
                let Some(dsrc) = self.source(dfid) else {
                    continue;
                };
                if !dsrc.contains(&target.placeholder) {
                    continue;
                }
                let ded = self.hir(dfid).map_or(hir.edition, |h| h.edition);
                let dpath = self.file_path(dfid).unwrap_or("").to_owned();
                for (sp, repl) in crate::refactor::doc_link_edits(
                    dsrc,
                    dfid,
                    ded,
                    &target.placeholder,
                    new_name,
                    None,
                ) {
                    if seen_spans.insert((dfid.0, sp.start, sp.end)) {
                        touched
                            .entry(dpath.clone())
                            .or_insert_with(|| slime_pkg::sha256_hex(dsrc.as_bytes()));
                        edits.push(PlannedEdit {
                            file: dfid,
                            path: dpath.clone(),
                            span: sp,
                            expected_old_text: target.placeholder.clone(),
                            new_text: repl,
                        });
                    }
                }
            }
        }
        if edits.is_empty() {
            return Err("no safe edits generated for rename".to_owned());
        }
        edits.sort_unstable_by_key(|e| (e.file.0, e.span.start, e.span.end));
        Ok(RenamePlan {
            old_name: target.placeholder,
            new_name: new_name.to_owned(),
            file_sha256: touched,
            edits,
        })
    }

    /// Returns structured type-at-point information for `offset`.
    pub fn type_at_point(&self, file: FileId, offset: u32) -> Option<TypeAtPoint> {
        let h = self.hover_cross_pkg(file, offset)?;
        let hir = self.hir(file)?;
        let check = self.check_result(file);
        let idx = self.file_index(file)?;
        let occ = occurrence_at_in_index(idx, offset);
        let origin_kind = if std_source_map().get(h.span.file).is_some() {
            "std"
        } else if h.span.file != file {
            "linked_package"
        } else {
            "source"
        };
        let (inferred_uses, is_copy, is_linear, is_mut) = match occ {
            Some(o) => {
                let mut inf = Vec::new();
                let mut cp = false;
                let mut lin = false;
                let mut mt = false;
                if let Some(did) = o.target_def {
                    if let Some(caps) = check.and_then(|c| c.inferred_caps.get(&did)) {
                        inf.extend(caps.iter().cloned());
                    }
                    if let Some(s) = hir.structs.get(&did) {
                        cp = s.attrs.is_copy;
                        lin = s.attrs.is_linear;
                    } else if let Some(e) = hir.enums.get(&did) {
                        cp = e.attrs.is_copy;
                        lin = e.attrs.is_linear;
                    }
                }
                if let Some(lid) = o.target_local {
                    if let Some(info) = hir.local(lid) {
                        mt = info.is_mut;
                    }
                }
                (inf, cp, lin, mt)
            }
            None => (Vec::new(), false, false, false),
        };
        Some(TypeAtPoint {
            label: h.label,
            type_str: h.type_str,
            span: h.span,
            attrs: h.attrs,
            declared_uses: h.needs,
            inferred_uses,
            is_copy,
            is_linear,
            is_mut,
            origin_kind,
        })
    }

    /// Reports expansion / declaration / specialization origins at `offset`.
    pub fn expansion_origins(&self, file: FileId, offset: u32) -> Option<ExpansionOrigin> {
        let src = self.source(file)?;
        let hir = self.hir(file)?;
        let idx = self.file_index(file)?;
        let check = self.check_result(file);
        if let Some(occ) = occurrence_at_in_index(idx, offset) {
            let name = src
                .get(occ.span.start as usize..occ.span.end as usize)
                .unwrap_or("")
                .to_owned();
            if let Some(did) = occ.target_def {
                let is_std = hir.is_std_def(did) || std_source_map().get(occ.target_span.file).is_some();
                let generic_params = hir
                    .fns
                    .get(&did)
                    .map(|f| f.generics.iter().map(|g| g.name.clone()).collect::<Vec<_>>())
                    .or_else(|| hir.structs.get(&did).map(|s| s.generics.iter().map(|g| g.name.clone()).collect()))
                    .or_else(|| hir.enums.get(&did).map(|e| e.generics.iter().map(|g| g.name.clone()).collect()))
                    .unwrap_or_default();
                let type_args = find_call_type_args(hir, check, offset);
                let kind = if !type_args.is_empty() {
                    "generic_specialization"
                } else if is_std {
                    "std"
                } else if occ.target_span.file != file && !occ.target_span.file.is_dummy() {
                    "linked_package"
                } else {
                    "source"
                };
                let origin_path = self
                    .resolve_source_file(occ.target_span.file)
                    .map(|sf| sf.name().to_owned());
                let mut chain = vec![format!("use:{name}")];
                if !type_args.is_empty() {
                    chain.push(format!("instantiate:<{}>", type_args.join(", ")));
                }
                if let Some(p) = &origin_path {
                    chain.push(format!("declared:{p}:{}", occ.target_span.start));
                }
                return Some(ExpansionOrigin {
                    kind,
                    name,
                    origin_file: (!occ.target_span.file.is_dummy()).then_some(occ.target_span.file),
                    origin_path,
                    origin_span: (!occ.target_span.file.is_dummy()).then_some(occ.target_span),
                    generic_params,
                    type_args,
                    chain,
                });
            }
            if let Some(lid) = occ.target_local {
                let lpath = self.file_path(file).map(str::to_owned);
                let mut chain = vec![format!("local:{name}")];
                if let Some(info) = hir.local(lid) {
                    chain.push(format!("bound:{}", info.span.start));
                }
                return Some(ExpansionOrigin {
                    kind: "source",
                    name,
                    origin_file: Some(file),
                    origin_path: lpath,
                    origin_span: Some(occ.target_span),
                    generic_params: Vec::new(),
                    type_args: Vec::new(),
                    chain,
                });
            }
        }
        // Fallback: built-in contract entry under cursor.
        let ident = ident_at_offset_str(src, offset)?;
        let hits = query_builtins(&ident);
        let first = hits.first()?;
        Some(ExpansionOrigin {
            kind: "builtin",
            name: format!("{}.{}", first.receiver, first.method),
            origin_file: None,
            origin_path: Some("contracts/v007_ops.toml".to_owned()),
            origin_span: None,
            generic_params: Vec::new(),
            type_args: Vec::new(),
            chain: vec![format!("builtin:{}", first.signature)],
        })
    }

    /// Returns type- and effect-aware next calls legal at `offset`.
    pub fn legal_next_calls(&self, file: FileId, offset: u32) -> LegalNextCalls {
        let hir = self.hir(file);
        let check = self.check_result(file);
        let enclosing = hir.and_then(|h| find_enclosing_hir_fn(h, offset));
        let available_caps: Vec<String> = enclosing
            .map(|f| f.needs.clone())
            .unwrap_or_default();
        let avail_set: BTreeSet<&str> = available_caps.iter().map(String::as_str).collect();
        let is_no_alloc = enclosing.is_some_and(|f| f.attrs.is_no_alloc);
        let is_gpu = enclosing.is_some_and(|f| f.attrs.gpu_stage.is_some());

        let prefix_needle = self.source(file).and_then(|s| {
            let end = (offset as usize).min(s.len());
            let mut start = end;
            while start > 0 {
                let b = s.as_bytes()[start - 1];
                if b.is_ascii_alphanumeric() || b == b'_' {
                    start -= 1;
                } else {
                    break;
                }
            }
            (start < end).then(|| s[start..end].to_ascii_lowercase())
        });
        let mut raw_items = self.completions_cross_pkg(file, offset);
        if raw_items.len() > 256 {
            if let Some(ref pre) = prefix_needle {
                raw_items.retain(|it| it.label.to_ascii_lowercase().starts_with(pre));
            }
            if raw_items.len() > 256 {
                raw_items.truncate(256);
            }
        }
        let mut calls: Vec<NextCallInfo> = raw_items
            .into_iter()
            .map(|item| {
                let mut requires_caps = Vec::new();
                let mut mutates = false;
                let mut consumes = false;
                let mut detail = item.detail.clone();
                let mut is_user_sym = false;
                if let Some(h) = hir {
                    if let Some(&did) = h.symbols.get(&item.label) {
                        is_user_sym = !h.is_std_def(did);
                        if let Some(f) = h.fns.get(&did) {
                            let mut cap_set: BTreeSet<String> = f.needs.iter().cloned().collect();
                            if let Some(inferred) = check.and_then(|c| c.inferred_caps.get(&did)) {
                                cap_set.extend(inferred.iter().cloned());
                            }
                            requires_caps = cap_set.into_iter().collect();
                            mutates = f.params.iter().any(|p| p.is_self && p.mode == ParamMode::Mut);
                            consumes = f.params.iter().any(|p| p.is_self && p.mode == ParamMode::Take);
                            if detail.is_none() {
                                detail = Some(format_fn_detail(f));
                            }
                        }
                    }
                }
                if !is_user_sym && requires_caps.is_empty() {
                    let b_hits = query_builtins(&format!(".{}", item.label));
                    if let Some(entry) = b_hits.first() {
                        if !entry.cap.is_empty() {
                            requires_caps.push(entry.cap.to_owned());
                        }
                        mutates |= entry.mutates;
                        consumes |= entry.consumes;
                    }
                }
                let missing_caps: Vec<String> = requires_caps
                    .iter()
                    .filter(|c| !avail_set.contains(c.as_str()))
                    .cloned()
                    .collect();
                let blocked_reason = if is_gpu && !requires_caps.is_empty() {
                    Some("capabilities are forbidden inside `@gpu` kernels".to_owned())
                } else if !missing_caps.is_empty() {
                    Some(format!("missing `uses {{ {} }}`", missing_caps.join(", ")))
                } else {
                    None
                };
                let alloc_warning = (is_no_alloc && matches!(item.label.as_str(), "push" | "insert" | "to_string" | "clone"))
                    .then(|| "may allocate inside `@no_alloc` function".to_owned());
                let callable_now = blocked_reason.is_none();
                NextCallInfo {
                    label: item.label,
                    kind: item.kind,
                    detail,
                    requires_caps,
                    missing_caps,
                    callable_now,
                    mutates,
                    consumes,
                    alloc_warning,
                    blocked_reason,
                }
            })
            .collect();
        calls.sort_unstable_by(|a, b| (!a.callable_now).cmp(&(!b.callable_now)).then_with(|| a.label.cmp(&b.label)));
        LegalNextCalls {
            enclosing_fn: enclosing.map(|f| f.name.clone()),
            available_caps,
            is_no_alloc,
            is_gpu,
            calls,
        }
    }

    /// Returns the ownership/borrow provenance chain for the symbol at `offset`.
    pub fn owner_chain(&self, file: FileId, offset: u32) -> Option<OwnerChain> {
        let src = self.source(file)?;
        let hir = self.hir(file)?;
        let idx = self.file_index(file)?;
        let enclosing = find_enclosing_hir_fn(hir, offset);
        let return_from = enclosing
            .and_then(|f| f.return_from.as_ref())
            .map(|items| items.iter().map(|(n, _, _)| n.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let occ = occurrence_at_in_index(idx, offset)?;
        let symbol = src
            .get(occ.span.start as usize..occ.span.end as usize)
            .unwrap_or("")
            .to_owned();
        let mut chain = Vec::new();
        if let Some(f) = enclosing {
            chain.push(format!("fn:{}", f.name));
        }
        if let Some(lid) = occ.target_local {
            let info = hir.local(lid)?;
            let param = enclosing.and_then(|f| f.params.iter().find(|p| p.local == lid));
            let mode = match (param, info.is_mut) {
                (Some(p), _) => param_mode_str(p.mode).to_owned(),
                (None, true) => "let mut".to_owned(),
                (None, false) => "let".to_owned(),
            };
            let from_sources = param.map(|p| p.from_sources.clone()).unwrap_or_default();
            for src_name in &from_sources {
                chain.push(format!("from:{src_name}"));
            }
            chain.push(format!("{mode}:{symbol}"));
            return Some(OwnerChain {
                enclosing_fn: enclosing.map(|f| f.name.clone()),
                symbol,
                mode,
                is_mut: info.is_mut,
                is_copy: false,
                is_linear: false,
                is_world: false,
                from_sources,
                return_from,
                owner_span: Some(info.span),
                chain,
            });
        }
        let did = occ.target_def?;
        let mut is_copy = false;
        let mut is_linear = false;
        let mut is_world = false;
        if let Some(s) = hir.structs.get(&did) {
            is_copy = s.attrs.is_copy;
            is_linear = s.attrs.is_linear;
            is_world = s.attrs.is_world;
        } else if let Some(e) = hir.enums.get(&did) {
            is_copy = e.attrs.is_copy;
            is_linear = e.attrs.is_linear;
        }
        chain.push(format!("item:{symbol}"));
        Some(OwnerChain {
            enclosing_fn: enclosing.map(|f| f.name.clone()),
            symbol,
            mode: "item".to_owned(),
            is_mut: false,
            is_copy,
            is_linear,
            is_world,
            from_sources: Vec::new(),
            return_from,
            owner_span: Some(occ.target_span),
            chain,
        })
    }

    /// Traces transitive call paths from functions in `file` (or enclosing `offset`) to required capabilities.
    pub fn capability_paths(&self, file: FileId, offset: Option<u32>) -> Vec<CapabilityPath> {
        let Some(hir) = self.hir(file) else {
            return Vec::new();
        };
        let Some(idx) = self.file_index(file) else {
            return Vec::new();
        };
        let check = self.check_result(file);
        let linked = self.linked_entry(file);

        let mut direct_caps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut declared_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut inferred_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for f in hir.fns.values() {
            if hir.is_std_def(f.def_id) {
                continue;
            }
            let key = format!("fn:{}", f.name);
            declared_map.insert(f.name.clone(), f.needs.iter().cloned().collect());
            let mut inf = BTreeSet::new();
            if let Some(ref le) = linked {
                if let Some(cs) = le.inferred_caps.get(&(f.span.start, f.span.end)) {
                    inf.extend(cs.iter().cloned());
                }
            } else if let Some(cs) = check.and_then(|c| c.inferred_caps.get(&f.def_id)) {
                inf.extend(cs.iter().cloned());
            }
            inferred_map.insert(f.name.clone(), inf);
            let mut body_caps = BTreeSet::new();
            if let Some(body) = &f.body {
                collect_direct_caps_in_block(body, &mut body_caps);
            }
            direct_caps.insert(key, body_caps);
        }

        let roots: Vec<&HirFn> = if let Some(off) = offset {
            find_enclosing_hir_fn(hir, off).into_iter().collect()
        } else {
            let mut fns: Vec<&HirFn> = hir
                .fns
                .values()
                .filter(|f| !hir.is_std_def(f.def_id))
                .collect();
            fns.sort_unstable_by_key(|f| (f.span.start, f.def_id.0));
            fns
        };

        let mut out = Vec::new();
        for root in roots {
            let root_key = format!("fn:{}", root.name);
            let decl = declared_map.get(&root.name);
            let inf = inferred_map.get(&root.name);
            let mut all_caps: BTreeSet<String> = BTreeSet::new();
            if let Some(d) = decl {
                all_caps.extend(d.iter().cloned());
            }
            if let Some(i) = inf {
                all_caps.extend(i.iter().cloned());
            }
            if let Some(dc) = direct_caps.get(&root_key) {
                all_caps.extend(dc.iter().cloned());
            }
            for cap in all_caps {
                let declared = decl.is_some_and(|s| s.contains(&cap));
                let missing = !declared;
                let path = bfs_cap_path(&root_key, &cap, &idx.deps, &direct_caps)
                    .unwrap_or_else(|| vec![root.name.clone(), format!("[{cap}]")]);
                out.push(CapabilityPath {
                    function: root.name.clone(),
                    grant_hint: cap_grant_hint(&cap),
                    capability: cap,
                    declared,
                    missing,
                    path,
                });
            }
        }
        out
    }

    /// Computes minimal rebuild callers and relevant tests for `file`.
    pub fn minimal_rebuild_and_tests(
        &self,
        file: FileId,
        changed_keys: Option<&BTreeSet<String>>,
    ) -> MinimalRebuildInfo {
        let all_tests = self.all_tests(file);
        let (direct_callers, affected_tests) = match (self.file_index(file), changed_keys) {
            (Some(idx), Some(keys)) if !keys.is_empty() => (
                idx.direct_callers_of(keys).into_iter().collect(),
                idx.affected_tests_for(keys),
            ),
            _ => (Vec::new(), all_tests.clone()),
        };
        let dependent_packages = self
            .workspace()
            .zip(self.file_path(file))
            .and_then(|(ws, path)| {
                let pkg = ws.path_to_pkg.get(path)?;
                ws.rev_deps
                    .get(pkg)
                    .map(|deps| deps.iter().cloned().collect())
            })
            .unwrap_or_default();
        MinimalRebuildInfo {
            snapshot_digest: self.snapshot_digest(file),
            direct_callers,
            affected_tests,
            all_tests,
            dependent_packages,
        }
    }

    /// Computes affected callers and tests scoped to the declaration at `offset` when provided.
    pub fn minimal_rebuild_and_tests_at(
        &self,
        file: FileId,
        offset: Option<u32>,
    ) -> MinimalRebuildInfo {
        let changed = offset.and_then(|off| {
            let idx = self.file_index(file)?;
            let key = occurrence_at_in_index(idx, off)
                .filter(|o| !o.key.is_empty())
                .map(|o| o.key.clone())
                .or_else(|| {
                    let hir = self.hir(file)?;
                    let f = find_enclosing_hir_fn(hir, off)?;
                    Some(crate::hash::fn_key(hir, f))
                })?;
            let mut set = BTreeSet::new();
            set.insert(key);
            Some(set)
        });
        self.minimal_rebuild_and_tests(file, changed.as_ref())
    }

    /// Returns active call signature help at `offset`.
    pub fn signature_help(&self, file: FileId, offset: u32) -> Option<SignatureHelpInfo> {
        let src = self.source(file)?;
        let (callee, active_param) = find_active_call(src, offset)?;
        if let Some(hir) = self.hir(file) {
            let fn_match = hir
                .symbols
                .get(&callee)
                .and_then(|did| hir.fns.get(did))
                .or_else(|| {
                    callee.split_once('.').and_then(|(_, method)| {
                        hir.fns
                            .values()
                            .find(|f| !hir.is_std_def(f.def_id) && f.name == method)
                    })
                });
            if let Some(f) = fn_match {
                let params: Vec<SignatureParam> = f
                    .params
                    .iter()
                    .map(|p| {
                        let mode = param_mode_str(p.mode);
                        let ty = p.ty.as_ref().map_or_else(|| "Self".to_owned(), format_hir_ty);
                        let label = if p.mode == ParamMode::Read {
                            format!("{}: {ty}", p.name)
                        } else {
                            format!("{mode} {}: {ty}", p.name)
                        };
                        SignatureParam { label, mode }
                    })
                    .collect();
                return Some(SignatureHelpInfo {
                    label: format_fn_detail(f),
                    parameters: params,
                    active_parameter: active_param,
                    requires_caps: f.needs.clone(),
                });
            }
        }
        let hits = query_builtins(&callee);
        let entry = hits.first()?;
        let parameters = entry
            .params
            .iter()
            .map(|p| SignatureParam {
                label: (*p).to_owned(),
                mode: if p.starts_with("take ") {
                    "take"
                } else if p.starts_with("mut ") {
                    "mut"
                } else {
                    "read"
                },
            })
            .collect();
        Some(SignatureHelpInfo {
            label: entry.signature.to_owned(),
            parameters,
            active_parameter: active_param,
            requires_caps: if entry.cap.is_empty() {
                Vec::new()
            } else {
                vec![entry.cap.to_owned()]
            },
        })
    }

    /// Returns inline borrow and cost inlay hints overlapping `range`.
    pub fn inlay_hints(&self, file: FileId, range: Span) -> Vec<InlayHintInfo> {
        let mut hints = Vec::new();
        for lens in self.code_lenses_in_range(file, range) {
            hints.push(InlayHintInfo {
                offset: lens.span.start,
                label: lens.title,
                kind: InlayHintKind::Cost,
            });
        }
        if let Some(hir) = self.hir(file) {
            for f in hir.fns.values() {
                if hir.is_std_def(f.def_id) || f.span.end < range.start || f.span.start > range.end {
                    continue;
                }
                if let Some(body) = &f.body {
                    collect_borrow_hints_in_block(body, hir, range, &mut hints);
                }
            }
        }
        hints.sort_unstable_by_key(|h| (h.offset, h.kind as u8));
        hints
    }

    /// Compiles the candidate produced by applying `suggestion` to `file` and returns
    /// whether it strictly reduces error count without introducing new unrelated error codes.
    pub fn verify_fix_compiles(&self, file: FileId, suggestion: &Suggestion) -> bool {
        let Some(src) = self.source(file) else {
            return false;
        };
        if !suggestion.span.file.is_dummy() && suggestion.span.file != file {
            return false;
        }
        let target = self
            .workspace()
            .map(|ws| ws.target)
            .unwrap_or_default();
        let edition = self.hir(file).map(|h| h.edition).unwrap_or_default();
        let path = self.file_path(file).unwrap_or("buffer.slime");

        let before = self
            .linked_entry(file)
            .map(|le| le.diagnostics)
            .unwrap_or_else(|| {
                let mut d = self.diagnostics(file);
                d.extend(self.cross_pkg_diagnostics_for_file(file));
                d
            });
        let before_errors = before.iter().filter(|d| d.is_error()).count();
        if before_errors == 0 {
            return false;
        }
        let before_codes: BTreeSet<Option<&str>> = before
            .iter()
            .filter(|d| d.is_error())
            .map(|d| d.code.map(slime_diagnostics::ErrorCode::as_str))
            .collect();
        let (candidate, applied) = apply_non_overlapping_edits(src, std::slice::from_ref(suggestion));
        if applied.is_empty() || candidate == src {
            return false;
        }
        let after = self
            .linked_entry_with_override(file, Some(candidate.as_str()))
            .map(|le| le.diagnostics)
            .unwrap_or_else(|| SlimeDb::check_once(path, &candidate, target, edition));
        let after_errors = after.iter().filter(|d| d.is_error()).count();
        let introduces_new_code = after
            .iter()
            .filter(|d| d.is_error())
            .any(|d| !before_codes.contains(&d.code.map(slime_diagnostics::ErrorCode::as_str)));
        if introduces_new_code {
            return false;
        }
        if before_errors == 1 {
            after_errors == 0
        } else {
            after_errors < before_errors
        }
    }

    fn resolve_cross_pkg_target(
        &self,
        ws: &crate::workspace::WorkspaceState,
        path: &str,
        file: FileId,
        ident: &str,
        _offset: u32,
    ) -> Option<(String, FileId, String)> {
        let pkg_name = ws.path_to_pkg.get(path)?;
        let pkg = ws.packages.get(pkg_name)?;
        // Case 1: cursor is on an imported symbol inside `pkg`.
        for imp in &pkg.imports {
            if imp.alias == ident || imp.item == "*" {
                let dep_alias = imp.path.first()?;
                let dep_canon = pkg.deps.get(dep_alias)?;
                let dep = ws.packages.get(dep_canon)?;
                let real_name = if imp.item == "*" { ident } else { &imp.item };
                if dep.public_items.contains(real_name) {
                    let dep_key = canonical_path_string(&dep.entry_file);
                    let dep_fid = self.file_id(&dep_key)?;
                    return Some((dep_canon.clone(), dep_fid, real_name.to_owned()));
                }
            }
        }
        // Case 2: cursor is on a public definition in `pkg` itself.
        if pkg.public_items.contains(ident) {
            return Some((pkg_name.clone(), file, ident.to_owned()));
        }
        None
    }
}

fn canonical_path_string(path: &std::path::Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn span_contains(span: Span, offset: u32) -> bool {
    if span.is_empty() {
        span.start == offset
    } else {
        span.start <= offset && offset < span.end
    }
}

fn occurrence_at_in_index(idx: &FileIndex, offset: u32) -> Option<&SymbolOccurrence> {
    idx.occurrence_at_fast(offset)
}

fn collect_ws_symbols(
    sym: &DocumentSymbol,
    container: Option<&str>,
    file: FileId,
    path: &str,
    needle_lower: &str,
    out: &mut Vec<(u8, WorkspaceSymbolInfo)>,
) {
    let name_lower = sym.name.to_ascii_lowercase();
    let rank = if needle_lower.is_empty() || name_lower == needle_lower {
        Some(0)
    } else if name_lower.starts_with(needle_lower) {
        Some(1)
    } else if name_lower.contains(needle_lower) {
        Some(2)
    } else {
        None
    };
    if let Some(r) = rank {
        out.push((
            r,
            WorkspaceSymbolInfo {
                name: sym.name.clone(),
                container_name: container.map(str::to_owned),
                kind: sym.kind,
                file,
                path: path.to_owned(),
                span: sym.selection_span,
                detail: sym.detail.clone(),
            },
        ));
    }
    for child in &sym.children {
        collect_ws_symbols(child, Some(&sym.name), file, path, needle_lower, out);
    }
}

fn def_name_for_occ<'a>(hir: &'a HirModule, occ: &'a SymbolOccurrence) -> Option<&'a str> {
    if let Some(lid) = occ.target_local {
        if let Some(info) = hir.local(lid) {
            return Some(info.name.as_str());
        }
    }
    if let Some(did) = occ.target_def {
        if let Some(info) = hir.def(did) {
            return Some(info.name.as_str());
        }
    }
    occ.key.rsplit([':', '.']).find(|s| !s.is_empty())
}

fn narrow_item_span_to_ident(
    src: &str,
    edition: slime_syntax::Edition,
    span: Span,
    name: &str,
    is_local: bool,
) -> Option<Span> {
    let text = src.get(span.start as usize..span.end as usize)?;
    if text == name && is_single_ident(text, edition) {
        return Some(span);
    }
    let lexed = slime_syntax::lex_with_edition(FileId::DUMMY, text, edition);
    let mut after_decl_kw = false;
    for tok in &lexed.tokens {
        match &tok.kind {
            TokenKind::Fn
            | TokenKind::Struct
            | TokenKind::Enum
            | TokenKind::Trait
            | TokenKind::Type
            | TokenKind::Const
            | TokenKind::Mod
            | TokenKind::Let => after_decl_kw = true,
            TokenKind::Mut | TokenKind::Take if is_local => after_decl_kw = true,
            TokenKind::Ident(s) if s == "capability" || s == "effect" => after_decl_kw = true,
            TokenKind::Ident(s) if (after_decl_kw || is_local) && s == name => {
                return Some(Span::new(
                    span.file,
                    span.start.checked_add(tok.span.start)?,
                    span.start.checked_add(tok.span.end)?,
                ));
            }
            TokenKind::Ident(_) => after_decl_kw = false,
            _ => {}
        }
    }
    None
}

fn is_single_ident(text: &str, edition: slime_syntax::Edition) -> bool {
    let lexed = slime_syntax::lex_with_edition(FileId::DUMMY, text, edition);
    if lexed.diagnostics.has_errors() {
        return false;
    }
    matches!(
        lexed.tokens.as_slice(),
        [first, last]
            if matches!(&first.kind, TokenKind::Ident(s) if s == text)
                && last.kind == TokenKind::Eof
    )
}

fn ident_at_offset_str(src: &str, offset: u32) -> Option<String> {
    let bytes = src.as_bytes();
    let mut i = (offset as usize).min(bytes.len());
    if i == bytes.len() && i > 0 {
        i -= 1;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if !is_id(*bytes.get(i)?) {
        if i > 0 && is_id(bytes[i - 1]) {
            i -= 1;
        } else {
            return None;
        }
    }
    let mut start = i;
    while start > 0 && is_id(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = i + 1;
    while end < bytes.len() && is_id(bytes[end]) {
        end += 1;
    }
    src.get(start..end).map(str::to_owned)
}

fn find_enclosing_hir_fn(hir: &HirModule, offset: u32) -> Option<&HirFn> {
    hir.fns
        .values()
        .filter(|f| !hir.is_std_def(f.def_id) && f.span.start <= offset && offset <= f.span.end)
        .min_by_key(|f| f.span.len())
}

fn param_mode_str(mode: ParamMode) -> &'static str {
    match mode {
        ParamMode::Read => "read",
        ParamMode::Mut => "mut",
        ParamMode::Take => "take",
    }
}

fn format_hir_ty(ty: &HirType) -> String {
    match &ty.kind {
        HirTypeKind::Named { name, args, .. } if args.is_empty() => name.clone(),
        HirTypeKind::Named { name, args, .. } => format!(
            "{name}<{}>",
            args.iter().map(format_hir_ty).collect::<Vec<_>>().join(", ")
        ),
        HirTypeKind::Tuple(items) => format!(
            "({})",
            items.iter().map(format_hir_ty).collect::<Vec<_>>().join(", ")
        ),
        HirTypeKind::Array { elem, len: Some(len) } => {
            format!("[{}; {len}]", format_hir_ty(elem))
        }
        HirTypeKind::Array { elem, len: None } => format!("[{}; _]", format_hir_ty(elem)),
        HirTypeKind::Slice(elem) => format!("[{}]", format_hir_ty(elem)),
        HirTypeKind::Fn { params, ret, needs } => {
            let ps = params
                .iter()
                .map(|(m, t)| {
                    if *m == ParamMode::Read {
                        format_hir_ty(t)
                    } else {
                        format!("{} {}", param_mode_str(*m), format_hir_ty(t))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let uses = if needs.is_empty() {
                String::new()
            } else {
                format!(" uses {{ {} }}", needs.join(", "))
            };
            format!("fn({ps}) -> {}{uses}", format_hir_ty(ret))
        }
        HirTypeKind::Infer | HirTypeKind::Error => "_".to_owned(),
    }
}

fn format_fn_detail(f: &HirFn) -> String {
    let params = f
        .params
        .iter()
        .map(|p| {
            let ty = p.ty.as_ref().map_or_else(|| "Self".to_owned(), format_hir_ty);
            if p.mode == ParamMode::Read {
                format!("{}: {ty}", p.name)
            } else {
                format!("{} {}: {ty}", param_mode_str(p.mode), p.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let ret = f.ret.as_ref().map_or_else(|| "()".to_owned(), format_hir_ty);
    let uses = if f.needs.is_empty() {
        String::new()
    } else {
        format!(" uses {{ {} }}", f.needs.join(", "))
    };
    format!("fn {}({params}) -> {ret}{uses}", f.name)
}

fn find_call_type_args(
    hir: &HirModule,
    check: Option<&slime_check::CheckResult>,
    offset: u32,
) -> Vec<String> {
    let Some(check) = check else {
        return Vec::new();
    };
    let Some(f) = find_enclosing_hir_fn(hir, offset) else {
        return Vec::new();
    };
    let Some(body) = &f.body else {
        return Vec::new();
    };
    let mut best: Option<(usize, Vec<String>)> = None;
    walk_block_type_args(body, hir, check, offset, &mut best);
    best.map(|(_, args)| args).unwrap_or_default()
}

fn walk_block_type_args(
    block: &HirBlock,
    hir: &HirModule,
    check: &slime_check::CheckResult,
    offset: u32,
    best: &mut Option<(usize, Vec<String>)>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { init, .. } => walk_expr_type_args(init, hir, check, offset, best),
            HirStmtKind::Expr { expr, .. } => walk_expr_type_args(expr, hir, check, offset, best),
            HirStmtKind::Assign { value, .. } => walk_expr_type_args(value, hir, check, offset, best),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        walk_expr_type_args(tail, hir, check, offset, best);
    }
}

fn walk_expr_type_args(
    expr: &HirExpr,
    hir: &HirModule,
    check: &slime_check::CheckResult,
    offset: u32,
    best: &mut Option<(usize, Vec<String>)>,
) {
    if !span_contains(expr.span, offset) {
        return;
    }
    if let Some(args) = check.call_type_args.get(&expr.id) {
        if !args.is_empty() {
            let formatted: Vec<String> = args.iter().map(|t| t.display(hir)).collect();
            let width = expr.span.len();
            if best.as_ref().map_or(true, |(bw, _)| width < *bw) {
                *best = Some((width, formatted));
            }
        }
    }
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            walk_expr_type_args(callee, hir, check, offset, best);
            for a in args {
                walk_expr_type_args(&a.value, hir, check, offset, best);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            walk_expr_type_args(base, hir, check, offset, best);
            for a in args {
                walk_expr_type_args(&a.value, hir, check, offset, best);
            }
        }
        HirExprKind::Block(b) => walk_block_type_args(b, hir, check, offset, best),
        HirExprKind::If { cond, then_branch, else_branch } => {
            walk_expr_type_args(cond, hir, check, offset, best);
            walk_block_type_args(then_branch, hir, check, offset, best);
            if let Some(eb) = else_branch {
                walk_expr_type_args(eb, hir, check, offset, best);
            }
        }
        _ => {}
    }
}

fn collect_direct_caps_in_block(block: &HirBlock, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { init, .. } => collect_direct_caps_in_expr(init, out),
            HirStmtKind::Expr { expr, .. } => collect_direct_caps_in_expr(expr, out),
            HirStmtKind::Assign { value, .. } => collect_direct_caps_in_expr(value, out),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_direct_caps_in_expr(tail, out);
    }
}

fn collect_direct_caps_in_expr(expr: &HirExpr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Path { segments, .. } = &callee.kind {
                if segments.len() == 2 {
                    let query = format!("{}.{}", segments[0], segments[1]);
                    for entry in query_builtins(&query) {
                        if !entry.cap.is_empty() {
                            out.insert(entry.cap.to_owned());
                        }
                    }
                }
            }
            collect_direct_caps_in_expr(callee, out);
            for a in args {
                collect_direct_caps_in_expr(&a.value, out);
            }
        }
        HirExprKind::MethodCall { base, method, args, .. } => {
            if let HirExprKind::Path { segments, .. } = &base.kind {
                if let Some(first) = segments.first() {
                    for entry in query_builtins(&format!("{first}.{method}")) {
                        if !entry.cap.is_empty() {
                            out.insert(entry.cap.to_owned());
                        }
                    }
                }
            }
            collect_direct_caps_in_expr(base, out);
            for a in args {
                collect_direct_caps_in_expr(&a.value, out);
            }
        }
        HirExprKind::Block(b) => collect_direct_caps_in_block(b, out),
        HirExprKind::If { cond, then_branch, else_branch } => {
            collect_direct_caps_in_expr(cond, out);
            collect_direct_caps_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_direct_caps_in_expr(eb, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_direct_caps_in_expr(scrutinee, out);
            for arm in arms {
                collect_direct_caps_in_expr(&arm.body, out);
            }
        }
        HirExprKind::Loop { body: b, .. } => collect_direct_caps_in_block(b, out),
        HirExprKind::While { cond, body, .. } => {
            collect_direct_caps_in_expr(cond, out);
            collect_direct_caps_in_block(body, out);
        }
        HirExprKind::For { iter, body, .. } => {
            collect_direct_caps_in_expr(iter, out);
            collect_direct_caps_in_block(body, out);
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            collect_direct_caps_in_expr(lhs, out);
            collect_direct_caps_in_expr(rhs, out);
        }
        HirExprKind::Unary { expr: inner, .. }
        | HirExprKind::Return(Some(inner))
        | HirExprKind::Break { value: Some(inner), .. }
        | HirExprKind::Yield(inner)
        | HirExprKind::Field { base: inner, .. } => {
            collect_direct_caps_in_expr(inner, out);
        }
        HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
            for e in elems {
                collect_direct_caps_in_expr(e, out);
            }
        }
        _ => {}
    }
}

fn bfs_cap_path(
    root: &str,
    cap: &str,
    deps: &BTreeMap<String, BTreeSet<String>>,
    direct_caps: &BTreeMap<String, BTreeSet<String>>,
) -> Option<Vec<String>> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(root.to_owned());
    queue.push_back(vec![root.to_owned()]);
    while let Some(path) = queue.pop_front() {
        let cur = path.last()?;
        if direct_caps.get(cur).is_some_and(|cs| cs.contains(cap)) {
            let mut out: Vec<String> = path
                .into_iter()
                .map(|k| k.strip_prefix("fn:").unwrap_or(&k).to_owned())
                .collect();
            out.push(format!("[{cap}]"));
            return Some(out);
        }
        if let Some(nexts) = deps.get(cur) {
            for next in nexts {
                if next.starts_with("fn:") && visited.insert(next.clone()) {
                    let mut p = path.clone();
                    p.push(next.clone());
                    queue.push_back(p);
                }
            }
        }
    }
    None
}

fn find_active_call(src: &str, offset: u32) -> Option<(String, usize)> {
    let mut end = (offset as usize).min(src.len());
    while end > 0 && !src.is_char_boundary(end) {
        end -= 1;
    }
    let bytes = src.as_bytes();
    let mut stack: Vec<(Option<String>, usize)> = Vec::new();
    let mut i = 0usize;
    while i < end {
        if let Some(next) = slime_diagnostics::skip_non_code(&bytes[..end], i) {
            i = next.min(end);
            continue;
        }
        let b = bytes[i];
        match b {
            b'(' => {
                let mut name_end = i;
                while name_end > 0 && bytes[name_end - 1].is_ascii_whitespace() {
                    name_end -= 1;
                }
                let mut name_start = name_end;
                while name_start > 0
                    && (bytes[name_start - 1].is_ascii_alphanumeric()
                        || matches!(bytes[name_start - 1], b'_' | b'.'))
                {
                    name_start -= 1;
                }
                let callee = src
                    .get(name_start..name_end)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                stack.push((callee, 0));
            }
            b')' => {
                stack.pop();
            }
            b',' => {
                if let Some((_, commas)) = stack.last_mut() {
                    *commas += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack
        .into_iter()
        .rev()
        .find_map(|(callee, commas)| callee.map(|c| (c, commas)))
}

fn collect_borrow_hints_in_block(
    block: &HirBlock,
    hir: &HirModule,
    range: Span,
    out: &mut Vec<InlayHintInfo>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { init, .. } => collect_borrow_hints_in_expr(init, hir, range, out),
            HirStmtKind::Expr { expr, .. } => collect_borrow_hints_in_expr(expr, hir, range, out),
            HirStmtKind::Assign { value, .. } => collect_borrow_hints_in_expr(value, hir, range, out),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_borrow_hints_in_expr(tail, hir, range, out);
    }
}

fn collect_borrow_hints_in_expr(
    expr: &HirExpr,
    hir: &HirModule,
    range: Span,
    out: &mut Vec<InlayHintInfo>,
) {
    if expr.span.end < range.start || expr.span.start > range.end {
        return;
    }
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind {
                if let Some(f) = hir.fns.get(did) {
                    for (arg, param) in args.iter().zip(f.params.iter()) {
                        let label = match param.mode {
                            ParamMode::Mut => "mut ",
                            ParamMode::Take => "take ",
                            ParamMode::Read => continue,
                        };
                        if arg.value.span.start >= range.start && arg.value.span.start <= range.end {
                            out.push(InlayHintInfo {
                                offset: arg.value.span.start,
                                label: format!("{label}{}:", param.name),
                                kind: InlayHintKind::Borrow,
                            });
                        }
                    }
                }
            }
            for a in args {
                collect_borrow_hints_in_expr(&a.value, hir, range, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_borrow_hints_in_expr(base, hir, range, out);
            for a in args {
                collect_borrow_hints_in_expr(&a.value, hir, range, out);
            }
        }
        HirExprKind::Block(b) => collect_borrow_hints_in_block(b, hir, range, out),
        HirExprKind::If { cond, then_branch, else_branch } => {
            collect_borrow_hints_in_expr(cond, hir, range, out);
            collect_borrow_hints_in_block(then_branch, hir, range, out);
            if let Some(eb) = else_branch {
                collect_borrow_hints_in_expr(eb, hir, range, out);
            }
        }
        _ => {}
    }
}
