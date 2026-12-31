//! Semantic refactoring, API migration, type explanation, test-explorer, and profiler queries.
//!
//! All transformations operate over parsed AST (`syntax_ast`), resolved HIR (`hir`),
//! type checker facts (`check_result`), and lexer trivia so comments, doc links,
//! effects, and build identities outside the impact set are preserved faithfully.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use slime_check::CheckResult;
use slime_diagnostics::{apply_non_overlapping_edits, FileId, Span, Suggestion};
use slime_hir::{HirFn, HirModule, HirType, HirTypeKind, HirVariantKind};
use slime_syntax::ast::{
    self, Block, CallArg, ElseBranch, EnumPatPayload, Expr, ExprKind, Item, ItemKind,
    MatchArm, ParamMode, Path as AstPath, Pattern, PatternKind, Stmt, StmtKind, StructBody,
    TypeExpr, UseItem, UseSuffix, UseTree,
};
use slime_syntax::token::{TokenKind, TriviaKind};
use slime_syntax::{lex_with_edition, parse_ast_with_edition, Edition};

use crate::db::SlimeDb;
use crate::queries::std_source_map;

/// One validated, non-overlapping text edit inside a refactor plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefactorEdit {
    /// File receiving this edit.
    pub file: FileId,
    /// Path or URI of the edited file.
    pub path: String,
    /// Byte span replaced in `file`.
    pub span: Span,
    /// Expected text occupying `span` before the edit.
    pub expected_old_text: String,
    /// Replacement source text.
    pub new_text: String,
}

/// File-level creation or deletion emitted by module moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChangeKind {
    /// Create a new source file.
    Create,
    /// Delete an existing source file.
    Delete,
}

/// One file creation or deletion accompanying a [`RefactorPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Filesystem path to create or delete.
    pub path: String,
    /// Create or delete operation.
    pub kind: FileChangeKind,
    /// Full content for newly created files.
    pub content: String,
}

/// Complete previewed refactor or API migration plan with stale-edit guards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefactorPlan {
    /// Refactor kind slug.
    pub kind: String,
    /// Concise human-readable summary.
    pub summary: String,
    /// Ordered non-overlapping text edits.
    pub edits: Vec<RefactorEdit>,
    /// File creations or deletions required by the refactor.
    pub file_changes: Vec<FileChange>,
    /// Per-file SHA-256 digests recorded at planning time.
    pub file_sha256: BTreeMap<String, String>,
    /// Files modified, created, or deleted by this plan.
    pub impacted_files: Vec<String>,
    /// Workspace packages impacted by this plan.
    pub impacted_packages: Vec<String>,
    /// Workspace packages untouched by this plan.
    pub untouched_packages: Vec<String>,
    /// Build identities (`pub_iface_hash:body_hash`) for untouched packages.
    pub preserved_build_identities: BTreeMap<String, String>,
    /// Unified diff preview for humans and editors.
    pub preview_diff: String,
}

/// Structured explanation of why a symbol or expression has its inferred type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferredTypeExplanation {
    /// Display label of the symbol or expression.
    pub label: String,
    /// Resolved type string.
    pub type_str: String,
    /// Source span covered by the explanation.
    pub span: Span,
    /// Inference rule classification.
    pub rule: String,
    /// Ordered explanation steps.
    pub reasons: Vec<String>,
    /// Declared `uses { ... }` capabilities.
    pub declared_uses: Vec<String>,
    /// Inferred transitive capabilities.
    pub inferred_uses: Vec<String>,
    /// Passing or binding ownership mode.
    pub borrow_mode: String,
    /// True if the type carries `@copy`.
    pub is_copy: bool,
    /// True if the type carries `@linear`.
    pub is_linear: bool,
    /// True if the enclosing function carries `@no_alloc`.
    pub is_no_alloc: bool,
    /// MIR trap sites inside the enclosing function.
    pub traps: usize,
    /// MIR allocation sites inside the enclosing function.
    pub allocs: usize,
}

/// One declarative step inside a project-wide API migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationStep {
    /// Rename a symbol at `file:offset`.
    RenameSymbol {
        /// Target file.
        file: FileId,
        /// Byte offset of symbol or reference.
        offset: u32,
        /// Replacement identifier.
        new_name: String,
    },
    /// Rename an enum variant across constructors, patterns, and doc links.
    RenameEnumVariant {
        /// File declaring the enum.
        file: FileId,
        /// Enum name.
        enum_name: String,
        /// Existing variant name.
        old_variant: String,
        /// New variant name.
        new_variant: String,
    },
    /// Add a variant to an enum and update exhaustive matches across the workspace.
    AddEnumVariant {
        /// File declaring the enum.
        file: FileId,
        /// Enum name.
        enum_name: String,
        /// Variant declaration syntax.
        variant_decl: String,
        /// Match arm text inserted into exhaustive matches.
        default_arm: String,
    },
    /// Rename a struct field including shorthand literals and destructuring patterns.
    RenameField {
        /// File declaring the struct.
        file: FileId,
        /// Struct name.
        struct_name: String,
        /// Existing field name.
        old_field: String,
        /// New field name.
        new_field: String,
    },
    /// Move a function or generic method into another workspace package.
    MoveMethod {
        /// Source file containing the method.
        file: FileId,
        /// Byte offset inside the method.
        offset: u32,
        /// Destination package name.
        target_pkg: String,
        /// Optional destination type name for an `impl` block.
        target_type: Option<String>,
    },
    /// Rewrite calls to `old_fn` into `new_fn`, optionally reordering arguments.
    ReplaceCall {
        /// Old callee name or dotted path.
        old_fn: String,
        /// New callee name or dotted path.
        new_fn: String,
        /// Zero-based argument index permutation (empty preserves order).
        arg_order: Vec<usize>,
    },
}

/// One test item exposed to editors via the test explorer protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestExplorerEntry {
    /// Test display name.
    pub name: String,
    /// File containing the test.
    pub file: FileId,
    /// Source file path.
    pub path: String,
    /// One-based starting line number.
    pub line: usize,
    /// Full source span of the test item.
    pub span: Span,
    /// Declared capability requirements.
    pub needs: Vec<String>,
    /// True for quantified `forall` property tests.
    pub is_property: bool,
    /// True when a replay recording is attached.
    pub has_replay: bool,
}

/// Per-function profiler and cost summary exposed to editors and doc generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileFunctionSummary {
    /// Function name.
    pub fn_name: String,
    /// Source file path.
    pub path: String,
    /// One-based starting line number.
    pub line: usize,
    /// Full function source span.
    pub span: Span,
    /// MIR trap sites inside the function.
    pub traps: usize,
    /// MIR allocation sites inside the function.
    pub allocs: usize,
    /// True if annotated `@no_alloc`.
    pub is_no_alloc: bool,
    /// Optional `@gpu(...)` stage label.
    pub gpu_stage: Option<&'static str>,
    /// Static loop/recursion growth class.
    pub growth: &'static str,
    /// Declared capability requirements.
    pub needs: Vec<String>,
    /// Total source lines spanned by the function.
    pub line_count: usize,
    /// Maximum nested loop depth inside the function.
    pub max_nesting: usize,
}

/// Verifies every touched file digest before writing any byte, rolling back on write errors.
pub fn apply_refactor_plan_checked(
    plan: &RefactorPlan,
    expected_sha256: Option<&BTreeMap<String, String>>,
) -> Result<Vec<String>, String> {
    if let Some(exp) = expected_sha256 {
        for (path, want) in exp {
            let norm = want.to_ascii_lowercase();
            let got = plan
                .file_sha256
                .get(path)
                .ok_or_else(|| format!("expected hash for untouched/unknown file `{path}`"))?;
            if got != &norm {
                return Err(format!(
                    "stale editor state for `{path}`: expected sha256 {norm}, found {got}; refusing to apply"
                ));
            }
        }
    }

    let mut by_path: BTreeMap<String, Vec<Suggestion>> = BTreeMap::new();
    for e in &plan.edits {
        by_path
            .entry(e.path.clone())
            .or_default()
            .push(Suggestion::safe("refactor", e.span, e.new_text.clone()));
    }

    // Stage and validate every file against its recorded SHA-256 before writing anything.
    let mut backups: Vec<(String, Option<String>)> = Vec::new();
    let mut writes: Vec<(String, String)> = Vec::new();
    for (path, edits) in &by_path {
        let current = fs::read_to_string(path)
            .map_err(|e| format!("failed to read `{path}` before apply: {e}"))?;
        let actual = slime_pkg::sha256_hex(current.as_bytes());
        if plan.file_sha256.get(path) != Some(&actual) {
            return Err(format!(
                "stale text for `{path}`: file changed before apply (expected {:?}, found {actual}); refusing to write",
                plan.file_sha256.get(path)
            ));
        }
        let (rewritten, accepted) = apply_non_overlapping_edits(&current, edits);
        if accepted.len() != edits.len() {
            return Err(format!(
                "overlapping or out-of-bounds refactor edits in `{path}`; refusing to write"
            ));
        }
        backups.push((path.clone(), Some(current)));
        writes.push((path.clone(), rewritten));
    }

    let mut deletes: Vec<String> = Vec::new();
    for ch in &plan.file_changes {
        match ch.kind {
            FileChangeKind::Create => {
                if Path::new(&ch.path).exists() {
                    return Err(format!(
                        "refusing to overwrite existing file `{}` during create",
                        ch.path
                    ));
                }
                backups.push((ch.path.clone(), None));
                writes.push((ch.path.clone(), ch.content.clone()));
            }
            FileChangeKind::Delete => {
                let current = fs::read_to_string(&ch.path)
                    .map_err(|e| format!("failed to read `{}` before delete: {e}", ch.path))?;
                let actual = slime_pkg::sha256_hex(current.as_bytes());
                if plan.file_sha256.get(&ch.path) != Some(&actual) {
                    return Err(format!(
                        "stale text for `{}`: file changed before delete; refusing to apply",
                        ch.path
                    ));
                }
                backups.push((ch.path.clone(), Some(current)));
                deletes.push(ch.path.clone());
            }
        }
    }

    let mut written: Vec<String> = Vec::new();
    for (path, content) in &writes {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(parent) {
                    rollback_writes(&backups, &written);
                    return Err(format!("failed to create dir `{}`: {e}", parent.display()));
                }
            }
        }
        if let Err(e) = fs::write(path, content) {
            rollback_writes(&backups, &written);
            return Err(format!("failed to write `{path}`: {e}"));
        }
        written.push(path.clone());
    }
    for path in &deletes {
        if let Err(e) = fs::remove_file(path) {
            rollback_writes(&backups, &written);
            return Err(format!("failed to delete `{path}`: {e}"));
        }
        written.push(path.clone());
    }
    Ok(written)
}

fn rollback_writes(backups: &[(String, Option<String>)], touched: &[String]) {
    let touched_set: BTreeSet<&str> = touched.iter().map(String::as_str).collect();
    for (path, prev) in backups {
        if !touched_set.contains(path.as_str()) {
            continue;
        }
        match prev {
            Some(old) => {
                let _ = fs::write(path, old);
            }
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Renders a compact unified diff between `old` and `new` for editor/CLI previews.
pub fn render_unified_diff(path: &str, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_end = old_lines.len() - suffix;
    let new_end = new_lines.len() - suffix;
    let ctx_start = prefix.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_lines.len());
    let new_ctx_end = (new_end + 2).min(new_lines.len());
    let mut out = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_ctx_end - ctx_start,
        ctx_start + 1,
        new_ctx_end - ctx_start
    );
    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[prefix..old_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..new_end] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Finds exact backticked identifier/qualified-link edits inside `///` and `//!` doc comments.
///
/// Scans doc lines directly in O(doc lines) instead of re-lexing the entire file so
/// renames stay sub-50ms even on million-line files. Ordinary comments and plain prose
/// outside backticks are left untouched.
pub(crate) fn doc_link_edits(
    src: &str,
    file: FileId,
    _edition: Edition,
    old_name: &str,
    new_name: &str,
    owner: Option<&str>,
) -> Vec<(Span, String)> {
    let mut edits = Vec::new();
    if !src.contains(old_name) || (!src.contains("///") && !src.contains("//!")) {
        return edits;
    }
    let mut offset = 0usize;
    for raw_line in src.split('\n') {
        let line_start = offset;
        offset += raw_line.len() + 1;
        let trimmed = raw_line.trim_start();
        if !(trimmed.starts_with("///") || trimmed.starts_with("//!")) {
            continue;
        }
        if !raw_line.contains(old_name) || !raw_line.contains('`') {
            continue;
        }
        let bytes = raw_line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                if let Some(rel_end) = raw_line[i + 1..].find('`') {
                    let inner_start = i + 1;
                    let inner_end = inner_start + rel_end;
                    let inner = &raw_line[inner_start..inner_end];
                    let matched_span = match owner {
                        Some(ow) => {
                            let qual = format!("{ow}.{old_name}");
                            if inner == qual {
                                let off = inner_start + ow.len() + 1;
                                Some((off, off + old_name.len()))
                            } else {
                                None
                            }
                        }
                        None if inner == old_name => Some((inner_start, inner_end)),
                        None => None,
                    };
                    if let Some((s, e)) = matched_span {
                        edits.push((
                            Span::new(file, (line_start + s) as u32, (line_start + e) as u32),
                            new_name.to_owned(),
                        ));
                    }
                    i = inner_end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    edits
}

/// Replaces `old_owner.old_name` doc links with `new_owner.new_name` inside doc comments.
fn rewrite_qualified_doc_links(
    src: &str,
    file: FileId,
    _edition: Edition,
    old_qual: &str,
    new_qual: &str,
) -> Vec<(Span, String)> {
    let mut edits = Vec::new();
    if !src.contains(old_qual) || (!src.contains("///") && !src.contains("//!")) {
        return edits;
    }
    let mut offset = 0usize;
    for raw_line in src.split('\n') {
        let line_start = offset;
        offset += raw_line.len() + 1;
        let trimmed = raw_line.trim_start();
        if !(trimmed.starts_with("///") || trimmed.starts_with("//!")) {
            continue;
        }
        if !raw_line.contains(old_qual) || !raw_line.contains('`') {
            continue;
        }
        let bytes = raw_line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                if let Some(rel_end) = raw_line[i + 1..].find('`') {
                    let s = i + 1;
                    let e = s + rel_end;
                    if &raw_line[s..e] == old_qual {
                        edits.push((
                            Span::new(file, (line_start + s) as u32, (line_start + e) as u32),
                            new_qual.to_owned(),
                        ));
                    }
                    i = e + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    edits
}

/// Finds a struct field declaration at `offset` -> `(struct_name, field_name)`.
pub(crate) fn field_decl_at(ast: &ast::Module, offset: u32) -> Option<(String, String, Span)> {
    for item in &ast.items {
        if let ItemKind::Struct(s) = &item.kind {
            if let StructBody::Named(fields) = &s.body {
                for f in fields {
                    if span_contains(f.name.span, offset) {
                        return Some((s.name.name.clone(), f.name.name.clone(), f.name.span));
                    }
                }
            }
        }
    }
    None
}

/// Finds an enum variant declaration at `offset` -> `(enum_name, variant_name)`.
pub(crate) fn variant_decl_at(ast: &ast::Module, offset: u32) -> Option<(String, String, Span)> {
    for item in &ast.items {
        if let ItemKind::Enum(e) = &item.kind {
            for v in &e.variants {
                if span_contains(v.name.span, offset) {
                    return Some((e.name.name.clone(), v.name.name.clone(), v.name.span));
                }
            }
        }
    }
    None
}

impl SlimeDb {
    fn finalize_plan(
        &self,
        kind: &str,
        summary: String,
        mut edits: Vec<RefactorEdit>,
        file_changes: Vec<FileChange>,
    ) -> RefactorPlan {
        edits.sort_unstable_by_key(|e| (e.file.0, e.span.start, e.span.end));
        edits.dedup_by(|a, b| {
            a.file == b.file && a.span == b.span && a.new_text == b.new_text
        });
        let mut file_sha256 = BTreeMap::new();
        let mut impacted_files_set = BTreeSet::new();
        let mut by_file: BTreeMap<FileId, (String, Vec<Suggestion>)> = BTreeMap::new();
        for e in &edits {
            impacted_files_set.insert(e.path.clone());
            if let Some(src) = self.source(e.file) {
                file_sha256
                    .entry(e.path.clone())
                    .or_insert_with(|| slime_pkg::sha256_hex(src.as_bytes()));
            }
            by_file
                .entry(e.file)
                .or_insert_with(|| (e.path.clone(), Vec::new()))
                .1
                .push(Suggestion::safe(kind, e.span, e.new_text.clone()));
        }
        let mut preview_diff = String::new();
        for (fid, (path, f_edits)) in by_file {
            if let Some(old) = self.source(fid) {
                let (new, _) = apply_non_overlapping_edits(old, &f_edits);
                preview_diff.push_str(&render_unified_diff(&path, old, &new));
            }
        }
        for ch in &file_changes {
            impacted_files_set.insert(ch.path.clone());
            match ch.kind {
                FileChangeKind::Create => {
                    preview_diff.push_str(&render_unified_diff(&ch.path, "", &ch.content));
                }
                FileChangeKind::Delete => {
                    if let Ok(old) = fs::read_to_string(&ch.path) {
                        file_sha256
                            .entry(ch.path.clone())
                            .or_insert_with(|| slime_pkg::sha256_hex(old.as_bytes()));
                        preview_diff.push_str(&render_unified_diff(&ch.path, &old, ""));
                    }
                }
            }
        }
        let mut impacted_packages = Vec::new();
        let mut untouched_packages = Vec::new();
        let mut preserved_build_identities = BTreeMap::new();
        if let Some(ws) = self.workspace() {
            for (pkg_name, pkg) in &ws.packages {
                let key = pkg.entry_file.to_string_lossy().into_owned();
                let canon_key = fs::canonicalize(&pkg.entry_file)
                    .unwrap_or_else(|_| pkg.entry_file.clone())
                    .to_string_lossy()
                    .into_owned();
                let hit = impacted_files_set.contains(&key) || impacted_files_set.contains(&canon_key);
                if hit {
                    impacted_packages.push(pkg_name.clone());
                } else {
                    untouched_packages.push(pkg_name.clone());
                    preserved_build_identities.insert(
                        pkg_name.clone(),
                        format!("{}:{}", pkg.pub_iface_hash.0, pkg.body_hash.0),
                    );
                }
            }
        }
        RefactorPlan {
            kind: kind.to_owned(),
            summary,
            edits,
            file_changes,
            file_sha256,
            impacted_files: impacted_files_set.into_iter().collect(),
            impacted_packages,
            untouched_packages,
            preserved_build_identities,
            preview_diff,
        }
    }

    fn push_raw_edit(
        &self,
        edits: &mut Vec<RefactorEdit>,
        file: FileId,
        span: Span,
        new_text: String,
    ) {
        let Some(src) = self.source(file) else {
            return;
        };
        let Some(old) = src.get(span.start as usize..span.end as usize) else {
            return;
        };
        let path = self.file_path(file).unwrap_or("").to_owned();
        edits.push(RefactorEdit {
            file,
            path,
            span,
            expected_old_text: old.to_owned(),
            new_text,
        });
    }

    fn files_to_scan(&self, primary: FileId) -> Vec<FileId> {
        let mut out = vec![primary];
        if self.workspace().is_some() {
            for sf in self.source_map().files() {
                let fid = sf.id();
                if fid != primary && !fid.is_dummy() && std_source_map().get(fid).is_none() {
                    out.push(fid);
                }
            }
        }
        out
    }

    /// Renames a struct field across declaration, reads/writes, literals (including shorthand),
    /// destructuring patterns (including shorthand), doc links, and workspace consumers.
    pub fn plan_rename_field(
        &self,
        decl_file: FileId,
        struct_name: &str,
        old_field: &str,
        new_field: &str,
    ) -> Result<RefactorPlan, String> {
        let edition = self.hir(decl_file).map(|h| h.edition).unwrap_or_default();
        if !is_valid_ident(new_field, edition) {
            return Err(format!("`{new_field}` is not a valid Slime identifier"));
        }
        if new_field == old_field {
            return Err("new field name matches existing name".to_owned());
        }
        let decl_hir = self.hir(decl_file).ok_or("declaration file not indexed")?;
        let target_struct = decl_hir
            .structs
            .values()
            .find(|s| !decl_hir.is_std_def(s.def_id) && s.name == struct_name)
            .ok_or_else(|| format!("struct `{struct_name}` not found"))?;
        if !target_struct.fields.iter().any(|f| f.name == old_field) {
            return Err(format!("field `{struct_name}.{old_field}` not found"));
        }
        if target_struct.fields.iter().any(|f| f.name == new_field) {
            return Err(format!(
                "rename collides with existing field `{struct_name}.{new_field}`"
            ));
        }

        let mut edits = Vec::new();
        for fid in self.files_to_scan(decl_file) {
            let Some(src) = self.source(fid) else {
                continue;
            };
            if !src.contains(old_field) {
                continue;
            }
            let Some(ast) = self.syntax_ast(fid) else {
                continue;
            };
            let check = self.check_result(fid);
            let hir = self.hir(fid);
            let f_ed = hir.map_or(edition, |h| h.edition);
            for item in &ast.items {
                if let ItemKind::Struct(s) = &item.kind {
                    if fid == decl_file && s.name.name == struct_name {
                        if let StructBody::Named(fields) = &s.body {
                            for f in fields {
                                if f.name.name == old_field {
                                    self.push_raw_edit(
                                        &mut edits,
                                        fid,
                                        f.name.span,
                                        new_field.to_owned(),
                                    );
                                }
                            }
                        }
                    }
                }
                collect_field_edits_in_item(
                    item,
                    struct_name,
                    old_field,
                    new_field,
                    hir,
                    check,
                    &mut |sp, repl| self.push_raw_edit(&mut edits, fid, sp, repl),
                );
            }
            for (sp, repl) in doc_link_edits(src, fid, f_ed, old_field, new_field, Some(struct_name)) {
                self.push_raw_edit(&mut edits, fid, sp, repl);
            }
        }
        if edits.is_empty() {
            return Err(format!("no editable occurrences for `{struct_name}.{old_field}`"));
        }
        Ok(self.finalize_plan(
            "rename-field",
            format!("Rename field `{struct_name}.{old_field}` to `{new_field}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Renames an enum variant across declaration, qualified constructors, match patterns,
    /// doc links, and workspace consumers.
    pub fn plan_rename_enum_variant(
        &self,
        decl_file: FileId,
        enum_name: &str,
        old_variant: &str,
        new_variant: &str,
    ) -> Result<RefactorPlan, String> {
        let edition = self.hir(decl_file).map(|h| h.edition).unwrap_or_default();
        if !is_valid_ident(new_variant, edition) {
            return Err(format!("`{new_variant}` is not a valid Slime identifier"));
        }
        if new_variant == old_variant {
            return Err("new variant name matches existing name".to_owned());
        }
        let decl_hir = self.hir(decl_file).ok_or("declaration file not indexed")?;
        let target_enum = decl_hir
            .enums
            .values()
            .find(|e| !decl_hir.is_std_def(e.def_id) && e.name == enum_name)
            .ok_or_else(|| format!("enum `{enum_name}` not found"))?;
        if !target_enum.variants.iter().any(|v| v.name == old_variant) {
            return Err(format!("variant `{enum_name}.{old_variant}` not found"));
        }
        if target_enum.variants.iter().any(|v| v.name == new_variant) {
            return Err(format!(
                "rename collides with existing variant `{enum_name}.{new_variant}`"
            ));
        }

        let mut edits = Vec::new();
        for fid in self.files_to_scan(decl_file) {
            let Some(src) = self.source(fid) else {
                continue;
            };
            if !src.contains(old_variant) {
                continue;
            }
            let Some(ast) = self.syntax_ast(fid) else {
                continue;
            };
            let check = self.check_result(fid);
            let hir = self.hir(fid);
            let f_ed = hir.map_or(edition, |h| h.edition);
            for item in &ast.items {
                if let ItemKind::Enum(e) = &item.kind {
                    if fid == decl_file && e.name.name == enum_name {
                        for v in &e.variants {
                            if v.name.name == old_variant {
                                self.push_raw_edit(
                                    &mut edits,
                                    fid,
                                    v.name.span,
                                    new_variant.to_owned(),
                                );
                            }
                        }
                    }
                }
                collect_variant_edits_in_item(
                    item,
                    enum_name,
                    old_variant,
                    new_variant,
                    hir,
                    check,
                    &mut |sp, repl| self.push_raw_edit(&mut edits, fid, sp, repl),
                );
            }
            for (sp, repl) in doc_link_edits(src, fid, f_ed, old_variant, new_variant, Some(enum_name)) {
                self.push_raw_edit(&mut edits, fid, sp, repl);
            }
        }
        if edits.is_empty() {
            return Err(format!("no editable occurrences for `{enum_name}.{old_variant}`"));
        }
        Ok(self.finalize_plan(
            "rename-enum-variant",
            format!("Rename variant `{enum_name}.{old_variant}` to `{new_variant}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Extracts the selected expression or statement sequence into a new function.
    pub fn plan_extract_function(
        &self,
        file: FileId,
        start: u32,
        end: u32,
        new_name: &str,
    ) -> Result<RefactorPlan, String> {
        let src = self.source(file).ok_or("source missing")?;
        let hir = self.hir(file).ok_or("file not indexed")?;
        if !is_valid_ident(new_name, hir.edition) {
            return Err(format!("`{new_name}` is not a valid Slime identifier"));
        }
        if hir.symbols.contains_key(new_name) {
            return Err(format!("symbol `{new_name}` already exists"));
        }
        let ast = self.syntax_ast(file).ok_or("AST unavailable")?;
        let (start, end) = (start.min(end), start.max(end));
        let sel = src
            .get(start as usize..end as usize)
            .ok_or("selection outside UTF-8 bounds")?
            .trim();
        if sel.is_empty() {
            return Err("selection is empty".to_owned());
        }
        let enclosing_item = ast
            .items
            .iter()
            .find(|it| {
                matches!(it.kind, ItemKind::Fn(_))
                    && it.span.start <= start
                    && end <= it.span.end
            })
            .ok_or("selection must lie inside a top-level function")?;
        let ItemKind::Fn(enclosing_ast_fn) = &enclosing_item.kind else {
            return Err("enclosing item is not a function".to_owned());
        };
        let enclosing_hir_fn = hir
            .fns
            .values()
            .find(|f| !hir.is_std_def(f.def_id) && f.name == enclosing_ast_fn.name.name)
            .ok_or("enclosing HIR function not found")?;
        let body = enclosing_ast_fn
            .body
            .as_ref()
            .ok_or("enclosing function has no body")?;

        // Refuse selections containing escaping control flow.
        let sel_lex = lex_with_edition(file, sel, hir.edition);
        for tok in &sel_lex.tokens {
            if matches!(
                tok.kind,
                TokenKind::Return | TokenKind::Break | TokenKind::Continue
            ) {
                return Err(
                    "cannot extract selection containing `return`, `break`, or `continue`".to_owned(),
                );
            }
        }

        // Determine whether selection matches a contiguous statement slice or single expression.
        let matching_stmts: Vec<&Stmt> = body
            .stmts
            .iter()
            .filter(|s| s.span.start >= start && s.span.end <= end)
            .collect();
        let is_expr_selection = matching_stmts.is_empty()
            || (matching_stmts.len() == 1
                && matches!(matching_stmts[0].kind, StmtKind::Expr { has_semi: false, .. }));
        let (replace_span, return_ty_str, extracted_body, trailing_indent) = if !is_expr_selection
            && !matching_stmts.is_empty()
        {
            let first = matching_stmts[0].span.start;
            let last = matching_stmts[matching_stmts.len() - 1].span.end;
            let body_slice = src.get(first as usize..last as usize).ok_or("bad stmt span")?;
            let indent = line_indent_at(src, first as usize);
            (Span::new(file, first, last), "()".to_owned(), body_slice.to_owned(), indent)
        } else {
            let trimmed_start = start as usize
                + src[start as usize..end as usize]
                    .find(|c: char| !c.is_whitespace())
                    .unwrap_or(0);
            let trimmed_end = trimmed_start + sel.len();
            let ret_ty = self
                .check_result(file)
                .and_then(|c| {
                    find_expr_type_exact(enclosing_hir_fn, hir, c, trimmed_start as u32, trimmed_end as u32)
                })
                .unwrap_or_else(|| "i32".to_owned());
            let indent = line_indent_at(src, trimmed_start);
            (
                Span::new(file, trimmed_start as u32, trimmed_end as u32),
                ret_ty,
                sel.to_owned(),
                indent,
            )
        };

        // Compute free local inputs referenced in selection and declared before `replace_span.start`.
        let mut declared_before: BTreeMap<String, (String, ParamMode)> = BTreeMap::new();
        for p in &enclosing_hir_fn.params {
            let ty_str = p.ty.as_ref().map_or_else(|| "i32".to_owned(), format_hir_ty);
            declared_before.insert(p.name.clone(), (ty_str, p.mode));
        }
        for id in enclosing_hir_fn.local_ids.clone() {
            if let Some(info) = hir.local(slime_hir::LocalId(id)) {
                if info.span.start < replace_span.start && !declared_before.contains_key(&info.name) {
                    let ty_str = self
                        .check_result(file)
                        .and_then(|c| {
                            enclosing_hir_fn
                                .body
                                .as_ref()
                                .and_then(|b| find_local_type_in_block(b, slime_hir::LocalId(id), hir, c))
                        })
                        .unwrap_or_else(|| "i32".to_owned());
                    declared_before.insert(info.name.clone(), (ty_str, ParamMode::Read));
                }
            }
        }

        let sel_tokens = lex_with_edition(file, &extracted_body, hir.edition).tokens;
        let mut free_vars: Vec<(String, String, ParamMode)> = Vec::new();
        let mut seen_vars = BTreeSet::new();
        for (i, tok) in sel_tokens.iter().enumerate() {
            if let TokenKind::Ident(name) = &tok.kind {
                if i > 0 && sel_tokens[i - 1].kind == TokenKind::Dot {
                    continue;
                }
                if let Some((ty_str, _)) = declared_before.get(name) {
                    if seen_vars.insert(name.clone()) {
                        let mutated = sel_tokens.get(i + 1).is_some_and(|t| {
                            matches!(
                                t.kind,
                                TokenKind::Eq
                                    | TokenKind::PlusEq
                                    | TokenKind::MinusEq
                                    | TokenKind::StarEq
                                    | TokenKind::SlashEq
                            )
                        });
                        let mode = if mutated { ParamMode::Mut } else { ParamMode::Read };
                        free_vars.push((name.clone(), ty_str.clone(), mode));
                    }
                }
            }
        }

        let param_list = free_vars
            .iter()
            .map(|(n, ty, m)| match m {
                ParamMode::Mut => format!("mut {n}: {ty}"),
                ParamMode::Take => format!("take {n}: {ty}"),
                ParamMode::Read => format!("{n}: {ty}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let call_args = free_vars
            .iter()
            .map(|(n, _, m)| match m {
                ParamMode::Mut => format!("mut {n}"),
                ParamMode::Take => format!("take {n}"),
                ParamMode::Read => n.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");

        // Propagate capabilities required by calls inside the extracted selection.
        let mut req_caps = BTreeSet::new();
        for cap_path in self.capability_paths(file, Some(replace_span.start)) {
            if cap_path.declared {
                req_caps.insert(cap_path.capability);
            }
        }
        let uses_clause = if req_caps.is_empty() {
            String::new()
        } else {
            format!(
                " uses {{ {} }}",
                req_caps.into_iter().collect::<Vec<_>>().join(", ")
            )
        };
        let ret_clause = if return_ty_str == "()" {
            String::new()
        } else {
            format!(" -> {return_ty_str}")
        };

        let indented_body = extracted_body
            .lines()
            .map(|l| {
                let stripped = l.strip_prefix(&trailing_indent).unwrap_or(l);
                if stripped.is_empty() {
                    String::new()
                } else {
                    format!("    {stripped}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let new_fn_text = format!(
            "\n\nfn {new_name}({param_list}){ret_clause}{uses_clause} {{\n{indented_body}\n}}"
        );
        let insert_pos = enclosing_item.span.end;
        let mut edits = Vec::new();
        self.push_raw_edit(&mut edits, file, replace_span, format!("{new_name}({call_args})"));
        self.push_raw_edit(&mut edits, file, Span::new(file, insert_pos, insert_pos), new_fn_text);

        Ok(self.finalize_plan(
            "extract-fn",
            format!("Extract selection into `{new_name}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Inlines a single-assignment local variable or a non-recursive function call at `offset`.
    pub fn plan_inline(
        &self,
        file: FileId,
        offset: u32,
        remove_def: bool,
    ) -> Result<RefactorPlan, String> {
        let src = self.source(file).ok_or("source missing")?;
        let hir = self.hir(file).ok_or("file not indexed")?;
        let ast = self.syntax_ast(file).ok_or("AST unavailable")?;
        let idx = self.file_index(file).ok_or("index missing")?;

        // Case 1: Inline a local variable declared with `let name = expr`.
        if let Some(occ) = idx
            .occurrences
            .iter()
            .find(|o| o.target_local.is_some() && o.span.start <= offset && offset < o.span.end)
        {
            let lid = occ.target_local.expect("checked");
            let info = hir.local(lid).ok_or("local missing")?;
            if info.is_mut {
                return Err(format!("cannot inline mutable local `{}`", info.name));
            }
            let (let_stmt, init_expr) = find_let_stmt_for_local(ast, &info.name, info.span)
                .ok_or_else(|| format!("cannot find `let {} = ...` binding to inline", info.name))?;
            let init_text = src
                .get(init_expr.span.start as usize..init_expr.span.end as usize)
                .ok_or("invalid initializer span")?
                .trim();
            let needs_parens = matches!(
                init_expr.kind,
                ExprKind::Binary { .. } | ExprKind::Range { .. } | ExprKind::If { .. }
            );
            let repl = if needs_parens {
                format!("({init_text})")
            } else {
                init_text.to_owned()
            };
            let uses: Vec<Span> = idx
                .occurrences
                .iter()
                .filter(|o| o.target_local == Some(lid) && !o.is_def)
                .map(|o| o.span)
                .collect();
            if uses.is_empty() && !is_side_effect_free_expr(init_expr) {
                return Err(format!(
                    "cannot inline unused local `{}` because its initializer may have side effects",
                    info.name
                ));
            }
            if !uses.is_empty() && !is_side_effect_free_expr(init_expr) {
                return Err(format!(
                    "cannot inline `{}` because its initializer may have side effects",
                    info.name
                ));
            }
            if uses.len() > 1 && !is_pure_repeatable_expr(init_expr) {
                return Err(format!(
                    "cannot inline `{}` used {} times because its initializer may have side effects",
                    info.name,
                    uses.len()
                ));
            }
            if let Some(last_use_end) = uses.iter().map(|s| s.end).max() {
                let mut free_locals: BTreeSet<slime_hir::LocalId> = BTreeSet::new();
                let mut free_names: BTreeSet<String> = BTreeSet::new();
                for o in &idx.occurrences {
                    if init_expr.span.start <= o.span.start && o.span.end <= init_expr.span.end {
                        if let Some(dep_id) = o.target_local {
                            free_locals.insert(dep_id);
                            if let Some(dep_info) = hir.local(dep_id) {
                                free_names.insert(dep_info.name.clone());
                            }
                        }
                    }
                }
                let init_lex = lex_with_edition(file, init_text, hir.edition).tokens;
                for (ti, tok) in init_lex.iter().enumerate() {
                    if ti > 0 && init_lex[ti - 1].kind == TokenKind::Dot {
                        continue;
                    }
                    if let TokenKind::Ident(n) = &tok.kind {
                        free_names.insert(n.clone());
                    }
                }
                // Refuse if any free variable is shadowed between `let_stmt` and any use.
                for o in &idx.occurrences {
                    if o.is_def
                        && o.target_local != Some(lid)
                        && o.span.start >= let_stmt.span.end
                        && o.span.start < last_use_end
                    {
                        let def_name = src
                            .get(o.span.start as usize..o.span.end as usize)
                            .unwrap_or("");
                        if free_names.contains(def_name) {
                            return Err(format!(
                                "cannot inline `{}` because `{def_name}` is shadowed before use",
                                info.name
                            ));
                        }
                    }
                }
                // Refuse if any free variable may be mutated or reassigned between `let_stmt` and last use.
                if let Some(between) = src.get(let_stmt.span.end as usize..last_use_end as usize) {
                    let toks = lex_with_edition(file, between, hir.edition).tokens;
                    for (ti, tok) in toks.iter().enumerate() {
                        let TokenKind::Ident(name) = &tok.kind else {
                            continue;
                        };
                        if !free_names.contains(name) {
                            continue;
                        }
                        if ti > 0 && toks[ti - 1].kind == TokenKind::Dot {
                            continue;
                        }
                        if ti > 0 && toks[ti - 1].kind == TokenKind::Mut {
                            return Err(format!(
                                "cannot inline `{}` because `{name}` is mutably borrowed or passed before use",
                                info.name
                            ));
                        }
                        let mut k = ti + 1;
                        while k < toks.len() {
                            match &toks[k].kind {
                                TokenKind::Dot => {
                                    k += 2;
                                    if k < toks.len() && toks[k].kind == TokenKind::LParen {
                                        return Err(format!(
                                            "cannot inline `{}` because `{name}` has a method call before use",
                                            info.name
                                        ));
                                    }
                                }
                                TokenKind::LBracket => {
                                    let mut depth = 1usize;
                                    k += 1;
                                    while k < toks.len() && depth > 0 {
                                        match toks[k].kind {
                                            TokenKind::LBracket => depth += 1,
                                            TokenKind::RBracket => depth -= 1,
                                            _ => {}
                                        }
                                        k += 1;
                                    }
                                }
                                _ => break,
                            }
                        }
                        if let Some(next_tok) = toks.get(k) {
                            if is_assign_token(&next_tok.kind) {
                                return Err(format!(
                                    "cannot inline `{}` because `{name}` is mutated before use",
                                    info.name
                                ));
                            }
                        }
                    }
                }
                let _ = free_locals;
            }
            let mut edits = Vec::new();
            for sp in uses {
                self.push_raw_edit(&mut edits, file, sp, repl.clone());
            }
            let del_span = expand_line_deletion_span(src, file, let_stmt.span);
            self.push_raw_edit(&mut edits, file, del_span, String::new());
            return Ok(self.finalize_plan(
                "inline-local",
                format!("Inline local variable `{}`", info.name),
                edits,
                Vec::new(),
            ));
        }

        // Case 2: Inline a non-recursive function call at `offset`.
        let (call_span, callee_name, args) = find_call_expr_at(ast, offset)
            .ok_or("cursor is not on an inlineable local variable or function call")?;
        let target_item = ast
            .items
            .iter()
            .find(|it| matches!(&it.kind, ItemKind::Fn(f) if f.name.name == callee_name))
            .ok_or_else(|| format!("callee `{callee_name}` is not defined in this file"))?;
        let ItemKind::Fn(callee_fn) = &target_item.kind else {
            return Err("callee is not a function".to_owned());
        };
        let body = callee_fn
            .body
            .as_ref()
            .ok_or("callee has no body to inline")?;
        if callee_fn.params.len() != args.len() {
            return Err(format!(
                "argument count mismatch for `{callee_name}` ({} vs {})",
                args.len(),
                callee_fn.params.len()
            ));
        }
        // Reject recursive functions and bodies with explicit `return`.
        let body_src = src
            .get(body.span.start as usize..body.span.end as usize)
            .ok_or("bad body span")?;
        let body_toks = lex_with_edition(file, body_src, hir.edition).tokens;
        if body_toks
            .iter()
            .any(|t| matches!(&t.kind, TokenKind::Ident(n) if n == &callee_name))
        {
            return Err(format!("cannot inline recursive function `{callee_name}`"));
        }
        if body_toks.iter().any(|t| t.kind == TokenKind::Return) {
            return Err(format!(
                "cannot inline `{callee_name}` because it contains early `return`"
            ));
        }
        let inner_expr = if body.stmts.is_empty() {
            body.tail.as_deref().ok_or("empty function body")?
        } else {
            return Err(format!(
                "multi-statement function `{callee_name}` inline requires single-expression body"
            ));
        };
        let inner_text = src
            .get(inner_expr.span.start as usize..inner_expr.span.end as usize)
            .ok_or("bad tail span")?
            .trim();
        let needs_parens = matches!(
            inner_expr.kind,
            ExprKind::Binary { .. } | ExprKind::Range { .. } | ExprKind::If { .. }
        );
        // Substitute parameters simultaneously using token boundaries so order cannot cross-contaminate.
        let mut arg_map: BTreeMap<String, String> = BTreeMap::new();
        for (p, a) in callee_fn.params.iter().zip(args.iter()) {
            let a_src = src
                .get(a.value.span.start as usize..a.value.span.end as usize)
                .ok_or("bad arg span")?
                .trim();
            let wrapped = if matches!(
                a.value.kind,
                ExprKind::Binary { .. } | ExprKind::Range { .. } | ExprKind::If { .. }
            ) {
                format!("({a_src})")
            } else {
                a_src.to_owned()
            };
            arg_map.insert(p.name.name.clone(), wrapped);
        }
        let substituted = substitute_idents_preserving_tokens(inner_text, hir.edition, &arg_map);
        let expr_text = if needs_parens {
            format!("({substituted})")
        } else {
            substituted
        };
        let mut edits = Vec::new();
        self.push_raw_edit(&mut edits, file, call_span, expr_text);
        if remove_def && !target_item.vis.is_pub() {
            let remaining = self.references_cross_pkg(file, callee_fn.name.span.start);
            let only_this_file = remaining.iter().all(|r| r.file == file);
            let non_def_refs = remaining
                .iter()
                .filter(|r| !(r.file == file && r.span == callee_fn.name.span))
                .count();
            if only_this_file && non_def_refs <= 1 {
                let del_span = expand_line_deletion_span(src, file, target_item.span);
                self.push_raw_edit(&mut edits, file, del_span, String::new());
            }
        }
        Ok(self.finalize_plan(
            "inline-fn",
            format!("Inline call to `{callee_name}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Removes unused imports, deduplicates, and sorts `use` declarations canonically.
    pub fn plan_organize_imports(&self, file: FileId) -> Result<RefactorPlan, String> {
        let src = self.source(file).ok_or("source missing")?;
        let edition = self.hir(file).map(|h| h.edition).unwrap_or_default();
        let ast = self.syntax_ast(file).ok_or("AST unavailable")?;
        let use_items: Vec<(&Item, &UseItem)> = ast
            .items
            .iter()
            .filter_map(|it| match &it.kind {
                ItemKind::Use(u) => Some((it, u)),
                _ => None,
            })
            .collect();
        if use_items.is_empty() {
            return Ok(self.finalize_plan(
                "organize-imports",
                "No imports to organize".to_owned(),
                Vec::new(),
                Vec::new(),
            ));
        }

        // Collect every identifier referenced outside `use` declarations (including doc comments).
        let lexed = lex_with_edition(file, src, edition);
        let use_ranges: Vec<(u32, u32)> = use_items.iter().map(|(it, _)| (it.span.start, it.span.end)).collect();
        let mut used_idents = BTreeSet::new();
        for tok in &lexed.tokens {
            let inside_use = use_ranges
                .iter()
                .any(|(s, e)| tok.span.start >= *s && tok.span.end <= *e);
            if !inside_use {
                if let TokenKind::Ident(n) = &tok.kind {
                    used_idents.insert(n.clone());
                }
            }
            for tr in &tok.leading_trivia {
                if matches!(tr.kind, TriviaKind::DocComment | TriviaKind::InnerDocComment) {
                    for part in tr.text.split('`').skip(1).step_by(2) {
                        for seg in part.split('.') {
                            if !seg.is_empty() {
                                used_idents.insert(seg.to_owned());
                            }
                        }
                    }
                }
            }
        }

        let mut seen = BTreeSet::new();
        let mut entries: Vec<(u8, String, String)> = Vec::new();
        let mut preserved_comments: Vec<String> = Vec::new();
        for (item, u) in &use_items {
            let lead_start = extend_start_with_leading_comments(src, item.span.start as usize);
            if lead_start < item.span.start as usize {
                let lead = src[lead_start..item.span.start as usize].trim_end();
                if !lead.is_empty() && !item.docs.iter().any(|d| lead.contains(d)) {
                    for line in lead.lines() {
                        let t = line.trim();
                        if t.starts_with("//") && !t.starts_with("///") && !t.starts_with("//!") {
                            preserved_comments.push(t.to_owned());
                        }
                    }
                }
            }
            let is_pub = item.vis.is_pub();
            let base: String = u
                .path
                .segments
                .iter()
                .map(|s| s.ident.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            let root = u
                .path
                .segments
                .first()
                .map(|s| s.ident.name.as_str())
                .unwrap_or("");
            let group = match root {
                "std" | "core" => 0u8,
                "self" | "super" => 2u8,
                _ => 1u8,
            };
            let prefix = if is_pub { "pub use " } else { "use " };
            let formatted = match &u.suffix {
                Some(UseSuffix::Glob(_)) => format!("{prefix}{base}.*"),
                Some(UseSuffix::Group(trees)) => {
                    let mut kept: Vec<String> = Vec::new();
                    for t in trees {
                        let rendered = format_use_tree(t);
                        let local = t
                            .alias
                            .as_ref()
                            .map(|a| a.name.as_str())
                            .or_else(|| t.segments.last().map(|s| s.name.as_str()))
                            .unwrap_or("");
                        if is_pub
                            || matches!(t.suffix.as_deref(), Some(UseSuffix::Glob(_)))
                            || used_idents.contains(local)
                        {
                            kept.push(rendered);
                        }
                    }
                    kept.sort();
                    kept.dedup();
                    if kept.is_empty() {
                        continue;
                    }
                    if kept.len() == 1 && !kept[0].contains('{') {
                        format!("{prefix}{base}.{}", kept[0])
                    } else {
                        format!("{prefix}{base}.{{{}}}", kept.join(", "))
                    }
                }
                None => {
                    let local = u
                        .alias
                        .as_ref()
                        .map(|a| a.name.as_str())
                        .or_else(|| u.path.segments.last().map(|s| s.ident.name.as_str()))
                        .unwrap_or("");
                    if !is_pub && !used_idents.contains(local) {
                        continue;
                    }
                    if let Some(alias) = &u.alias {
                        format!("{prefix}{base} as {}", alias.name)
                    } else {
                        format!("{prefix}{base}")
                    }
                }
            };
            if seen.insert(formatted.clone()) {
                entries.push((group, base, formatted));
            }
        }
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));

        let mut replacement = String::new();
        for c in preserved_comments {
            replacement.push_str(&c);
            replacement.push('\n');
        }
        let mut prev_group: Option<u8> = None;
        for (g, _, line) in entries {
            if let Some(pg) = prev_group {
                if pg != g {
                    replacement.push('\n');
                }
            }
            replacement.push_str(&line);
            replacement.push('\n');
            prev_group = Some(g);
        }

        let first_start = extend_start_with_leading_comments(src, use_items[0].0.span.start as usize) as u32;
        let last_end = use_items[use_items.len() - 1].0.span.end;
        let mut end = last_end as usize;
        // Preserve any ordinary comments lying between consecutive `use` statements.
        let between_slice = &src[first_start as usize..end.min(src.len())];
        let mut extra_between_comments = Vec::new();
        for line in between_slice.lines() {
            let t = line.trim();
            if t.starts_with("//") && !t.starts_with("///") && !t.starts_with("//!") && !replacement.contains(t) {
                extra_between_comments.push(t.to_owned());
            }
        }
        if !extra_between_comments.is_empty() {
            let mut prefix = extra_between_comments.join("\n");
            prefix.push('\n');
            replacement.insert_str(0, &prefix);
        }
        if src.as_bytes().get(end) == Some(&b'\n') {
            end += 1;
        }
        let existing = &src[first_start as usize..end];
        let mut edits = Vec::new();
        if existing != replacement {
            self.push_raw_edit(
                &mut edits,
                file,
                Span::new(file, first_start, end as u32),
                replacement,
            );
        }
        Ok(self.finalize_plan(
            "organize-imports",
            "Organize, deduplicate, and prune unused imports".to_owned(),
            edits,
            Vec::new(),
        ))
    }

    /// Generates missing match arms for the `match` expression at `offset`.
    pub fn plan_missing_match_arms(
        &self,
        file: FileId,
        offset: u32,
    ) -> Result<RefactorPlan, String> {
        let src = self.source(file).ok_or("source missing")?;
        let ast = self.syntax_ast(file).ok_or("AST unavailable")?;
        let hir = self.hir(file).ok_or("file not indexed")?;
        let check = self.check_result(file);
        let (scrutinee, arms, match_span) =
            find_match_at(ast, offset).ok_or("no `match` expression at offset")?;

        let has_wildcard = arms.iter().any(arm_is_catch_all);
        if has_wildcard {
            return Ok(self.finalize_plan(
                "add-match-arms",
                "Match already has a catch-all arm".to_owned(),
                Vec::new(),
                Vec::new(),
            ));
        }

        let enum_info = resolve_match_enum(scrutinee, arms, hir, check)
            .ok_or("could not resolve enum type of match scrutinee")?;
        let mut covered = BTreeSet::new();
        for arm in arms {
            collect_covered_variants(&arm.pattern, &mut covered);
        }

        let mut missing_lines = Vec::new();
        let base_indent = line_indent_at(src, match_span.start as usize);
        let arm_indent = format!("{base_indent}    ");
        for v in &enum_info.variants {
            if covered.contains(&v.name) {
                continue;
            }
            let pat = match &v.kind {
                HirVariantKind::Unit => format!("{}.{}", enum_info.name, v.name),
                HirVariantKind::Tuple(tys) => {
                    let bs = (0..tys.len())
                        .map(|i| format!("v{i}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{}.{}({bs})", enum_info.name, v.name)
                }
                HirVariantKind::Struct(fields) => {
                    let fs = fields
                        .iter()
                        .map(|f| f.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{}.{} {{ {fs} }}", enum_info.name, v.name)
                }
            };
            missing_lines.push(format!(
                "{arm_indent}{pat} => assert(false, \"todo: handle {}.{}\"),\n",
                enum_info.name, v.name
            ));
        }
        if missing_lines.is_empty() {
            return Ok(self.finalize_plan(
                "add-match-arms",
                format!("Match on `{}` is already exhaustive", enum_info.name),
                Vec::new(),
                Vec::new(),
            ));
        }
        let close_brace = src[..match_span.end as usize]
            .rfind('}')
            .ok_or("could not locate closing brace of `match`")?;
        let insert_at = if src[..close_brace].ends_with('\n') {
            close_brace
        } else {
            // Ensure leading newline before generated arms.
            let mut txt = String::from("\n");
            txt.push_str(&missing_lines.concat());
            txt.push_str(&base_indent);
            let mut edits = Vec::new();
            self.push_raw_edit(
                &mut edits,
                file,
                Span::new(file, close_brace as u32, close_brace as u32),
                txt,
            );
            return Ok(self.finalize_plan(
                "add-match-arms",
                format!("Add {} missing arm(s) for `{}`", missing_lines.len(), enum_info.name),
                edits,
                Vec::new(),
            ));
        };
        let mut edits = Vec::new();
        self.push_raw_edit(
            &mut edits,
            file,
            Span::new(file, insert_at as u32, insert_at as u32),
            missing_lines.concat(),
        );
        Ok(self.finalize_plan(
            "add-match-arms",
            format!("Add {} missing arm(s) for `{}`", missing_lines.len(), enum_info.name),
            edits,
            Vec::new(),
        ))
    }

    /// Plans moving a module file to `target_path`, updating `mod`, `use`, and doc links.
    pub fn plan_move_module(
        &self,
        source_file: FileId,
        target_path: &str,
    ) -> Result<RefactorPlan, String> {
        let src_path_str = self.file_path(source_file).ok_or("source path missing")?.to_owned();
        let src_text = self.source(source_file).ok_or("source text missing")?.to_owned();
        let src_path = Path::new(&src_path_str);
        let dst_path = Path::new(target_path);
        let old_mod = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid source module filename")?;
        let new_mod = dst_path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid target module filename")?;
        let edition = self.hir(source_file).map(|h| h.edition).unwrap_or_default();
        if !is_valid_ident(new_mod, edition) {
            return Err(format!("`{new_mod}` is not a valid Slime module identifier"));
        }

        let mut edits = Vec::new();
        let mut file_changes = vec![
            FileChange {
                path: target_path.to_owned(),
                kind: FileChangeKind::Create,
                content: src_text,
            },
            FileChange {
                path: src_path_str.clone(),
                kind: FileChangeKind::Delete,
                content: String::new(),
            },
        ];
        // Scan all loaded files for `mod old_mod`, `use old_mod`, qualified paths, and doc links.
        for fid in self.files_to_scan(source_file) {
            if fid == source_file {
                continue;
            }
            let Some(text) = self.source(fid) else {
                continue;
            };
            if !text.contains(old_mod) {
                continue;
            }
            let f_ed = self.hir(fid).map_or(edition, |h| h.edition);
            let lexed = lex_with_edition(fid, text, f_ed);
            for (i, tok) in lexed.tokens.iter().enumerate() {
                if matches!(&tok.kind, TokenKind::Ident(n) if n == old_mod) {
                    let prev_kind = i.checked_sub(1).map(|k| &lexed.tokens[k].kind);
                    let next_kind = lexed.tokens.get(i + 1).map(|t| &t.kind);
                    if matches!(prev_kind, Some(TokenKind::Mod | TokenKind::Use))
                        || matches!(next_kind, Some(TokenKind::Dot))
                    {
                        self.push_raw_edit(&mut edits, fid, tok.span, new_mod.to_owned());
                    }
                }
            }
            for (sp, repl) in doc_link_edits(text, fid, f_ed, old_mod, new_mod, None) {
                self.push_raw_edit(&mut edits, fid, sp, repl);
            }
        }
        // Keep `file_changes` deterministic (create before delete).
        let _ = &mut file_changes;
        Ok(self.finalize_plan(
            "move-module",
            format!("Move module `{old_mod}` from `{src_path_str}` to `{target_path}`"),
            edits,
            file_changes,
        ))
    }

    /// Plans moving a function or generic method into another package/type across the workspace.
    ///
    /// Preserves doc comments, ordinary comments attached to the method, attributes,
    /// generics, `where` clauses, and `uses { ... }` effects while updating callers,
    /// imports, and doc links and preserving build identities outside the impact set.
    pub fn plan_move_method(
        &self,
        file: FileId,
        offset: u32,
        target_pkg_name: &str,
        target_type: Option<&str>,
    ) -> Result<RefactorPlan, String> {
        let src = self.source(file).ok_or("source missing")?;
        let ast = self.syntax_ast(file).ok_or("AST unavailable")?;
        let hir = self.hir(file).ok_or("file not indexed")?;
        let ws = self.workspace().ok_or("move-method requires a loaded workspace")?;
        let target_pkg = ws
            .packages
            .get(target_pkg_name)
            .ok_or_else(|| format!("target package `{target_pkg_name}` not found in workspace"))?;
        let target_key = fs::canonicalize(&target_pkg.entry_file)
            .unwrap_or_else(|_| target_pkg.entry_file.clone())
            .to_string_lossy()
            .into_owned();
        let target_fid = self
            .file_id(&target_key)
            .ok_or_else(|| format!("target package `{target_pkg_name}` entry not loaded"))?;
        let target_src = self.source(target_fid).ok_or("target source missing")?;
        let target_ast = self.syntax_ast(target_fid).ok_or("target AST missing")?;

        let src_path = self.file_path(file).ok_or("source path missing")?;
        let src_pkg_name = ws
            .path_to_pkg
            .get(src_path)
            .ok_or("source file does not belong to a workspace package")?
            .clone();

        let (owner_name, fn_item, item_span, parent_impl) = find_method_or_fn_at(ast, offset)
            .ok_or("no method or function found at offset")?;
        let method_name = fn_item.name.name.clone();
        if !target_src.is_empty() && target_fid == file {
            return Err("target package matches source package".to_owned());
        }

        // Preserve leading doc comments and contiguous ordinary comments immediately above the item.
        let extract_start = extend_start_with_leading_comments(src, item_span.start as usize);
        let raw_item = src
            .get(extract_start..item_span.end as usize)
            .ok_or("invalid method span")?;
        let item_is_pub = src
            .get(item_span.start as usize..item_span.end as usize)
            .is_some_and(|s| s.trim_start().starts_with("pub "));
        let moved_text = if item_is_pub || !raw_item.contains("fn ") {
            raw_item.to_owned()
        } else if let Some(fn_pos) = raw_item.find("\nfn ").map(|p| p + 1).or_else(|| {
            raw_item.starts_with("fn ").then_some(0)
        }) {
            format!("{}pub {}", &raw_item[..fn_pos], &raw_item[fn_pos..])
        } else {
            raw_item.to_owned()
        };

        let mut edits = Vec::new();
        // 1. Remove method from source file.
        let del_span = expand_line_deletion_span(
            src,
            file,
            Span::new(file, extract_start as u32, item_span.end),
        );
        self.push_raw_edit(&mut edits, file, del_span, String::new());

        // 2. Insert into target package (inside matching `impl` block when target_type is given).
        if let Some(t_name) = target_type.or(owner_name.as_deref()) {
            let matching_impl = target_ast.items.iter().find_map(|it| match &it.kind {
                ItemKind::Impl(im)
                    if im.trait_ref.is_none()
                        && type_expr_head_name(&im.target) == Some(t_name) =>
                {
                    Some((it, im))
                }
                _ => None,
            });
            let generics_hdr = parent_impl
                .map(|im| format_impl_header(src, im, t_name))
                .unwrap_or_else(|| format!("impl {t_name}"));
            if let Some((impl_item, _)) = matching_impl {
                let close = target_src[..impl_item.span.end as usize]
                    .rfind('}')
                    .ok_or("malformed target impl block")?;
                let insert_txt = format!("    {}\n", moved_text.trim_matches('\n').replace('\n', "\n    "));
                self.push_raw_edit(
                    &mut edits,
                    target_fid,
                    Span::new(target_fid, close as u32, close as u32),
                    insert_txt,
                );
            } else {
                let end = target_src.len() as u32;
                let sep = if target_src.ends_with('\n') { "\n" } else { "\n\n" };
                let indented = moved_text
                    .trim_matches('\n')
                    .lines()
                    .map(|l| format!("    {l}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.push_raw_edit(
                    &mut edits,
                    target_fid,
                    Span::new(target_fid, end, end),
                    format!("{sep}{generics_hdr} {{\n{indented}\n}}\n"),
                );
            }
        } else {
            let end = target_src.len() as u32;
            let sep = if target_src.ends_with('\n') { "\n" } else { "\n\n" };
            self.push_raw_edit(
                &mut edits,
                target_fid,
                Span::new(target_fid, end, end),
                format!("{sep}{}\n", moved_text.trim_matches('\n')),
            );
        }

        // 3. Update `use src_pkg.{method}` / doc links across workspace callers.
        let old_qual = match &owner_name {
            Some(ow) => format!("{ow}.{method_name}"),
            None => format!("{src_pkg_name}.{method_name}"),
        };
        let new_qual = match target_type.or(owner_name.as_deref()) {
            Some(ow) => format!("{ow}.{method_name}"),
            None => format!("{target_pkg_name}.{method_name}"),
        };
        for fid in self.files_to_scan(file) {
            let Some(ftext) = self.source(fid) else {
                continue;
            };
            if !ftext.contains(&method_name) {
                continue;
            }
            let f_ed = self.hir(fid).map_or(hir.edition, |h| h.edition);
            if let Some(f_ast) = self.syntax_ast(fid) {
                for it in &f_ast.items {
                    if let ItemKind::Use(u) = &it.kind {
                        let root = u.path.segments.first().map(|s| s.ident.name.as_str());
                        if root != Some(src_pkg_name.as_str()) {
                            continue;
                        }
                        let base: String = u
                            .path
                            .segments
                            .iter()
                            .map(|s| s.ident.name.as_str())
                            .collect::<Vec<_>>()
                            .join(".");
                        let vis_prefix = if it.vis.is_pub() { "pub use " } else { "use " };
                        match &u.suffix {
                            Some(UseSuffix::Group(trees)) => {
                                let mut stayed = Vec::new();
                                let mut moved = Vec::new();
                                for t in trees {
                                    let rendered = format_use_tree(t);
                                    let leaf = t.segments.last().map(|s| s.name.as_str()).unwrap_or("");
                                    if leaf == method_name {
                                        moved.push(rendered);
                                    } else {
                                        stayed.push(rendered);
                                    }
                                }
                                if moved.is_empty() {
                                    continue;
                                }
                                let mut lines = Vec::new();
                                if !stayed.is_empty() {
                                    let tail = if stayed.len() == 1 {
                                        stayed[0].clone()
                                    } else {
                                        format!("{{{}}}", stayed.join(", "))
                                    };
                                    lines.push(format!("{vis_prefix}{base}.{tail}"));
                                }
                                let moved_tail = if moved.len() == 1 {
                                    moved[0].clone()
                                } else {
                                    format!("{{{}}}", moved.join(", "))
                                };
                                let new_base = base.replacen(&src_pkg_name, target_pkg_name, 1);
                                lines.push(format!("{vis_prefix}{new_base}.{moved_tail}"));
                                self.push_raw_edit(&mut edits, fid, it.span, lines.join("\n"));
                            }
                            None if u
                                .path
                                .segments
                                .last()
                                .is_some_and(|s| s.ident.name == method_name) =>
                            {
                                let new_base = base.replacen(&src_pkg_name, target_pkg_name, 1);
                                let alias_tail = u
                                    .alias
                                    .as_ref()
                                    .map(|a| format!(" as {}", a.name))
                                    .unwrap_or_default();
                                self.push_raw_edit(
                                    &mut edits,
                                    fid,
                                    it.span,
                                    format!("{vis_prefix}{new_base}{alias_tail}"),
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
            if old_qual != new_qual {
                for (sp, repl) in rewrite_qualified_doc_links(ftext, fid, f_ed, &old_qual, &new_qual) {
                    if fid == file && sp.start >= extract_start as u32 && sp.end <= item_span.end {
                        continue;
                    }
                    self.push_raw_edit(&mut edits, fid, sp, repl);
                }
            }
        }

        Ok(self.finalize_plan(
            "move-method",
            format!("Move `{method_name}` from `{src_pkg_name}` to `{target_pkg_name}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Explains why the symbol or expression at `offset` has its inferred type.
    pub fn explain_inferred_type(&self, file: FileId, offset: u32) -> Option<InferredTypeExplanation> {
        let info = self.type_at_point(file, offset)?;
        let owner = self.owner_chain(file, offset);
        let hir = self.hir(file)?;
        let lens = self
            .code_lenses_in_range(file, Span::new(file, offset, offset))
            .into_iter()
            .find(|l| l.span.start <= offset && offset <= l.span.end);
        let mut reasons = Vec::new();
        let rule = if let Some(ref ow) = owner {
            if ow.mode == "let" || ow.mode == "let mut" {
                reasons.push(format!("Bound via `{}` declaration", ow.mode));
                "binding-inference"
            } else if ow.mode == "item" {
                reasons.push("Declared item signature or nominal type".to_owned());
                "declaration"
            } else {
                reasons.push(format!("Function parameter with `{}` passing mode", ow.mode));
                "parameter-mode"
            }
        } else {
            reasons.push("Expression type inferred by checker".to_owned());
            "expression-inference"
        };
        if let Some(exp) = self.expansion_origins(file, offset) {
            if !exp.type_args.is_empty() {
                reasons.push(format!(
                    "Generic arguments instantiated: <{}>",
                    exp.type_args.join(", ")
                ));
            }
            if !exp.chain.is_empty() {
                reasons.push(format!("Origin chain: {}", exp.chain.join(" -> ")));
            }
        }
        if !info.declared_uses.is_empty() {
            reasons.push(format!("Declared effects: uses {{ {} }}", info.declared_uses.join(", ")));
        }
        if !info.inferred_uses.is_empty() {
            reasons.push(format!("Inferred effects: uses {{ {} }}", info.inferred_uses.join(", ")));
        }
        if info.is_copy {
            reasons.push("Type carries `@copy` semantics".to_owned());
        }
        if info.is_linear {
            reasons.push("Type carries `@linear` must-consume semantics".to_owned());
        }
        let is_no_alloc = lens.as_ref().is_some_and(|l| l.is_no_alloc)
            || hir
                .fns
                .values()
                .any(|f| f.span.start <= offset && offset <= f.span.end && f.attrs.is_no_alloc);
        Some(InferredTypeExplanation {
            label: info.label,
            type_str: info.type_str,
            span: info.span,
            rule: rule.to_owned(),
            reasons,
            declared_uses: info.declared_uses,
            inferred_uses: info.inferred_uses,
            borrow_mode: owner.map_or_else(|| "read".to_owned(), |o| o.mode),
            is_copy: info.is_copy,
            is_linear: info.is_linear,
            is_no_alloc,
            traps: lens.as_ref().map_or(0, |l| l.traps),
            allocs: lens.as_ref().map_or(0, |l| l.allocs),
        })
    }

    /// Plans a project-wide transactional API migration composed from declarative steps.
    pub fn plan_api_migration(&self, steps: &[MigrationStep]) -> Result<RefactorPlan, String> {
        if steps.is_empty() {
            return Err("migration contains no steps".to_owned());
        }
        let mut all_edits = Vec::new();
        let mut all_changes = Vec::new();
        let mut summaries = Vec::new();
        for step in steps {
            match step {
                MigrationStep::RenameSymbol {
                    file,
                    offset,
                    new_name,
                } => {
                    let rp = self.plan_rename(*file, *offset, new_name)?;
                    summaries.push(format!("rename {} -> {}", rp.old_name, rp.new_name));
                    for e in rp.edits {
                        all_edits.push(RefactorEdit {
                            file: e.file,
                            path: e.path,
                            span: e.span,
                            expected_old_text: e.expected_old_text,
                            new_text: e.new_text,
                        });
                    }
                }
                MigrationStep::RenameEnumVariant {
                    file,
                    enum_name,
                    old_variant,
                    new_variant,
                } => {
                    let p = self.plan_rename_enum_variant(*file, enum_name, old_variant, new_variant)?;
                    summaries.push(p.summary);
                    all_edits.extend(p.edits);
                }
                MigrationStep::AddEnumVariant {
                    file,
                    enum_name,
                    variant_decl,
                    default_arm,
                } => {
                    let p = self.plan_add_enum_variant(*file, enum_name, variant_decl, default_arm)?;
                    summaries.push(p.summary);
                    all_edits.extend(p.edits);
                }
                MigrationStep::RenameField {
                    file,
                    struct_name,
                    old_field,
                    new_field,
                } => {
                    let p = self.plan_rename_field(*file, struct_name, old_field, new_field)?;
                    summaries.push(p.summary);
                    all_edits.extend(p.edits);
                }
                MigrationStep::MoveMethod {
                    file,
                    offset,
                    target_pkg,
                    target_type,
                } => {
                    let p = self.plan_move_method(
                        *file,
                        *offset,
                        target_pkg,
                        target_type.as_deref(),
                    )?;
                    summaries.push(p.summary);
                    all_edits.extend(p.edits);
                    all_changes.extend(p.file_changes);
                }
                MigrationStep::ReplaceCall {
                    old_fn,
                    new_fn,
                    arg_order,
                } => {
                    let p = self.plan_replace_call(old_fn, new_fn, arg_order)?;
                    summaries.push(p.summary);
                    all_edits.extend(p.edits);
                }
            }
        }
        Ok(self.finalize_plan(
            "api-migration",
            summaries.join("; "),
            all_edits,
            all_changes,
        ))
    }

    fn plan_add_enum_variant(
        &self,
        decl_file: FileId,
        enum_name: &str,
        variant_decl: &str,
        default_arm: &str,
    ) -> Result<RefactorPlan, String> {
        let src = self.source(decl_file).ok_or("source missing")?;
        let ast = self.syntax_ast(decl_file).ok_or("AST missing")?;
        let enum_item = ast
            .items
            .iter()
            .find_map(|it| match &it.kind {
                ItemKind::Enum(e) if e.name.name == enum_name => Some((it, e)),
                _ => None,
            })
            .ok_or_else(|| format!("enum `{enum_name}` not found"))?;
        let variant_name = variant_decl
            .split(['(', '{', ' ', '='])
            .next()
            .unwrap_or("")
            .trim();
        let edition = self.hir(decl_file).map(|h| h.edition).unwrap_or_default();
        if !is_valid_ident(variant_name, edition) {
            return Err(format!("invalid variant declaration `{variant_decl}`"));
        }
        if enum_item.1.variants.iter().any(|v| v.name.name == variant_name) {
            return Err(format!("variant `{enum_name}.{variant_name}` already exists"));
        }
        let close = src[..enum_item.0.span.end as usize]
            .rfind('}')
            .ok_or("malformed enum body")?;
        let indent = line_indent_at(src, enum_item.0.span.start as usize);
        let mut edits = Vec::new();
        let insert_decl = if enum_item.1.variants.is_empty() {
            format!("\n{indent}    {variant_decl},\n{indent}")
        } else {
            let last_v = enum_item.1.variants.last().expect("non-empty");
            let after_last = last_v.span.end as usize;
            let between = &src[after_last..close];
            let needs_comma = !between.contains(',');
            let prefix = if needs_comma { "," } else { "" };
            if src[..close].contains('\n') && src[..close].ends_with('\n') {
                format!("{indent}    {variant_decl},\n")
            } else {
                format!("{prefix} {variant_decl} ")
            }
        };
        let insert_at = if !enum_item.1.variants.is_empty()
            && !src[enum_item.1.variants.last().expect("non-empty").span.end as usize..close]
                .contains(',')
            && src[..close].ends_with('\n')
        {
            let last_end = enum_item.1.variants.last().expect("non-empty").span.end as usize;
            self.push_raw_edit(
                &mut edits,
                decl_file,
                Span::new(decl_file, last_end as u32, last_end as u32),
                ",".to_owned(),
            );
            close
        } else {
            close
        };
        self.push_raw_edit(
            &mut edits,
            decl_file,
            Span::new(decl_file, insert_at as u32, insert_at as u32),
            insert_decl,
        );

        // Update every non-wildcard `match` over `enum_name` across all loaded workspace files.
        for fid in self.files_to_scan(decl_file) {
            let Some(fsrc) = self.source(fid) else {
                continue;
            };
            if !fsrc.contains("match") {
                continue;
            }
            let Some(f_ast) = self.syntax_ast(fid) else {
                continue;
            };
            let f_hir = self.hir(fid);
            let f_check = self.check_result(fid);
            for item in &f_ast.items {
                collect_matches_for_enum(item, enum_name, f_hir, f_check, &mut |m_span, arms| {
                    if arms.iter().any(arm_is_catch_all) {
                        return;
                    }
                    if let Some(m_close) = fsrc[..m_span.end as usize].rfind('}') {
                        let m_indent = line_indent_at(fsrc, m_span.start as usize);
                        let arm_line = format!("{m_indent}    {default_arm},\n");
                        let txt = if fsrc[..m_close].ends_with('\n') {
                            arm_line
                        } else {
                            format!("\n{arm_line}{m_indent}")
                        };
                        self.push_raw_edit(
                            &mut edits,
                            fid,
                            Span::new(fid, m_close as u32, m_close as u32),
                            txt,
                        );
                    }
                });
            }
        }

        Ok(self.finalize_plan(
            "add-enum-variant",
            format!("Add `{enum_name}.{variant_name}` and update exhaustive matches"),
            edits,
            Vec::new(),
        ))
    }

    fn plan_replace_call(
        &self,
        old_fn: &str,
        new_fn: &str,
        arg_order: &[usize],
    ) -> Result<RefactorPlan, String> {
        let mut edits = Vec::new();
        for sf in self.source_map().files() {
            let fid = sf.id();
            if fid.is_dummy() || std_source_map().get(fid).is_some() {
                continue;
            }
            let Some(src) = self.source(fid) else {
                continue;
            };
            if !src.contains(old_fn) {
                continue;
            }
            let Some(ast) = self.syntax_ast(fid) else {
                continue;
            };
            let edition = self.hir(fid).map_or(Edition::V04, |h| h.edition);
            for item in &ast.items {
                collect_replace_call_edits(item, src, old_fn, new_fn, arg_order, &mut |sp, repl| {
                    self.push_raw_edit(&mut edits, fid, sp, repl);
                });
            }
            for (sp, repl) in doc_link_edits(src, fid, edition, old_fn, new_fn, None) {
                self.push_raw_edit(&mut edits, fid, sp, repl);
            }
        }
        if edits.is_empty() {
            return Err(format!("no calls matching `{old_fn}` found"));
        }
        Ok(self.finalize_plan(
            "replace-call",
            format!("Migrate calls `{old_fn}` -> `{new_fn}`"),
            edits,
            Vec::new(),
        ))
    }

    /// Returns structured test explorer entries for one file or the entire workspace.
    pub fn test_explorer(&self, file: Option<FileId>) -> Vec<TestExplorerEntry> {
        let fids: Vec<FileId> = match file {
            Some(f) => vec![f],
            None => self
                .source_map()
                .files()
                .map(|sf| sf.id())
                .filter(|id| !id.is_dummy() && std_source_map().get(*id).is_none())
                .collect(),
        };
        let mut out = Vec::new();
        for fid in fids {
            let (Some(src), Some(ast)) = (self.source(fid), self.syntax_ast(fid)) else {
                continue;
            };
            let path = self.file_path(fid).unwrap_or("").to_owned();
            for item in &ast.items {
                if let ItemKind::Test(t) = &item.kind {
                    let line = 1 + src[..(item.span.start as usize).min(src.len())]
                        .bytes()
                        .filter(|&b| b == b'\n')
                        .count();
                    let needs = t
                        .needs
                        .as_ref()
                        .map(|n| {
                            n.capabilities
                                .iter()
                                .map(|p| {
                                    p.segments
                                        .iter()
                                        .map(|s| s.ident.name.as_str())
                                        .collect::<Vec<_>>()
                                        .join(".")
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    out.push(TestExplorerEntry {
                        name: t.name.clone(),
                        file: fid,
                        path: path.clone(),
                        line,
                        span: item.span,
                        needs,
                        is_property: !t.params.is_empty(),
                        has_replay: t.replay.is_some(),
                    });
                }
            }
        }
        out.sort_unstable_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
        out
    }

    /// Returns static profiler, complexity growth, trap, and allocation summaries for `file`.
    pub fn profile_summary(&self, file: FileId) -> Vec<ProfileFunctionSummary> {
        let (Some(src), Some(hir)) = (self.source(file), self.hir(file)) else {
            return Vec::new();
        };
        let path = self.file_path(file).unwrap_or("").to_owned();
        let lenses: BTreeMap<String, _> = self
            .code_lenses(file)
            .into_iter()
            .map(|l| (l.fn_name.clone(), l))
            .collect();
        let ast_fns: BTreeMap<String, &ast::FnItem> = self
            .syntax_ast(file)
            .map(|ast| {
                let mut m = BTreeMap::new();
                for it in &ast.items {
                    if let ItemKind::Fn(f) = &it.kind {
                        m.insert(f.name.name.clone(), f);
                    }
                }
                m
            })
            .unwrap_or_default();

        let mut fns: Vec<&HirFn> = hir
            .fns
            .values()
            .filter(|f| !hir.is_std_def(f.def_id) && f.owner.is_none())
            .collect();
        fns.sort_unstable_by_key(|f| (f.span.start, f.def_id.0));
        fns.into_iter()
            .map(|f| {
                let lens = lenses.get(&f.name);
                let line = 1 + src[..(f.span.start as usize).min(src.len())]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                let slice = src
                    .get(f.span.start as usize..(f.span.end as usize).min(src.len()))
                    .unwrap_or("");
                let line_count = slice.lines().count().max(1);
                let (max_nesting, is_recursive) = ast_fns
                    .get(&f.name)
                    .and_then(|af| af.body.as_ref())
                    .map(|b| (block_loop_depth(b, 0), block_calls_name(b, &f.name)))
                    .unwrap_or((0, false));
                let growth = match (is_recursive, max_nesting) {
                    (true, _) => "recursive",
                    (false, 0) => "O(1)",
                    (false, 1) => "O(n)",
                    (false, 2) => "O(n^2)",
                    (false, _) => "O(n^k)",
                };
                ProfileFunctionSummary {
                    fn_name: f.name.clone(),
                    path: path.clone(),
                    line,
                    span: f.span,
                    traps: lens.map_or(0, |l| l.traps),
                    allocs: lens.map_or(0, |l| l.allocs),
                    is_no_alloc: f.attrs.is_no_alloc,
                    gpu_stage: lens.and_then(|l| l.gpu_stage),
                    growth,
                    needs: f.needs.clone(),
                    line_count,
                    max_nesting,
                }
            })
            .collect()
    }
}

/// Checks if a single identifier token is legal (not a keyword or punctuation).
pub(crate) fn is_valid_ident(text: &str, edition: Edition) -> bool {
    let lexed = lex_with_edition(FileId::DUMMY, text, edition);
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

fn span_contains(span: Span, offset: u32) -> bool {
    if span.is_empty() {
        span.start == offset
    } else {
        span.start <= offset && offset < span.end
    }
}

fn line_indent_at(src: &str, offset: usize) -> String {
    let safe = offset.min(src.len());
    let start = src[..safe].rfind('\n').map_or(0, |i| i + 1);
    src[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn expand_line_deletion_span(src: &str, file: FileId, span: Span) -> Span {
    let mut s = (span.start as usize).min(src.len());
    let mut e = (span.end as usize).min(src.len());
    let line_start = src[..s].rfind('\n').map_or(0, |i| i + 1);
    if src[line_start..s].bytes().all(|b| b == b' ' || b == b'\t') {
        s = line_start;
    }
    if src.as_bytes().get(e) == Some(&b';') {
        e += 1;
    }
    if src.as_bytes().get(e) == Some(&b'\n') {
        e += 1;
    }
    Span::new(file, s as u32, e as u32)
}

fn extend_start_with_leading_comments(src: &str, start: usize) -> usize {
    let mut cur = src[..start.min(src.len())].rfind('\n').map_or(0, |i| i + 1);
    loop {
        if cur == 0 {
            break;
        }
        let prev_end = cur - 1;
        let prev_start = src[..prev_end].rfind('\n').map_or(0, |i| i + 1);
        let line = src[prev_start..prev_end].trim_start();
        if line.starts_with("//") {
            cur = prev_start;
        } else {
            break;
        }
    }
    cur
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
        HirTypeKind::Array { elem, len: Some(len) } => format!("[{}; {len}]", format_hir_ty(elem)),
        HirTypeKind::Array { elem, len: None } => format!("[{}; _]", format_hir_ty(elem)),
        HirTypeKind::Slice(elem) => format!("[{}]", format_hir_ty(elem)),
        _ => "i32".to_owned(),
    }
}

fn format_use_tree(t: &UseTree) -> String {
    let segs: String = t
        .segments
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(".");
    let mut out = segs;
    if let Some(suf) = &t.suffix {
        match suf.as_ref() {
            UseSuffix::Glob(_) => out.push_str(".*"),
            UseSuffix::Group(children) => {
                let mut inner: Vec<String> = children.iter().map(format_use_tree).collect();
                inner.sort();
                inner.dedup();
                out.push_str(".{");
                out.push_str(&inner.join(", "));
                out.push('}');
            }
        }
    }
    if let Some(alias) = &t.alias {
        out.push_str(" as ");
        out.push_str(&alias.name);
    }
    out
}

fn format_impl_header(src: &str, im: &ast::ImplItem, target_name: &str) -> String {
    if im.generics.is_empty() {
        return format!("impl {target_name}");
    }
    let g_start = im.generics[0].span_start();
    let g_end = im.generics.last().map_or(g_start, |g| g.span_end());
    let g_text = src.get(g_start as usize..g_end as usize).unwrap_or("");
    let t_text = src
        .get(im.target.span.start as usize..im.target.span.end as usize)
        .unwrap_or(target_name);
    format!("impl<{g_text}> {t_text}")
}

trait GenericParamSpan {
    fn span_start(&self) -> u32;
    fn span_end(&self) -> u32;
}

impl GenericParamSpan for ast::GenericParam {
    fn span_start(&self) -> u32 {
        match self {
            Self::Type { span, .. } | Self::Const { span, .. } => span.start,
        }
    }
    fn span_end(&self) -> u32 {
        match self {
            Self::Type { span, .. } | Self::Const { span, .. } => span.end,
        }
    }
}

fn type_expr_head_name(te: &TypeExpr) -> Option<&str> {
    match &te.kind {
        ast::TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.as_str()),
        _ => None,
    }
}

fn is_pure_repeatable_expr(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Literal(_) | ExprKind::Path(_) | ExprKind::EnumShorthand { args: None, .. }
    )
}

fn is_side_effect_free_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Path(_) => true,
        ExprKind::EnumShorthand { args, .. } => args
            .as_deref()
            .map_or(true, |list| list.iter().all(|a| is_side_effect_free_expr(&a.value))),
        ExprKind::Tuple(es) | ExprKind::Array(es) => es.iter().all(is_side_effect_free_expr),
        ExprKind::StructLit { fields, rest, .. } => {
            fields
                .iter()
                .all(|f| f.value.as_ref().map_or(true, is_side_effect_free_expr))
                && rest.as_deref().map_or(true, is_side_effect_free_expr)
        }
        ExprKind::Field { base, .. } | ExprKind::Unary { expr: base, .. } => {
            is_side_effect_free_expr(base)
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            is_side_effect_free_expr(lhs) && is_side_effect_free_expr(rhs)
        }
        _ => false,
    }
}

fn is_assign_token(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Eq
            | TokenKind::PlusEq
            | TokenKind::MinusEq
            | TokenKind::StarEq
            | TokenKind::SlashEq
            | TokenKind::PercentEq
            | TokenKind::AmpEq
            | TokenKind::PipeEq
            | TokenKind::CaretEq
            | TokenKind::ShlEq
            | TokenKind::ShrEq
    )
}

fn substitute_idents_preserving_tokens(
    src: &str,
    edition: Edition,
    map: &BTreeMap<String, String>,
) -> String {
    let lexed = lex_with_edition(FileId::DUMMY, src, edition);
    let mut edits = Vec::new();
    for (i, tok) in lexed.tokens.iter().enumerate() {
        if i > 0 && lexed.tokens[i - 1].kind == TokenKind::Dot {
            continue;
        }
        if let TokenKind::Ident(n) = &tok.kind {
            if let Some(repl) = map.get(n) {
                edits.push(Suggestion::safe("inline", tok.span, repl.clone()));
            }
        }
    }
    apply_non_overlapping_edits(src, &edits).0
}

fn collect_field_edits_in_item(
    item: &Item,
    struct_name: &str,
    old_field: &str,
    new_field: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    match &item.kind {
        ItemKind::Fn(f) => {
            if let Some(b) = &f.body {
                collect_field_edits_in_block(b, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ItemKind::Impl(im) => {
            for sub in &im.items {
                collect_field_edits_in_item(sub, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ItemKind::Test(t) => {
            collect_field_edits_in_block(&t.body, struct_name, old_field, new_field, hir, check, emit);
        }
        ItemKind::Mod(m) => {
            if let Some(items) = &m.body {
                for sub in items {
                    collect_field_edits_in_item(sub, struct_name, old_field, new_field, hir, check, emit);
                }
            }
        }
        _ => {}
    }
}

fn collect_field_edits_in_block(
    block: &Block,
    struct_name: &str,
    old_field: &str,
    new_field: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    for st in &block.stmts {
        match &st.kind {
            StmtKind::Let { pattern, init, else_branch, .. } => {
                collect_field_edits_in_pat(pattern, struct_name, old_field, new_field, emit);
                collect_field_edits_in_expr(init, struct_name, old_field, new_field, hir, check, emit);
                if let Some(eb) = else_branch {
                    collect_field_edits_in_block(eb, struct_name, old_field, new_field, hir, check, emit);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_field_edits_in_expr(target, struct_name, old_field, new_field, hir, check, emit);
                collect_field_edits_in_expr(value, struct_name, old_field, new_field, hir, check, emit);
            }
            StmtKind::Expr { expr, .. } => {
                collect_field_edits_in_expr(expr, struct_name, old_field, new_field, hir, check, emit);
            }
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_field_edits_in_expr(body, struct_name, old_field, new_field, hir, check, emit);
            }
            StmtKind::Item(it) => {
                collect_field_edits_in_item(it, struct_name, old_field, new_field, hir, check, emit);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_field_edits_in_expr(tail, struct_name, old_field, new_field, hir, check, emit);
    }
}

fn collect_field_edits_in_pat(
    pat: &Pattern,
    struct_name: &str,
    old_field: &str,
    new_field: &str,
    emit: &mut impl FnMut(Span, String),
) {
    match &pat.kind {
        PatternKind::Struct { path, fields, .. }
            if path.segments.last().is_some_and(|s| s.ident.name == struct_name) =>
        {
            for f in fields {
                if f.name.name == old_field {
                    if f.pattern.is_none() {
                        let mut_kw = if f.is_mut { "mut " } else { "" };
                        emit(f.span, format!("{new_field}: {mut_kw}{old_field}"));
                    } else {
                        emit(f.name.span, new_field.to_owned());
                    }
                }
                if let Some(sub) = &f.pattern {
                    collect_field_edits_in_pat(sub, struct_name, old_field, new_field, emit);
                }
            }
        }
        PatternKind::Tuple(ps) | PatternKind::Slice(ps) | PatternKind::Or(ps) => {
            ps.iter()
                .for_each(|p| collect_field_edits_in_pat(p, struct_name, old_field, new_field, emit));
        }
        PatternKind::TupleStruct { fields, .. } => {
            fields
                .iter()
                .for_each(|p| collect_field_edits_in_pat(p, struct_name, old_field, new_field, emit));
        }
        _ => {}
    }
}

fn collect_field_edits_in_expr(
    expr: &Expr,
    struct_name: &str,
    old_field: &str,
    new_field: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    match &expr.kind {
        ExprKind::StructLit { path, fields, rest } => {
            let is_target = path.segments.last().is_some_and(|s| s.ident.name == struct_name);
            for f in fields {
                if is_target && f.name.name == old_field {
                    if f.value.is_none() {
                        emit(f.name.span, format!("{new_field}: {old_field}"));
                    } else {
                        emit(f.name.span, new_field.to_owned());
                    }
                }
                if let Some(v) = &f.value {
                    collect_field_edits_in_expr(v, struct_name, old_field, new_field, hir, check, emit);
                }
            }
            if let Some(r) = rest {
                collect_field_edits_in_expr(r, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ExprKind::Field { base, field } => {
            collect_field_edits_in_expr(base, struct_name, old_field, new_field, hir, check, emit);
            if field.name == old_field && receiver_matches_struct_via_hir(base, struct_name, hir, check) {
                emit(field.span, new_field.to_owned());
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_field_edits_in_expr(lhs, struct_name, old_field, new_field, hir, check, emit);
            collect_field_edits_in_expr(rhs, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Return { value: Some(inner) }
        | ExprKind::Break { value: Some(inner), .. }
        | ExprKind::Yield { value: inner } => {
            collect_field_edits_in_expr(inner, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::Call { callee, args, .. } => {
            collect_field_edits_in_expr(callee, struct_name, old_field, new_field, hir, check, emit);
            for a in args {
                collect_field_edits_in_expr(&a.value, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ExprKind::MethodCall { base, args, .. } => {
            collect_field_edits_in_expr(base, struct_name, old_field, new_field, hir, check, emit);
            for a in args {
                collect_field_edits_in_expr(&a.value, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ExprKind::Block(b) => {
            collect_field_edits_in_block(b, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_field_edits_in_expr(cond, struct_name, old_field, new_field, hir, check, emit);
            collect_field_edits_in_block(then_branch, struct_name, old_field, new_field, hir, check, emit);
            match else_branch {
                Some(ElseBranch::Block(b)) => {
                    collect_field_edits_in_block(b, struct_name, old_field, new_field, hir, check, emit);
                }
                Some(ElseBranch::If(e)) => {
                    collect_field_edits_in_expr(e, struct_name, old_field, new_field, hir, check, emit);
                }
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_field_edits_in_expr(scrutinee, struct_name, old_field, new_field, hir, check, emit);
            for a in arms {
                collect_field_edits_in_pat(&a.pattern, struct_name, old_field, new_field, emit);
                if let Some(g) = &a.guard {
                    collect_field_edits_in_expr(g, struct_name, old_field, new_field, hir, check, emit);
                }
                collect_field_edits_in_expr(&a.body, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_field_edits_in_expr(iter, struct_name, old_field, new_field, hir, check, emit);
            collect_field_edits_in_block(body, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::While { cond, body, .. } => {
            collect_field_edits_in_expr(cond, struct_name, old_field, new_field, hir, check, emit);
            collect_field_edits_in_block(body, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::Loop { body, .. } | ExprKind::Provide { body, .. } => {
            collect_field_edits_in_block(body, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_field_edits_in_expr(e, struct_name, old_field, new_field, hir, check, emit);
            }
        }
        ExprKind::Closure { body, .. } => {
            collect_field_edits_in_expr(body, struct_name, old_field, new_field, hir, check, emit);
        }
        ExprKind::Index { base, index } => {
            collect_field_edits_in_expr(base, struct_name, old_field, new_field, hir, check, emit);
            collect_field_edits_in_expr(index, struct_name, old_field, new_field, hir, check, emit);
        }
        _ => {}
    }
}

fn receiver_matches_struct_via_hir(
    base: &Expr,
    struct_name: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
) -> bool {
    let (Some(hir), Some(check)) = (hir, check) else {
        return false;
    };
    let Some(f) = hir
        .fns
        .values()
        .find(|f| !hir.is_std_def(f.def_id) && f.span.start <= base.span.start && base.span.end <= f.span.end)
    else {
        return false;
    };
    let Some(body) = &f.body else {
        return false;
    };
    let mut matched = false;
    walk_hir_block_for_field_base(body, base.span, hir, check, struct_name, &mut matched);
    matched
}

fn walk_hir_block_for_field_base(
    block: &slime_hir::HirBlock,
    target_span: Span,
    hir: &HirModule,
    check: &CheckResult,
    struct_name: &str,
    matched: &mut bool,
) {
    if *matched {
        return;
    }
    for st in &block.stmts {
        match &st.kind {
            slime_hir::HirStmtKind::Let { init, .. } => {
                walk_hir_expr_for_field_base(init, target_span, hir, check, struct_name, matched);
            }
            slime_hir::HirStmtKind::Expr { expr, .. } => {
                walk_hir_expr_for_field_base(expr, target_span, hir, check, struct_name, matched);
            }
            slime_hir::HirStmtKind::Assign { target, value, .. } => {
                walk_hir_expr_for_field_base(target, target_span, hir, check, struct_name, matched);
                walk_hir_expr_for_field_base(value, target_span, hir, check, struct_name, matched);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        walk_hir_expr_for_field_base(tail, target_span, hir, check, struct_name, matched);
    }
}

fn walk_hir_expr_for_field_base(
    expr: &slime_hir::HirExpr,
    target_span: Span,
    hir: &HirModule,
    check: &CheckResult,
    struct_name: &str,
    matched: &mut bool,
) {
    if *matched || expr.span.end < target_span.start || expr.span.start > target_span.end {
        return;
    }
    if expr.span == target_span {
        if let Some(ty) = check.expr_types.get(&expr.id) {
            let mut cur = ty;
            while let slime_check::Ty::TypeRef(inner) = cur {
                cur = inner;
            }
            if let slime_check::Ty::Named(did, _) = cur {
                if hir.structs.get(did).is_some_and(|s| s.name == struct_name) {
                    *matched = true;
                    return;
                }
            }
        }
    }
    match &expr.kind {
        slime_hir::HirExprKind::Binary { lhs, rhs, .. } => {
            walk_hir_expr_for_field_base(lhs, target_span, hir, check, struct_name, matched);
            walk_hir_expr_for_field_base(rhs, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::Field { base, .. }
        | slime_hir::HirExprKind::Unary { expr: base, .. }
        | slime_hir::HirExprKind::Return(Some(base)) => {
            walk_hir_expr_for_field_base(base, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::Call { callee, args, .. } => {
            walk_hir_expr_for_field_base(callee, target_span, hir, check, struct_name, matched);
            for a in args {
                walk_hir_expr_for_field_base(&a.value, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::MethodCall { base, args, .. } => {
            walk_hir_expr_for_field_base(base, target_span, hir, check, struct_name, matched);
            for a in args {
                walk_hir_expr_for_field_base(&a.value, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::Block(b) => {
            walk_hir_block_for_field_base(b, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::If { cond, then_branch, else_branch } => {
            walk_hir_expr_for_field_base(cond, target_span, hir, check, struct_name, matched);
            walk_hir_block_for_field_base(then_branch, target_span, hir, check, struct_name, matched);
            if let Some(eb) = else_branch {
                walk_hir_expr_for_field_base(eb, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::Match { scrutinee, arms } => {
            walk_hir_expr_for_field_base(scrutinee, target_span, hir, check, struct_name, matched);
            for arm in arms {
                walk_hir_expr_for_field_base(&arm.body, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::Tuple(es) | slime_hir::HirExprKind::Array(es) => {
            for e in es {
                walk_hir_expr_for_field_base(e, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::StructLit { fields, rest, .. } => {
            for (_, fe, _) in fields {
                walk_hir_expr_for_field_base(fe, target_span, hir, check, struct_name, matched);
            }
            if let Some(r) = rest {
                walk_hir_expr_for_field_base(r, target_span, hir, check, struct_name, matched);
            }
        }
        slime_hir::HirExprKind::Index { base, index } => {
            walk_hir_expr_for_field_base(base, target_span, hir, check, struct_name, matched);
            walk_hir_expr_for_field_base(index, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::Loop { body, .. } => {
            walk_hir_block_for_field_base(body, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::While { cond, body, .. } => {
            walk_hir_expr_for_field_base(cond, target_span, hir, check, struct_name, matched);
            walk_hir_block_for_field_base(body, target_span, hir, check, struct_name, matched);
        }
        slime_hir::HirExprKind::For { iter, body, .. } => {
            walk_hir_expr_for_field_base(iter, target_span, hir, check, struct_name, matched);
            walk_hir_block_for_field_base(body, target_span, hir, check, struct_name, matched);
        }
        _ => {}
    }
}

fn collect_variant_edits_in_item(
    item: &Item,
    enum_name: &str,
    old_variant: &str,
    new_variant: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    match &item.kind {
        ItemKind::Fn(f) => {
            if let Some(b) = &f.body {
                collect_variant_edits_in_block(b, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ItemKind::Impl(im) => {
            for sub in &im.items {
                collect_variant_edits_in_item(sub, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ItemKind::Test(t) => {
            collect_variant_edits_in_block(&t.body, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ItemKind::Mod(m) => {
            if let Some(items) = &m.body {
                for sub in items {
                    collect_variant_edits_in_item(sub, enum_name, old_variant, new_variant, hir, check, emit);
                }
            }
        }
        _ => {}
    }
}

fn collect_variant_edits_in_block(
    block: &Block,
    enum_name: &str,
    old_variant: &str,
    new_variant: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    for st in &block.stmts {
        match &st.kind {
            StmtKind::Let { pattern, init, else_branch, .. } => {
                collect_variant_edits_in_pat(pattern, enum_name, old_variant, new_variant, false, emit);
                collect_variant_edits_in_expr(init, enum_name, old_variant, new_variant, hir, check, emit);
                if let Some(eb) = else_branch {
                    collect_variant_edits_in_block(eb, enum_name, old_variant, new_variant, hir, check, emit);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_variant_edits_in_expr(target, enum_name, old_variant, new_variant, hir, check, emit);
                collect_variant_edits_in_expr(value, enum_name, old_variant, new_variant, hir, check, emit);
            }
            StmtKind::Expr { expr, .. } => {
                collect_variant_edits_in_expr(expr, enum_name, old_variant, new_variant, hir, check, emit);
            }
            StmtKind::Item(it) => {
                collect_variant_edits_in_item(it, enum_name, old_variant, new_variant, hir, check, emit);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_variant_edits_in_expr(tail, enum_name, old_variant, new_variant, hir, check, emit);
    }
}

fn path_matches_enum_variant(path: &AstPath, enum_name: &str, old_variant: &str) -> Option<Span> {
    let n = path.segments.len();
    if n >= 2
        && path.segments[n - 2].ident.name == enum_name
        && path.segments[n - 1].ident.name == old_variant
    {
        return Some(path.segments[n - 1].ident.span);
    }
    None
}

fn collect_variant_edits_in_pat(
    pat: &Pattern,
    enum_name: &str,
    old_variant: &str,
    new_variant: &str,
    enum_hint_matches: bool,
    emit: &mut impl FnMut(Span, String),
) {
    match &pat.kind {
        PatternKind::Path(p) => {
            if let Some(sp) = path_matches_enum_variant(p, enum_name, old_variant) {
                emit(sp, new_variant.to_owned());
            }
        }
        PatternKind::TupleStruct { path, fields } => {
            if let Some(sp) = path_matches_enum_variant(path, enum_name, old_variant) {
                emit(sp, new_variant.to_owned());
            }
            for f in fields {
                collect_variant_edits_in_pat(f, enum_name, old_variant, new_variant, false, emit);
            }
        }
        PatternKind::Struct { path, fields, .. } => {
            if let Some(sp) = path_matches_enum_variant(path, enum_name, old_variant) {
                emit(sp, new_variant.to_owned());
            }
            for f in fields {
                if let Some(sub) = &f.pattern {
                    collect_variant_edits_in_pat(sub, enum_name, old_variant, new_variant, false, emit);
                }
            }
        }
        PatternKind::EnumShorthand { name, payload } => {
            if enum_hint_matches && name.name == old_variant {
                emit(name.span, new_variant.to_owned());
            }
            match payload {
                EnumPatPayload::Unit => {}
                EnumPatPayload::Tuple(ps) => {
                    for p in ps {
                        collect_variant_edits_in_pat(p, enum_name, old_variant, new_variant, false, emit);
                    }
                }
                EnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(sub) = &f.pattern {
                            collect_variant_edits_in_pat(sub, enum_name, old_variant, new_variant, false, emit);
                        }
                    }
                }
            }
        }
        PatternKind::Or(ps) => {
            for p in ps {
                collect_variant_edits_in_pat(p, enum_name, old_variant, new_variant, enum_hint_matches, emit);
            }
        }
        PatternKind::Tuple(ps) | PatternKind::Slice(ps) => {
            for p in ps {
                collect_variant_edits_in_pat(p, enum_name, old_variant, new_variant, false, emit);
            }
        }
        _ => {}
    }
}

fn collect_variant_edits_in_expr(
    expr: &Expr,
    enum_name: &str,
    old_variant: &str,
    new_variant: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, String),
) {
    match &expr.kind {
        ExprKind::Path(p) => {
            if let Some(sp) = path_matches_enum_variant(p, enum_name, old_variant) {
                emit(sp, new_variant.to_owned());
            }
        }
        ExprKind::Field { base, field } => {
            if field.name == old_variant {
                if let ExprKind::Path(p) = &base.kind {
                    if p.segments.last().is_some_and(|s| s.ident.name == enum_name) {
                        emit(field.span, new_variant.to_owned());
                    }
                }
            }
            collect_variant_edits_in_expr(base, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::MethodCall { base, method, args, .. } => {
            if method.name == old_variant {
                if let ExprKind::Path(p) = &base.kind {
                    if p.segments.last().is_some_and(|s| s.ident.name == enum_name) {
                        emit(method.span, new_variant.to_owned());
                    }
                }
            }
            collect_variant_edits_in_expr(base, enum_name, old_variant, new_variant, hir, check, emit);
            for a in args {
                collect_variant_edits_in_expr(&a.value, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_variant_edits_in_expr(callee, enum_name, old_variant, new_variant, hir, check, emit);
            for a in args {
                collect_variant_edits_in_expr(&a.value, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ExprKind::StructLit { path, fields, rest } => {
            if let Some(sp) = path_matches_enum_variant(path, enum_name, old_variant) {
                emit(sp, new_variant.to_owned());
            }
            for f in fields {
                if let Some(v) = &f.value {
                    collect_variant_edits_in_expr(v, enum_name, old_variant, new_variant, hir, check, emit);
                }
            }
            if let Some(r) = rest {
                collect_variant_edits_in_expr(r, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            let hint_matches = scrutinee_is_enum(scrutinee, arms, enum_name, hir, check);
            collect_variant_edits_in_expr(scrutinee, enum_name, old_variant, new_variant, hir, check, emit);
            for arm in arms {
                collect_variant_edits_in_pat(
                    &arm.pattern,
                    enum_name,
                    old_variant,
                    new_variant,
                    hint_matches,
                    emit,
                );
                if let Some(g) = &arm.guard {
                    collect_variant_edits_in_expr(g, enum_name, old_variant, new_variant, hir, check, emit);
                }
                collect_variant_edits_in_expr(&arm.body, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } | ExprKind::Provide { body: b, .. } => {
            collect_variant_edits_in_block(b, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_variant_edits_in_expr(cond, enum_name, old_variant, new_variant, hir, check, emit);
            collect_variant_edits_in_block(then_branch, enum_name, old_variant, new_variant, hir, check, emit);
            match else_branch {
                Some(ElseBranch::Block(b)) => {
                    collect_variant_edits_in_block(b, enum_name, old_variant, new_variant, hir, check, emit);
                }
                Some(ElseBranch::If(e)) => {
                    collect_variant_edits_in_expr(e, enum_name, old_variant, new_variant, hir, check, emit);
                }
                None => {}
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_variant_edits_in_expr(lhs, enum_name, old_variant, new_variant, hir, check, emit);
            collect_variant_edits_in_expr(rhs, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Return { value: Some(inner) }
        | ExprKind::Break { value: Some(inner), .. }
        | ExprKind::Yield { value: inner } => {
            collect_variant_edits_in_expr(inner, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::For { iter, body, .. } => {
            collect_variant_edits_in_expr(iter, enum_name, old_variant, new_variant, hir, check, emit);
            collect_variant_edits_in_block(body, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::While { cond, body, .. } => {
            collect_variant_edits_in_expr(cond, enum_name, old_variant, new_variant, hir, check, emit);
            collect_variant_edits_in_block(body, enum_name, old_variant, new_variant, hir, check, emit);
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_variant_edits_in_expr(e, enum_name, old_variant, new_variant, hir, check, emit);
            }
        }
        ExprKind::Closure { body, .. } => {
            collect_variant_edits_in_expr(body, enum_name, old_variant, new_variant, hir, check, emit);
        }
        _ => {}
    }
}

fn scrutinee_is_enum(
    scrutinee: &Expr,
    arms: &[MatchArm],
    enum_name: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
) -> bool {
    if let (Some(h), Some(c)) = (hir, check) {
        if let Some(e) = resolve_match_enum(scrutinee, arms, h, Some(c)) {
            return e.name == enum_name;
        }
    }
    arms.iter().any(|a| pattern_names_enum(&a.pattern, enum_name))
}

fn pattern_names_enum(pat: &Pattern, enum_name: &str) -> bool {
    match &pat.kind {
        PatternKind::Path(p) | PatternKind::TupleStruct { path: p, .. } | PatternKind::Struct { path: p, .. } => {
            p.segments.len() >= 2 && p.segments[p.segments.len() - 2].ident.name == enum_name
        }
        PatternKind::Or(ps) => ps.iter().any(|p| pattern_names_enum(p, enum_name)),
        _ => false,
    }
}

fn collect_matches_for_enum(
    item: &Item,
    enum_name: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, &[MatchArm]),
) {
    match &item.kind {
        ItemKind::Fn(f) => {
            if let Some(b) = &f.body {
                collect_matches_in_block(b, enum_name, hir, check, emit);
            }
        }
        ItemKind::Impl(im) => {
            for sub in &im.items {
                collect_matches_for_enum(sub, enum_name, hir, check, emit);
            }
        }
        ItemKind::Test(t) => collect_matches_in_block(&t.body, enum_name, hir, check, emit),
        _ => {}
    }
}

fn collect_matches_in_block(
    block: &Block,
    enum_name: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, &[MatchArm]),
) {
    for st in &block.stmts {
        match &st.kind {
            StmtKind::Let { init, .. } => collect_matches_in_expr(init, enum_name, hir, check, emit),
            StmtKind::Expr { expr, .. } => collect_matches_in_expr(expr, enum_name, hir, check, emit),
            StmtKind::Assign { value, .. } => collect_matches_in_expr(value, enum_name, hir, check, emit),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_matches_in_expr(tail, enum_name, hir, check, emit);
    }
}

fn collect_matches_in_expr(
    expr: &Expr,
    enum_name: &str,
    hir: Option<&HirModule>,
    check: Option<&CheckResult>,
    emit: &mut impl FnMut(Span, &[MatchArm]),
) {
    match &expr.kind {
        ExprKind::Match { scrutinee, arms } => {
            if scrutinee_is_enum(scrutinee, arms, enum_name, hir, check) {
                emit(expr.span, arms);
            }
            for arm in arms {
                collect_matches_in_expr(&arm.body, enum_name, hir, check, emit);
            }
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => {
            collect_matches_in_block(b, enum_name, hir, check, emit);
        }
        ExprKind::If { then_branch, else_branch, .. } => {
            collect_matches_in_block(then_branch, enum_name, hir, check, emit);
            if let Some(ElseBranch::Block(b)) = else_branch {
                collect_matches_in_block(b, enum_name, hir, check, emit);
            } else if let Some(ElseBranch::If(e)) = else_branch {
                collect_matches_in_expr(e, enum_name, hir, check, emit);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_matches_in_expr(callee, enum_name, hir, check, emit);
            for a in args {
                collect_matches_in_expr(&a.value, enum_name, hir, check, emit);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_matches_in_expr(lhs, enum_name, hir, check, emit);
            collect_matches_in_expr(rhs, enum_name, hir, check, emit);
        }
        ExprKind::Return { value: Some(inner) }
        | ExprKind::Unary { expr: inner, .. }
        | ExprKind::Closure { body: inner, .. } => {
            collect_matches_in_expr(inner, enum_name, hir, check, emit);
        }
        ExprKind::For { body, .. } | ExprKind::While { body, .. } => {
            collect_matches_in_block(body, enum_name, hir, check, emit);
        }
        _ => {}
    }
}

fn find_match_at(ast: &ast::Module, offset: u32) -> Option<(&Expr, &[MatchArm], Span)> {
    for item in &ast.items {
        if let Some(hit) = find_match_in_item(item, offset) {
            return Some(hit);
        }
    }
    None
}

fn find_match_in_item(item: &Item, offset: u32) -> Option<(&Expr, &[MatchArm], Span)> {
    match &item.kind {
        ItemKind::Fn(f) => f.body.as_ref().and_then(|b| find_match_in_block(b, offset)),
        ItemKind::Impl(im) => im.items.iter().find_map(|s| find_match_in_item(s, offset)),
        ItemKind::Test(t) => find_match_in_block(&t.body, offset),
        _ => None,
    }
}

fn find_match_in_block(block: &Block, offset: u32) -> Option<(&Expr, &[MatchArm], Span)> {
    for st in &block.stmts {
        let e = match &st.kind {
            StmtKind::Let { init, .. } => Some(init),
            StmtKind::Expr { expr, .. } => Some(expr),
            StmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            if let Some(hit) = find_match_in_expr(e, offset) {
                return Some(hit);
            }
        }
    }
    block.tail.as_deref().and_then(|t| find_match_in_expr(t, offset))
}

fn find_match_in_expr(expr: &Expr, offset: u32) -> Option<(&Expr, &[MatchArm], Span)> {
    if !span_contains(expr.span, offset) {
        return None;
    }
    match &expr.kind {
        ExprKind::Match { scrutinee, arms } => {
            for arm in arms {
                if let Some(inner) = find_match_in_expr(&arm.body, offset) {
                    return Some(inner);
                }
            }
            Some((scrutinee, arms, expr.span))
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => find_match_in_block(b, offset),
        ExprKind::If { then_branch, else_branch, .. } => find_match_in_block(then_branch, offset)
            .or_else(|| match else_branch {
                Some(ElseBranch::Block(b)) => find_match_in_block(b, offset),
                Some(ElseBranch::If(e)) => find_match_in_expr(e, offset),
                None => None,
            }),
        ExprKind::For { body, .. } | ExprKind::While { body, .. } => find_match_in_block(body, offset),
        _ => None,
    }
}

fn arm_is_catch_all(arm: &MatchArm) -> bool {
    arm.guard.is_none()
        && matches!(
            arm.pattern.kind,
            PatternKind::Wildcard | PatternKind::Ident { subpattern: None, .. }
        )
}

fn collect_covered_variants(pat: &Pattern, out: &mut BTreeSet<String>) {
    match &pat.kind {
        PatternKind::Path(p) | PatternKind::TupleStruct { path: p, .. } | PatternKind::Struct { path: p, .. } => {
            if let Some(last) = p.segments.last() {
                out.insert(last.ident.name.clone());
            }
        }
        PatternKind::EnumShorthand { name, .. } => {
            out.insert(name.name.clone());
        }
        PatternKind::Or(ps) => {
            for p in ps {
                collect_covered_variants(p, out);
            }
        }
        _ => {}
    }
}

fn resolve_match_enum<'a>(
    scrutinee: &Expr,
    arms: &[MatchArm],
    hir: &'a HirModule,
    check: Option<&CheckResult>,
) -> Option<&'a slime_hir::HirEnum> {
    if let Some(c) = check {
        for f in hir.fns.values() {
            if hir.is_std_def(f.def_id) {
                continue;
            }
            if let Some(b) = &f.body {
                if let Some(did) = find_enum_def_for_scrutinee(b, scrutinee.span, c) {
                    if let Some(e) = hir.enums.get(&did) {
                        return Some(e);
                    }
                }
            }
        }
    }
    for arm in arms {
        if let Some(name) = match &arm.pattern.kind {
            PatternKind::Path(p) | PatternKind::TupleStruct { path: p, .. } | PatternKind::Struct { path: p, .. }
                if p.segments.len() >= 2 =>
            {
                Some(p.segments[p.segments.len() - 2].ident.name.as_str())
            }
            _ => None,
        } {
            if let Some(e) = hir.enums.values().find(|e| e.name == name) {
                return Some(e);
            }
        }
    }
    None
}

fn find_enum_def_for_scrutinee(
    block: &slime_hir::HirBlock,
    target_span: Span,
    check: &CheckResult,
) -> Option<slime_hir::DefId> {
    for st in &block.stmts {
        let e = match &st.kind {
            slime_hir::HirStmtKind::Let { init, .. } => Some(init),
            slime_hir::HirStmtKind::Expr { expr, .. } => Some(expr),
            slime_hir::HirStmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            if let Some(d) = find_enum_def_in_expr(e, target_span, check) {
                return Some(d);
            }
        }
    }
    block
        .tail
        .as_deref()
        .and_then(|t| find_enum_def_in_expr(t, target_span, check))
}

fn find_enum_def_in_expr(
    expr: &slime_hir::HirExpr,
    target_span: Span,
    check: &CheckResult,
) -> Option<slime_hir::DefId> {
    if expr.span == target_span {
        let mut cur = check.expr_types.get(&expr.id)?;
        while let slime_check::Ty::TypeRef(inner) = cur {
            cur = inner;
        }
        if let slime_check::Ty::Named(did, _) = cur {
            return Some(*did);
        }
    }
    match &expr.kind {
        slime_hir::HirExprKind::Match { scrutinee, arms } => {
            find_enum_def_in_expr(scrutinee, target_span, check).or_else(|| {
                arms.iter()
                    .find_map(|a| find_enum_def_in_expr(&a.body, target_span, check))
            })
        }
        slime_hir::HirExprKind::Block(b) => find_enum_def_for_scrutinee(b, target_span, check),
        slime_hir::HirExprKind::If { then_branch, else_branch, .. } => {
            find_enum_def_for_scrutinee(then_branch, target_span, check).or_else(|| {
                else_branch
                    .as_deref()
                    .and_then(|e| find_enum_def_in_expr(e, target_span, check))
            })
        }
        _ => None,
    }
}

fn find_let_stmt_for_local<'a>(
    ast: &'a ast::Module,
    name: &str,
    local_span: Span,
) -> Option<(&'a Stmt, &'a Expr)> {
    for item in &ast.items {
        let body = match &item.kind {
            ItemKind::Fn(f) => f.body.as_ref(),
            ItemKind::Test(t) => Some(&t.body),
            _ => None,
        };
        if let Some(b) = body {
            if let Some(hit) = find_let_in_block(b, name, local_span) {
                return Some(hit);
            }
        }
    }
    None
}

fn find_let_in_block<'a>(
    block: &'a Block,
    name: &str,
    local_span: Span,
) -> Option<(&'a Stmt, &'a Expr)> {
    for st in &block.stmts {
        if let StmtKind::Let { pattern, init, .. } = &st.kind {
            if let PatternKind::Ident { name: ident, .. } = &pattern.kind {
                if ident.name == name && st.span.start <= local_span.start && local_span.start <= st.span.end {
                    return Some((st, init));
                }
            }
            if let ExprKind::Block(b) = &init.kind {
                if let Some(hit) = find_let_in_block(b, name, local_span) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

fn find_call_expr_at(ast: &ast::Module, offset: u32) -> Option<(Span, String, &[CallArg])> {
    for item in &ast.items {
        let body = match &item.kind {
            ItemKind::Fn(f) => f.body.as_ref(),
            ItemKind::Test(t) => Some(&t.body),
            _ => None,
        };
        if let Some(b) = body {
            if let Some(hit) = find_call_in_block(b, offset) {
                return Some(hit);
            }
        }
    }
    None
}

fn find_call_in_block(block: &Block, offset: u32) -> Option<(Span, String, &[CallArg])> {
    for st in &block.stmts {
        let e = match &st.kind {
            StmtKind::Let { init, .. } => Some(init),
            StmtKind::Expr { expr, .. } => Some(expr),
            StmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            if let Some(hit) = find_call_in_expr(e, offset) {
                return Some(hit);
            }
        }
    }
    block.tail.as_deref().and_then(|t| find_call_in_expr(t, offset))
}

fn find_call_in_expr(expr: &Expr, offset: u32) -> Option<(Span, String, &[CallArg])> {
    if !span_contains(expr.span, offset) {
        return None;
    }
    match &expr.kind {
        ExprKind::Call { callee, args, .. } => {
            for a in args {
                if let Some(inner) = find_call_in_expr(&a.value, offset) {
                    return Some(inner);
                }
            }
            if let ExprKind::Path(p) = &callee.kind {
                if let Some(id) = p.as_ident() {
                    return Some((expr.span, id.name.clone(), args));
                }
            }
            None
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            find_call_in_expr(lhs, offset).or_else(|| find_call_in_expr(rhs, offset))
        }
        ExprKind::Block(b) => find_call_in_block(b, offset),
        _ => None,
    }
}

fn find_method_or_fn_at(
    ast: &ast::Module,
    offset: u32,
) -> Option<(Option<String>, &ast::FnItem, Span, Option<&ast::ImplItem>)> {
    for item in &ast.items {
        if !span_contains(item.span, offset) {
            continue;
        }
        match &item.kind {
            ItemKind::Fn(f) => return Some((None, f, item.span, None)),
            ItemKind::Impl(im) => {
                for sub in &im.items {
                    if span_contains(sub.span, offset) {
                        if let ItemKind::Fn(f) = &sub.kind {
                            let ow = type_expr_head_name(&im.target).map(str::to_owned);
                            return Some((ow, f, sub.span, Some(im)));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_replace_call_edits(
    item: &Item,
    src: &str,
    old_fn: &str,
    new_fn: &str,
    arg_order: &[usize],
    emit: &mut impl FnMut(Span, String),
) {
    match &item.kind {
        ItemKind::Fn(f) => {
            if let Some(b) = &f.body {
                collect_replace_call_in_block(b, src, old_fn, new_fn, arg_order, emit);
            }
        }
        ItemKind::Impl(im) => {
            for sub in &im.items {
                collect_replace_call_edits(sub, src, old_fn, new_fn, arg_order, emit);
            }
        }
        ItemKind::Test(t) => collect_replace_call_in_block(&t.body, src, old_fn, new_fn, arg_order, emit),
        _ => {}
    }
}

fn collect_replace_call_in_block(
    block: &Block,
    src: &str,
    old_fn: &str,
    new_fn: &str,
    arg_order: &[usize],
    emit: &mut impl FnMut(Span, String),
) {
    for st in &block.stmts {
        match &st.kind {
            StmtKind::Let { init, .. } => collect_replace_call_in_expr(init, src, old_fn, new_fn, arg_order, emit),
            StmtKind::Expr { expr, .. } => collect_replace_call_in_expr(expr, src, old_fn, new_fn, arg_order, emit),
            StmtKind::Assign { value, .. } => collect_replace_call_in_expr(value, src, old_fn, new_fn, arg_order, emit),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_replace_call_in_expr(tail, src, old_fn, new_fn, arg_order, emit);
    }
}

fn collect_replace_call_in_expr(
    expr: &Expr,
    src: &str,
    old_fn: &str,
    new_fn: &str,
    arg_order: &[usize],
    emit: &mut impl FnMut(Span, String),
) {
    match &expr.kind {
        ExprKind::Call { callee, args, .. } => {
            let matches = matches!(
                &callee.kind,
                ExprKind::Path(p) if p.segments.iter().map(|s| s.ident.name.as_str()).collect::<Vec<_>>().join(".") == old_fn
            );
            if matches {
                let ordered: Vec<&str> = if arg_order.is_empty() {
                    args.iter()
                        .filter_map(|a| src.get(a.span.start as usize..a.span.end as usize))
                        .collect()
                } else {
                    arg_order
                        .iter()
                        .filter_map(|&idx| args.get(idx))
                        .filter_map(|a| src.get(a.span.start as usize..a.span.end as usize))
                        .collect()
                };
                if arg_order.is_empty() || ordered.len() == arg_order.len() {
                    emit(expr.span, format!("{new_fn}({})", ordered.join(", ")));
                    return;
                }
            }
            for a in args {
                collect_replace_call_in_expr(&a.value, src, old_fn, new_fn, arg_order, emit);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_replace_call_in_expr(lhs, src, old_fn, new_fn, arg_order, emit);
            collect_replace_call_in_expr(rhs, src, old_fn, new_fn, arg_order, emit);
        }
        ExprKind::Block(b) => collect_replace_call_in_block(b, src, old_fn, new_fn, arg_order, emit),
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_replace_call_in_expr(cond, src, old_fn, new_fn, arg_order, emit);
            collect_replace_call_in_block(then_branch, src, old_fn, new_fn, arg_order, emit);
            if let Some(ElseBranch::Block(b)) = else_branch {
                collect_replace_call_in_block(b, src, old_fn, new_fn, arg_order, emit);
            }
        }
        _ => {}
    }
}

fn find_local_type_in_block(
    block: &slime_hir::HirBlock,
    target: slime_hir::LocalId,
    hir: &HirModule,
    check: &CheckResult,
) -> Option<String> {
    for st in &block.stmts {
        if let slime_hir::HirStmtKind::Let { pattern, init, .. } = &st.kind {
            if let slime_hir::HirPatternKind::Binding { local, .. } = &pattern.kind {
                if *local == target {
                    if let Some(ty) = check.expr_types.get(&init.id) {
                        return Some(ty.display(hir));
                    }
                }
            }
            if let slime_hir::HirExprKind::Block(b) = &init.kind {
                if let Some(hit) = find_local_type_in_block(b, target, hir, check) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

fn find_expr_type_exact(
    f: &HirFn,
    hir: &HirModule,
    check: &CheckResult,
    start: u32,
    end: u32,
) -> Option<String> {
    let body = f.body.as_ref()?;
    let target = Span::new(f.span.file, start, end);
    let mut found = None;
    walk_hir_for_exact_ty(body, target, hir, check, &mut found);
    found
}

fn walk_hir_for_exact_ty(
    block: &slime_hir::HirBlock,
    target: Span,
    hir: &HirModule,
    check: &CheckResult,
    out: &mut Option<String>,
) {
    if out.is_some() {
        return;
    }
    for st in &block.stmts {
        let e = match &st.kind {
            slime_hir::HirStmtKind::Let { init, .. } => Some(init),
            slime_hir::HirStmtKind::Expr { expr, .. } => Some(expr),
            slime_hir::HirStmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            walk_hir_expr_for_exact_ty(e, target, hir, check, out);
        }
    }
    if let Some(tail) = &block.tail {
        walk_hir_expr_for_exact_ty(tail, target, hir, check, out);
    }
}

fn walk_hir_expr_for_exact_ty(
    expr: &slime_hir::HirExpr,
    target: Span,
    hir: &HirModule,
    check: &CheckResult,
    out: &mut Option<String>,
) {
    if out.is_some() || expr.span.end < target.start || expr.span.start > target.end {
        return;
    }
    if expr.span.start == target.start && expr.span.end == target.end {
        if let Some(ty) = check.expr_types.get(&expr.id) {
            *out = Some(ty.display(hir));
            return;
        }
    }
    match &expr.kind {
        slime_hir::HirExprKind::Binary { lhs, rhs, .. } => {
            walk_hir_expr_for_exact_ty(lhs, target, hir, check, out);
            walk_hir_expr_for_exact_ty(rhs, target, hir, check, out);
        }
        slime_hir::HirExprKind::Call { callee, args, .. } => {
            walk_hir_expr_for_exact_ty(callee, target, hir, check, out);
            for a in args {
                walk_hir_expr_for_exact_ty(&a.value, target, hir, check, out);
            }
        }
        slime_hir::HirExprKind::MethodCall { base, args, .. } => {
            walk_hir_expr_for_exact_ty(base, target, hir, check, out);
            for a in args {
                walk_hir_expr_for_exact_ty(&a.value, target, hir, check, out);
            }
        }
        slime_hir::HirExprKind::Block(b) => walk_hir_for_exact_ty(b, target, hir, check, out),
        slime_hir::HirExprKind::If { cond, then_branch, else_branch } => {
            walk_hir_expr_for_exact_ty(cond, target, hir, check, out);
            walk_hir_for_exact_ty(then_branch, target, hir, check, out);
            if let Some(eb) = else_branch {
                walk_hir_expr_for_exact_ty(eb, target, hir, check, out);
            }
        }
        _ => {}
    }
}

fn block_loop_depth(block: &Block, depth: usize) -> usize {
    let mut best = depth;
    for st in &block.stmts {
        let e = match &st.kind {
            StmtKind::Let { init, .. } => Some(init),
            StmtKind::Expr { expr, .. } => Some(expr),
            StmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            best = best.max(expr_loop_depth(e, depth));
        }
    }
    if let Some(tail) = &block.tail {
        best = best.max(expr_loop_depth(tail, depth));
    }
    best
}

fn expr_loop_depth(expr: &Expr, depth: usize) -> usize {
    match &expr.kind {
        ExprKind::For { body, .. } | ExprKind::While { body, .. } | ExprKind::Loop { body, .. } => {
            block_loop_depth(body, depth + 1)
        }
        ExprKind::Block(b) | ExprKind::Provide { body: b, .. } => block_loop_depth(b, depth),
        ExprKind::If { then_branch, else_branch, .. } => {
            let t = block_loop_depth(then_branch, depth);
            let e = match else_branch {
                Some(ElseBranch::Block(b)) => block_loop_depth(b, depth),
                Some(ElseBranch::If(inner)) => expr_loop_depth(inner, depth),
                None => depth,
            };
            t.max(e)
        }
        ExprKind::Match { arms, .. } => arms
            .iter()
            .map(|a| expr_loop_depth(&a.body, depth))
            .max()
            .unwrap_or(depth),
        _ => depth,
    }
}

fn block_calls_name(block: &Block, name: &str) -> bool {
    for st in &block.stmts {
        let e = match &st.kind {
            StmtKind::Let { init, .. } => Some(init),
            StmtKind::Expr { expr, .. } => Some(expr),
            StmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            if expr_calls_name(e, name) {
                return true;
            }
        }
    }
    block.tail.as_deref().is_some_and(|t| expr_calls_name(t, name))
}

fn expr_calls_name(expr: &Expr, name: &str) -> bool {
    match &expr.kind {
        ExprKind::Call { callee, args, .. } => {
            let hit = matches!(
                &callee.kind,
                ExprKind::Path(p) if p.segments.last().is_some_and(|s| s.ident.name == name)
            );
            hit || args.iter().any(|a| expr_calls_name(&a.value, name))
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            expr_calls_name(lhs, name) || expr_calls_name(rhs, name)
        }
        ExprKind::Block(b) | ExprKind::For { body: b, .. } | ExprKind::While { body: b, .. } | ExprKind::Loop { body: b, .. } => {
            block_calls_name(b, name)
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            expr_calls_name(cond, name)
                || block_calls_name(then_branch, name)
                || match else_branch {
                    Some(ElseBranch::Block(b)) => block_calls_name(b, name),
                    Some(ElseBranch::If(e)) => expr_calls_name(e, name),
                    None => false,
                }
        }
        ExprKind::Match { arms, .. } => arms.iter().any(|a| expr_calls_name(&a.body, name)),
        _ => false,
    }
}

/// Counts maximum control-flow nesting depth inside a parsed source snippet (used by Slime lints).
pub fn parse_max_control_nesting(src: &str, edition: Edition) -> usize {
    let parsed = parse_ast_with_edition(FileId::DUMMY, src, edition);
    let mut best = 0usize;
    for item in &parsed.module.items {
        if let ItemKind::Fn(f) = &item.kind {
            if let Some(b) = &f.body {
                best = best.max(block_control_depth(b, 0));
            }
        }
    }
    best
}

fn block_control_depth(block: &Block, depth: usize) -> usize {
    let mut best = depth;
    for st in &block.stmts {
        let e = match &st.kind {
            StmtKind::Let { init, .. } => Some(init),
            StmtKind::Expr { expr, .. } => Some(expr),
            StmtKind::Assign { value, .. } => Some(value),
            _ => None,
        };
        if let Some(e) = e {
            best = best.max(expr_control_depth(e, depth));
        }
    }
    if let Some(tail) = &block.tail {
        best = best.max(expr_control_depth(tail, depth));
    }
    best
}

fn expr_control_depth(expr: &Expr, depth: usize) -> usize {
    match &expr.kind {
        ExprKind::For { body, .. } | ExprKind::While { body, .. } | ExprKind::Loop { body, .. } => {
            block_control_depth(body, depth + 1)
        }
        ExprKind::If { then_branch, else_branch, .. } => {
            let t = block_control_depth(then_branch, depth + 1);
            let e = match else_branch {
                Some(ElseBranch::Block(b)) => block_control_depth(b, depth + 1),
                Some(ElseBranch::If(inner)) => expr_control_depth(inner, depth),
                None => depth,
            };
            t.max(e)
        }
        ExprKind::Match { arms, .. } => arms
            .iter()
            .map(|a| expr_control_depth(&a.body, depth + 1))
            .max()
            .unwrap_or(depth + 1),
        ExprKind::Block(b) | ExprKind::Provide { body: b, .. } => block_control_depth(b, depth),
        _ => depth,
    }
}

/// Collects byte spans of shorthand struct-literal (`Pair { a }`) and struct-pattern
/// (`Pair { a }`) field identifiers so local renames expand them to `a: new_name`.
pub(crate) fn shorthand_field_spans(ast: &ast::Module, name: &str) -> BTreeSet<(u32, u32)> {
    let mut out = BTreeSet::new();
    for item in &ast.items {
        collect_shorthand_in_item(item, name, &mut out);
    }
    out
}

fn collect_shorthand_in_item(item: &Item, name: &str, out: &mut BTreeSet<(u32, u32)>) {
    match &item.kind {
        ItemKind::Fn(f) => {
            if let Some(b) = &f.body {
                collect_shorthand_in_block(b, name, out);
            }
        }
        ItemKind::Impl(im) => {
            for sub in &im.items {
                collect_shorthand_in_item(sub, name, out);
            }
        }
        ItemKind::Test(t) => collect_shorthand_in_block(&t.body, name, out),
        _ => {}
    }
}

fn collect_shorthand_in_block(block: &Block, name: &str, out: &mut BTreeSet<(u32, u32)>) {
    for st in &block.stmts {
        match &st.kind {
            StmtKind::Let { pattern, init, else_branch, .. } => {
                collect_shorthand_in_pat(pattern, name, out);
                collect_shorthand_in_expr(init, name, out);
                if let Some(eb) = else_branch {
                    collect_shorthand_in_block(eb, name, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_shorthand_in_expr(target, name, out);
                collect_shorthand_in_expr(value, name, out);
            }
            StmtKind::Expr { expr, .. } => collect_shorthand_in_expr(expr, name, out),
            StmtKind::Item(it) => collect_shorthand_in_item(it, name, out),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_shorthand_in_expr(tail, name, out);
    }
}

fn collect_shorthand_in_pat(pat: &Pattern, name: &str, out: &mut BTreeSet<(u32, u32)>) {
    match &pat.kind {
        PatternKind::Struct { fields, .. } => {
            for f in fields {
                if f.pattern.is_none() && f.name.name == name {
                    out.insert((f.name.span.start, f.name.span.end));
                }
                if let Some(sub) = &f.pattern {
                    collect_shorthand_in_pat(sub, name, out);
                }
            }
        }
        PatternKind::Tuple(ps) | PatternKind::Slice(ps) | PatternKind::Or(ps) => {
            ps.iter().for_each(|p| collect_shorthand_in_pat(p, name, out));
        }
        PatternKind::TupleStruct { fields, .. } => {
            fields.iter().for_each(|p| collect_shorthand_in_pat(p, name, out));
        }
        _ => {}
    }
}

fn collect_shorthand_in_expr(expr: &Expr, name: &str, out: &mut BTreeSet<(u32, u32)>) {
    match &expr.kind {
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if f.value.is_none() && f.name.name == name {
                    out.insert((f.name.span.start, f.name.span.end));
                }
                if let Some(v) = &f.value {
                    collect_shorthand_in_expr(v, name, out);
                }
            }
            if let Some(r) = rest {
                collect_shorthand_in_expr(r, name, out);
            }
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } | ExprKind::Provide { body: b, .. } => {
            collect_shorthand_in_block(b, name, out);
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_shorthand_in_expr(cond, name, out);
            collect_shorthand_in_block(then_branch, name, out);
            if let Some(ElseBranch::Block(b)) = else_branch {
                collect_shorthand_in_block(b, name, out);
            } else if let Some(ElseBranch::If(e)) = else_branch {
                collect_shorthand_in_expr(e, name, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_shorthand_in_expr(scrutinee, name, out);
            for a in arms {
                collect_shorthand_in_pat(&a.pattern, name, out);
                collect_shorthand_in_expr(&a.body, name, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_shorthand_in_expr(iter, name, out);
            collect_shorthand_in_block(body, name, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_shorthand_in_expr(cond, name, out);
            collect_shorthand_in_block(body, name, out);
        }
        ExprKind::Call { callee, args, .. } => {
            collect_shorthand_in_expr(callee, name, out);
            for a in args {
                collect_shorthand_in_expr(&a.value, name, out);
            }
        }
        ExprKind::MethodCall { base, args, .. } => {
            collect_shorthand_in_expr(base, name, out);
            for a in args {
                collect_shorthand_in_expr(&a.value, name, out);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_shorthand_in_expr(lhs, name, out);
            collect_shorthand_in_expr(rhs, name, out);
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Return { value: Some(inner) }
        | ExprKind::Break { value: Some(inner), .. }
        | ExprKind::Yield { value: inner }
        | ExprKind::Closure { body: inner, .. } => {
            collect_shorthand_in_expr(inner, name, out);
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_shorthand_in_expr(e, name, out);
            }
        }
        _ => {}
    }
}

/// Counts literal/placeholder markers (`todo`, `panic`) inside a slice of Slime code.
pub fn has_placeholder_trap_call(src: &str, edition: Edition) -> bool {
    let toks = lex_with_edition(FileId::DUMMY, src, edition).tokens;
    toks.iter().any(|t| {
        matches!(&t.kind, TokenKind::Ident(n) if n == "todo" || n == "panic" || n == "unimplemented")
    })
}
