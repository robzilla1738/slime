//! Multi-file incremental [`SlimeDb`] query store powering `slime lsp` and `slime query --json`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::sync::OnceLock;
use std::time::Instant;

mod reuse;

use slime_check::{
    check_module_for_target, check_module_incremental, try_check_module_incremental_owned,
    try_check_module_incremental_rekeyed, CheckResult, OwnedCheckOutcome,
};
use slime_pkg::TargetKind;
use slime_diagnostics::{
    render_diagnostics_human, render_diagnostics_json, ColorMode, Diagnostic, FileId, RenderConfig,
    SourceMap, Span,
};
use slime_hir::{lower_module_for_target, relower_module, DefHash, DefId, HirModule, ModuleId};
use slime_syntax::{
    ast, format_source_with_edition, parse_with_edition, reparse_module_range,
    reparse_module_recovering, Edition,
};

use crate::hash::{
    compute_def_fingerprints, compute_def_fingerprints_reusing, fn_key,
    update_def_fingerprints_for_changed, update_def_fingerprints_in_place, FileFingerprints,
};
use crate::index::{CompletionItem, DocumentSymbol, FileIndex, HoverInfo, Location};
use crate::mir_gc::SpecializationGc;
use crate::workspace::WorkspaceState;

/// Detailed incremental invalidation report returned by [`SlimeDb::set_file`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateReport {
    /// Updated file ID.
    pub file: FileId,
    /// Monotonically incremented file revision number.
    pub revision: u64,
    /// True if exact content matched OR semantic signature+body hashes were unchanged
    /// (whitespace/comment-only edit; `slime-check` skipped!).
    pub cache_hit: bool,
    /// True if `slime-check` was skipped entirely for this edit.
    pub check_skipped: bool,
    /// Definitions whose **signature** hash changed (invalidates direct callers).
    pub changed_sigs: Vec<String>,
    /// Definitions whose **body** hash changed while signature stayed identical.
    pub changed_bodies: Vec<String>,
    /// Definitions checked from scratch in the current revision.
    /// The module signature and type contract passes run on every semantic change.
    pub rechecked_defs: Vec<String>,
    /// Definitions whose checked results were retained.
    pub reused_defs: Vec<String>,
    /// Verified MIR function bodies retained from a prior clean revision.
    pub mir_reused_functions: usize,
    /// Unreachable generic MIR specializations evicted by reference-counted GC.
    pub mir_evicted_specializations: usize,
    /// Navigation index retained because the source and indexed semantics agree.
    pub index_reused: bool,
    /// Function navigation entries relocated from a prior clean index.
    pub navigation_reused_functions: usize,
    /// Changes to generic parameters and constraints.
    pub changed_generics: Vec<String>,
    /// Changes to function or test capability and allocation contracts.
    pub changed_effects: Vec<String>,
    /// Whether this revision switched layout.
    pub target_changed: bool,
    /// Whether module attributes, imports or implementation context changed.
    pub config_changed: bool,
    /// Direct callers safely reused because only a callee's body changed.
    pub reused_callers: Vec<String>,
    /// Minimal test names transitively impacted by this edit.
    pub affected_tests: Vec<String>,
    /// Wall-clock update duration in microseconds.
    pub elapsed_us: u64,
}

/// Errors returned by [`SlimeDb::query_json`] or file lookup helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryError {
    /// Referenced file path or ID is not loaded in the database.
    UnknownFile(String),
    /// Unknown `query_json` command name.
    UnknownQuery(String),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryError::UnknownFile(name) => write!(f, "file not loaded in slime-db: {name}"),
            QueryError::UnknownQuery(q) => write!(f, "unknown query kind: {q}"),
        }
    }
}

impl std::error::Error for QueryError {}

/// Minimal clean state retained across invalid edits for recovery without
/// duplicating the AST, diagnostics, or navigation index in memory.
///
/// For pure same-binding `Fn`/`Test` invalid edits with unchanged signatures,
/// `hir`, `check`, and `syntax` are left `None` so invalid-to-clean recovery
/// reuses the live `FileEntry` HIR/check/AST in place without cloning or
/// synchronously freeing 100k-line tables.
struct RecoverySnapshot {
    text: String,
    target: TargetKind,
    gpu_functions: BTreeSet<String>,
    fingerprints: FileFingerprints,
    hir: Option<HirModule>,
    check: Option<CheckResult>,
    verified: slime_mir::Module,
    rev_deps: BTreeMap<String, BTreeSet<String>>,
    rev_proj_deps: BTreeMap<String, BTreeSet<String>>,
    syntax: Option<ast::Module>,
    dirty_items: Option<std::ops::Range<usize>>,
    check_sigs: Option<Box<slime_check::CheckSigCache>>,
    mir_fn_index: Option<Box<slime_lower::MirFnIndex>>,
    mir_spec_gc: Option<Box<SpecializationGc>>,
    mir_unique_names: bool,
    cached_def_keys: Option<HashMap<DefId, String>>,
    cached_all_fn_ids: Option<BTreeSet<DefId>>,
    cached_all_keys: Option<Vec<String>>,
    intervals_disjoint: bool,
}

#[derive(Clone, Copy)]
struct ReuseView<'a> {
    text: &'a str,
    target: TargetKind,
    fingerprints: &'a FileFingerprints,
    hir: &'a HirModule,
    check: &'a CheckResult,
    verified: Option<&'a slime_mir::Module>,
    rev_deps: &'a BTreeMap<String, BTreeSet<String>>,
    rev_proj_deps: &'a BTreeMap<String, BTreeSet<String>>,
    parse_clean: bool,
    check_clean: bool,
}

impl FileEntry {
    fn as_reuse_view(&self) -> ReuseView<'_> {
        ReuseView {
            text: &self.text,
            target: self.target,
            fingerprints: &self.fingerprints,
            hir: &self.hir,
            check: &self.check,
            verified: self.verified.as_ref(),
            rev_deps: &self.index.rev_deps,
            rev_proj_deps: &self.index.rev_proj_deps,
            parse_clean: self.parse_diags.is_empty(),
            check_clean: self.check.diagnostics.as_slice().is_empty(),
        }
    }
}

impl RecoverySnapshot {
    fn ensure_materialized(&mut self, fid: FileId, edition: Edition) {
        if self.hir.is_none() || self.check.is_none() {
            let parsed = parse_with_edition(fid, &self.text, edition);
            let hir = lower_module_for_target(
                ModuleId(fid.0),
                &parsed.module,
                self.target.pointer_width(),
            );
            let check = check_module_for_target(&hir, self.target.pointer_width());
            self.hir = Some(hir);
            self.check = Some(check);
            self.syntax = Some(parsed.module);
            self.dirty_items = None;
        }
    }

    fn as_reuse_view(&self) -> ReuseView<'_> {
        ReuseView {
            text: &self.text,
            target: self.target,
            fingerprints: &self.fingerprints,
            hir: self.hir.as_ref().expect("snapshot materialized"),
            check: self.check.as_ref().expect("snapshot materialized"),
            verified: Some(&self.verified),
            rev_deps: &self.rev_deps,
            rev_proj_deps: &self.rev_proj_deps,
            parse_clean: true,
            check_clean: self
                .check
                .as_ref()
                .expect("snapshot materialized")
                .diagnostics
                .as_slice()
                .is_empty(),
        }
    }
}

struct FileEntry {
    path: String,
    text: String,
    revision: u64,
    gpu_functions: BTreeSet<String>,
    target: TargetKind,
    verified: Option<slime_mir::Module>,
    mir_unique_names: bool,
    mir_fn_index: Option<Box<slime_lower::MirFnIndex>>,
    mir_spec_gc: Option<Box<SpecializationGc>>,
    check_sigs: Option<Box<slime_check::CheckSigCache>>,
    cached_def_keys: Option<HashMap<DefId, String>>,
    cached_all_fn_ids: Option<BTreeSet<DefId>>,
    cached_all_keys: Option<Vec<String>>,
    intervals_disjoint: bool,
    has_comptime_blocks: bool,
    has_block_items: bool,
    has_hir_linear: bool,
    has_mir_linear: bool,
    has_generic_fns: bool,
    has_lowering_diags: bool,
    last_reparse_items: Option<(usize, usize)>,
    fingerprints: FileFingerprints,
    syntax: Option<ast::Module>,
    parse_diags: Vec<Diagnostic>,
    hir: HirModule,
    check: CheckResult,
    index: FileIndex,
    // At most one prior clean revision survives an invalid edit sequence.
    // It omits syntax and navigation tables to bound retained memory.
    last_good: Option<Box<RecoverySnapshot>>,
}

impl FileEntry {
    // A buffer has a second input channel through embed(). Verify the
    // resolution even for a generic body that produced no code. A changing
    // source can add, remove or relocate sites, so rebuild that unit's map.
    fn asset_inputs_changed(&self, next: &str) -> bool {
        let requests = &self.check.embed_requests;
        if requests.is_empty() {
            return false;
        }
        let Some(mir) = &self.verified else {
            // Retrying the same source must discover a newly created file.
            return true;
        };
        if self.text != next {
            return true;
        }
        let mut resolved = BTreeMap::new();
        for request in requests {
            let (Some(path), Ok(target)) = (request.logical_path(), request.resolve()) else {
                return true;
            };
            resolved.insert(path, target);
        }
        let mut verified = BTreeMap::new();
        for (_, path, consumed) in mir.asset_inputs() {
            let Some(target) = resolved.get(path) else {
                return true;
            };
            // A single physical asset may feed many sites. Keep the first
            // verified MIR slice so subsequent uses compare without another read.
            match verified.entry(target) {
                std::collections::btree_map::Entry::Occupied(entry) => {
                    if *entry.get() != consumed {
                        return true;
                    }
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    if std::fs::read(target).ok().as_deref() != Some(consumed) {
                        return true;
                    }
                    entry.insert(consumed);
                }
            }
        }
        false
    }
}

/// Multi-file definition-addressed incremental query database for Slime.
pub struct SlimeDb {
    next_file_id: u32,
    path_to_id: BTreeMap<String, FileId>,
    files: BTreeMap<FileId, FileEntry>,
    source_map: OnceLock<SourceMap>,
    worker_count: usize,
    total_updates: u64,
    total_cache_hits: u64,
    total_checks_run: u64,
    pub(crate) workspace: Option<WorkspaceState>,
}

/// Invalidates any function containing a `comptime { ... }` block whose
/// transitively referenced callees changed body or signature, preserving
/// unrelated cached definitions (`L08`).
#[inline(never)]
fn invalidate_comptime_dependents(
    hir: &HirModule,
    initial_changed: &BTreeSet<String>,
    reuse: &mut reuse::Reuse,
) -> BTreeSet<String> {
    use slime_hir::{HirExpr, HirExprKind, HirStmtKind, Resolution};
    use slime_syntax::ast::ReflectKind;

    fn walk_expr(
        hir: &HirModule,
        expr: &HirExpr,
        inside_comptime: bool,
        out: &mut BTreeSet<DefId>,
        seen_fns: &mut BTreeSet<DefId>,
    ) {
        match &expr.kind {
            HirExprKind::ComptimeFor { kind: ReflectKind::Block, body, .. } => {
                walk_block(hir, body, true, out, seen_fns);
            }
            HirExprKind::Path { res: Resolution::Def(did), .. } if inside_comptime => {
                if out.insert(*did) && seen_fns.insert(*did) {
                    if let Some(fb) = hir.fns.get(did).and_then(|f| f.body.as_ref()) {
                        walk_block(hir, fb, true, out, seen_fns);
                    }
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                walk_expr(hir, callee, inside_comptime, out, seen_fns);
                for a in args {
                    walk_expr(hir, &a.value, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::MethodCall { base, method, args, .. } => {
                if inside_comptime {
                    for (&did, f) in &hir.fns {
                        if f.owner.is_some() && f.name == *method && out.insert(did) && seen_fns.insert(did) {
                            if let Some(fb) = &f.body {
                                walk_block(hir, fb, true, out, seen_fns);
                            }
                        }
                    }
                }
                walk_expr(hir, base, inside_comptime, out, seen_fns);
                for a in args {
                    walk_expr(hir, &a.value, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::Block(b)
            | HirExprKind::Loop { body: b, .. }
            | HirExprKind::ComptimeFor { body: b, .. } => {
                walk_block(hir, b, inside_comptime, out, seen_fns);
            }
            HirExprKind::When { then_branch, else_branch, .. } => {
                walk_block(hir, then_branch, inside_comptime, out, seen_fns);
                if let Some(eb) = else_branch {
                    walk_expr(hir, eb, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::If { cond, then_branch, else_branch, .. } => {
                walk_expr(hir, cond, inside_comptime, out, seen_fns);
                walk_block(hir, then_branch, inside_comptime, out, seen_fns);
                if let Some(eb) = else_branch {
                    walk_expr(hir, eb, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::While { cond, body, .. } => {
                walk_expr(hir, cond, inside_comptime, out, seen_fns);
                walk_block(hir, body, inside_comptime, out, seen_fns);
            }
            HirExprKind::For { iter, body, .. } => {
                walk_expr(hir, iter, inside_comptime, out, seen_fns);
                walk_block(hir, body, inside_comptime, out, seen_fns);
            }
            HirExprKind::Match { scrutinee, arms } => {
                walk_expr(hir, scrutinee, inside_comptime, out, seen_fns);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        walk_expr(hir, g, inside_comptime, out, seen_fns);
                    }
                    walk_expr(hir, &arm.body, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                walk_expr(hir, lhs, inside_comptime, out, seen_fns);
                walk_expr(hir, rhs, inside_comptime, out, seen_fns);
            }
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::Field { base: inner, .. }
            | HirExprKind::FieldProject { base: inner, .. }
            | HirExprKind::TypeApply { expr: inner, .. }
            | HirExprKind::Try(inner)
            | HirExprKind::Closure { body: inner, .. }
            | HirExprKind::Return(Some(inner))
            | HirExprKind::Break { value: Some(inner), .. } => {
                walk_expr(hir, inner, inside_comptime, out, seen_fns);
            }
            HirExprKind::Array(xs) | HirExprKind::Tuple(xs) => {
                for x in xs {
                    walk_expr(hir, x, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    walk_expr(hir, k, inside_comptime, out, seen_fns);
                    walk_expr(hir, v, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, v, _) in fields {
                    walk_expr(hir, v, inside_comptime, out, seen_fns);
                }
                if let Some(r) = rest {
                    walk_expr(hir, r, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    walk_expr(hir, &a.value, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::Assert { cond, message } => {
                walk_expr(hir, cond, inside_comptime, out, seen_fns);
                if let Some(m) = message {
                    walk_expr(hir, m, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        walk_expr(hir, inner, inside_comptime, out, seen_fns);
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    walk_expr(hir, s, inside_comptime, out, seen_fns);
                }
                if let Some(e) = end {
                    walk_expr(hir, e, inside_comptime, out, seen_fns);
                }
            }
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    walk_expr(hir, p, inside_comptime, out, seen_fns);
                }
                walk_block(hir, body, inside_comptime, out, seen_fns);
            }
            _ => {}
        }
    }

    fn walk_block(
        hir: &HirModule,
        block: &slime_hir::HirBlock,
        inside_comptime: bool,
        out: &mut BTreeSet<DefId>,
        seen_fns: &mut BTreeSet<DefId>,
    ) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let { init, else_branch, .. } => {
                    walk_expr(hir, init, inside_comptime, out, seen_fns);
                    if let Some(eb) = else_branch {
                        walk_block(hir, eb, inside_comptime, out, seen_fns);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    walk_expr(hir, target, inside_comptime, out, seen_fns);
                    walk_expr(hir, value, inside_comptime, out, seen_fns);
                }
                HirStmtKind::Expr { expr, .. } => {
                    walk_expr(hir, expr, inside_comptime, out, seen_fns);
                }
                HirStmtKind::Defer { body } | HirStmtKind::ErrDefer { body } => {
                    walk_expr(hir, body, inside_comptime, out, seen_fns);
                }
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            walk_expr(hir, tail, inside_comptime, out, seen_fns);
        }
    }

    if reuse.skip_module || reuse.ranges.is_empty() || initial_changed.is_empty() {
        return BTreeSet::new();
    }
    let mut deps_by_fn: Vec<(DefId, String, BTreeSet<DefId>)> = Vec::new();
    for (&id, f) in &hir.fns {
        if hir.is_std_def(id) {
            continue;
        }
        if let Some(body) = &f.body {
            let mut deps = BTreeSet::new();
            let mut seen = BTreeSet::new();
            walk_block(hir, body, false, &mut deps, &mut seen);
            if !deps.is_empty() {
                deps_by_fn.push((id, crate::hash::fn_key(hir, f), deps));
            }
        }
    }
    if deps_by_fn.is_empty() {
        return BTreeSet::new();
    }
    let mut dirty = initial_changed.clone();
    let mut invalid = BTreeSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (id, key, deps) in &deps_by_fn {
            if invalid.contains(key) {
                continue;
            }
            let hit = deps.iter().any(|did| {
                hir.fns
                    .get(did)
                    .is_some_and(|callee| dirty.contains(&crate::hash::fn_key(hir, callee)))
            });
            if hit {
                reuse.ids.remove(id);
                reuse.keys.remove(key);
                invalid.insert(key.clone());
                dirty.insert(key.clone());
                changed = true;
            }
        }
    }
    if !invalid.is_empty() {
        reuse.ranges.retain(|(id, _, _)| reuse.ids.contains(id));
    }
    invalid
}

impl Default for SlimeDb {
    fn default() -> Self {
        Self::new()
    }
}

struct LightRecovery {
    snap: Box<RecoverySnapshot>,
    snap_edit: slime_syntax::ReparseEdit,
    dirty_items: std::ops::Range<usize>,
    old_diags: slime_diagnostics::DiagnosticBag,
}

struct PendingUpdate {
    fid: FileId,
    path: String,
    text: String,
    target: TargetKind,
    edition: Edition,
    populate_reused: bool,
    start: Instant,
    prior: Option<FileEntry>,
    reparsed: Option<(ast::Module, slime_syntax::ReparseEdit)>,
    recovered_parse: Option<(ast::Module, Vec<Diagnostic>)>,
    light_recovery: Option<LightRecovery>,
    recovery_idx_diff: Option<(std::ops::Range<u32>, i64, std::ops::Range<usize>, usize)>,
}

impl SlimeDb {
    /// Creates an empty [`SlimeDb`].
    pub fn new() -> Self {
        Self {
            next_file_id: 0,
            path_to_id: BTreeMap::new(),
            files: BTreeMap::new(),
            source_map: OnceLock::new(),
            worker_count: 0,
            total_updates: 0,
            total_cache_hits: 0,
            total_checks_run: 0,
            workspace: None,
        }
    }

    /// Overrides the worker thread count for parallel cold workspace loads (`0` = auto).
    pub fn set_worker_count(&mut self, workers: usize) {
        self.worker_count = workers;
    }

    /// Returns the effective worker count (`SLIME_JOBS` or host parallelism when unset).
    pub fn worker_count(&self) -> usize {
        if self.worker_count > 0 {
            return self.worker_count;
        }
        std::env::var("SLIME_JOBS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(std::num::NonZeroUsize::get)
                    .unwrap_or(1)
            })
    }

    /// Returns `true` when `file`'s parsed AST contains any local `mod` declarations.
    pub fn has_mod_items(&self, file: FileId) -> bool {
        self.files.get(&file).is_some_and(|e| {
            e.syntax.as_ref().is_some_and(|m| {
                m.items
                    .iter()
                    .any(|i| matches!(i.kind, ast::ItemKind::Mod(_)))
            })
        })
    }

    pub(crate) fn alloc_fresh_file_id(&mut self, path: &str) -> Option<FileId> {
        if self.path_to_id.contains_key(path) {
            return None;
        }
        let id = FileId(self.next_file_id);
        self.next_file_id += 1;
        self.path_to_id.insert(path.to_owned(), id);
        self.source_map.take();
        Some(id)
    }

    pub(crate) fn new_isolated_at(fid: FileId) -> Self {
        let mut db = Self::new();
        db.next_file_id = fid.0;
        db
    }

    pub(crate) fn merge_isolated_file(&mut self, fid: FileId, mut isolated: Self) {
        if let Some(entry) = isolated.files.remove(&fid) {
            self.files.insert(fid, entry);
        }
        self.total_updates += isolated.total_updates;
        self.total_cache_hits += isolated.total_cache_hits;
        self.total_checks_run += isolated.total_checks_run;
        self.source_map.take();
    }

    /// Returns the cached parsed AST of `file`, if the latest parse succeeded cleanly.
    pub(crate) fn syntax_ast(&self, file: FileId) -> Option<&ast::Module> {
        self.files.get(&file).and_then(|e| e.syntax.as_ref())
    }

    /// Returns the combined semantic fingerprint hash of `file`, if loaded.
    pub(crate) fn file_combined_hash(&self, file: FileId) -> Option<DefHash> {
        self.files
            .get(&file)
            .map(|e| e.fingerprints.combined_hash)
    }

    /// Returns the item index range modified by the most recent incremental reparse.
    pub(crate) fn last_reparse_items(&self, file: FileId) -> Option<(usize, usize)> {
        self.files.get(&file).and_then(|e| e.last_reparse_items)
    }

    /// Returns `true` when `file` has any parse, HIR, or check diagnostic without cloning sources.
    pub fn has_diagnostics(&self, file: FileId) -> bool {
        let Some(entry) = self.files.get(&file) else {
            return false;
        };
        !entry.parse_diags.is_empty()
            || !entry.hir.diagnostics.is_empty()
            || !entry.check.diagnostics.is_empty()
    }

    /// Returns `true` when `file` has no parse/HIR diagnostics and no check diagnostics
    /// overlapping the AST item range `item_range`.
    pub(crate) fn has_clean_range(&self, file: FileId, item_range: std::ops::Range<usize>) -> bool {
        let Some(entry) = self.files.get(&file) else {
            return false;
        };
        if !entry.parse_diags.is_empty() || !entry.hir.diagnostics.is_empty() {
            return false;
        }
        if entry.check.diagnostics.is_empty() {
            return true;
        }
        let Some(ast) = entry.syntax.as_ref() else {
            return false;
        };
        let Some(items) = ast.items.get(item_range) else {
            return false;
        };
        let (Some(first), Some(last)) = (items.first(), items.last()) else {
            return false;
        };
        let byte_range = first.span.start..last.span.end;
        entry
            .check
            .diagnostics
            .as_slice()
            .iter()
            .all(|d| !diag_overlaps_range(d, &byte_range))
    }

    /// Inserts or updates a source file and returns an exact incremental [`UpdateReport`].
    pub fn set_file(&mut self, path: impl Into<String>, text: impl Into<String>) -> UpdateReport {
        self.set_file_for_target(path, text, TargetKind::Native)
    }

    /// Updates an in-memory source buffer for a particular target layout.
    pub fn set_file_for_target(
        &mut self,
        path: impl Into<String>,
        text: impl Into<String>,
        target: TargetKind,
    ) -> UpdateReport {
        self.set_file_with_edition(path, text, target, Edition::default())
    }

    /// Update a buffer in the syntax and target context of its declaring package.
    pub fn set_file_with_edition(
        &mut self,
        path: impl Into<String>,
        text: impl Into<String>,
        target: TargetKind,
        edition: Edition,
    ) -> UpdateReport {
        self.update_file(path.into(), text.into(), target, edition, true, true)
    }

    /// Update a buffer for watch mode, omitting the full `reused_defs` name vector clone.
    pub fn set_file_for_watch(
        &mut self,
        path: impl Into<String>,
        text: impl Into<String>,
        target: TargetKind,
        edition: Edition,
    ) -> UpdateReport {
        self.update_file(path.into(), text.into(), target, edition, true, false)
    }

    /// Run the same checks as an editor update without retaining edit history.
    /// Diagnostics still get their full navigation context and suggested fixes.
    pub fn check_once(
        path: &str,
        text: &str,
        target: TargetKind,
        edition: Edition,
    ) -> Vec<Diagnostic> {
        let expanded = if slime_lower::expand::source_may_use_custom_derives(text) {
            match slime_lower::expand::expand_source(
                text,
                target.pointer_width(),
                edition,
                None,
                None,
                slime_lower::comptime_eval::ComptimeLimits::default(),
            ) {
                Ok(e) => Some(e),
                Err(diags) => return diags,
            }
        } else {
            None
        };
        let effective = expanded.as_ref().map_or(text, |e| e.source.as_str());
        let mut db = Self::new();
        let file = db.update_file(path.into(), effective.to_owned(), target, edition, false, true).file;
        let mut diagnostics = db.diagnostics(file);
        if let Some(hir) = db.hir(file) {
            slime_hir::check_unresolved_imports(hir, &mut diagnostics);
        }
        if let Some(exp) = &expanded {
            diagnostics = slime_lower::expand::remap_expanded_diagnostics(exp, diagnostics);
        }
        diagnostics
    }

    fn update_file(
        &mut self,
        path: String,
        text: String,
        target: TargetKind,
        edition: Edition,
        incremental: bool,
        populate_reused: bool,
    ) -> UpdateReport {
        let start = Instant::now();
        debug_assert!(incremental || self.files.is_empty());
        self.total_updates += 1;

        let existing_id = self.path_to_id.get(&path).copied();

        let assets_changed = existing_id.and_then(|id| self.files.get(&id))
            .is_some_and(|entry| entry.asset_inputs_changed(&text));

        // Fast path 1: byte-identical source and dependencies.
        if let Some(fid) = existing_id {
            if let Some(entry) = self.files.get_mut(&fid) {
                if !assets_changed && entry.target == target && entry.hir.edition == edition && entry.text == text {
                    entry.revision += 1;
                    entry.last_reparse_items = None;
                    self.total_cache_hits += 1;
                    return UpdateReport {
                        file: fid,
                        revision: entry.revision,
                        cache_hit: true,
                        check_skipped: true,
                        changed_sigs: Vec::new(),
                        changed_bodies: Vec::new(),
                        rechecked_defs: Vec::new(),
                        reused_defs: entry.fingerprints.defs.keys().cloned().collect(),
                        mir_reused_functions: entry.verified.as_ref().map_or(0, |mir| mir.functions.len()),
                        mir_evicted_specializations: 0,
                        index_reused: true,
                        navigation_reused_functions: entry.hir.fns.len(),
                        changed_generics: Vec::new(),
                        changed_effects: Vec::new(),
                        target_changed: false,
                        config_changed: false,
                        reused_callers: Vec::new(),
                        affected_tests: Vec::new(),
                        elapsed_us: start.elapsed().as_micros() as u64,
                    };
                }
            }
        }

        let fid = existing_id.unwrap_or_else(|| {
            let id = FileId(self.next_file_id);
            self.next_file_id += 1;
            self.path_to_id.insert(path.clone(), id);
            id
        });
        self.source_map.take();

        let mut prior = self.files.remove(&fid);
        // Even identical bytes can represent different programs after an
        // edition or asset change. Invalidate recovery snapshots and partial parses too.
        let input_change = prior.as_ref()
            .filter(|old| assets_changed || old.hir.edition != edition)
            .map(|old| (old.revision, old.target));
        if input_change.is_some() {
            prior = None;
        }
        let mut recovered_parse: Option<(ast::Module, Vec<Diagnostic>)> = None;
        let reparsed = prior.as_mut().and_then(|old| {
            let mut module = old.syntax.take()?;
            // Diagnostics from parse/HIR may reflect duplicate or partially recovered
            // declarations. Check-only diagnostics (e.g. unresolved cross-package calls)
            // remain shiftable and are validated per edit by `can_try_owned` and trivia shift.
            if !old.parse_diags.is_empty() || !old.hir.diagnostics.is_empty() {
                return None;
            }
            match reparse_module_recovering(&mut module, &old.text, &text) {
                Some((edit, diags)) if diags.is_empty() => Some((module, edit)),
                Some((_edit, diags)) => {
                    recovered_parse = Some((module, diags));
                    None
                }
                None => None,
            }
        });


        if prior.is_some() {
            let pending = Box::new(PendingUpdate {
                fid, path, text, target, edition, populate_reused, start,
                prior, reparsed, recovered_parse,
                light_recovery: None,
                recovery_idx_diff: None,
            });
            let pending = match self.update_file_fast_paths(pending) {
                Ok(report) => return report,
                Err(pending) => pending,
            };
            let pending = match self.update_file_owned_incremental(pending) {
                Ok(report) => return report,
                Err(pending) => pending,
            };
            let PendingUpdate {
                fid, path, text, target, edition, start,
                mut prior, reparsed, recovered_parse, light_recovery, ..
            } = *pending;
            if let Some(mut lr) = light_recovery {
                if let Some(old) = prior.as_mut() {
                    old.check.diagnostics = lr.old_diags;
                    if let Some(m) = old.verified.take() {
                        lr.snap.verified = m;
                    }
                    lr.snap.mir_fn_index = old.mir_fn_index.take();
                    lr.snap.mir_spec_gc = old.mir_spec_gc.take();
                    lr.snap.gpu_functions = std::mem::take(&mut old.gpu_functions);
                    lr.snap.ensure_materialized(fid, edition);
                    old.last_good = Some(lr.snap);
                }
            }

            return self.update_file_rebuild(
                fid, path, text, target, edition, incremental, start,
                input_change, prior, recovered_parse, reparsed,
            );
        }
        self.update_file_rebuild(
            fid, path, text, target, edition, incremental, start,
            input_change, prior, recovered_parse, reparsed,
        )
    }

    fn update_file_fast_paths(
        &mut self,
        pending: Box<PendingUpdate>,
    ) -> Result<UpdateReport, Box<PendingUpdate>> {
        let PendingUpdate {
            fid,
            path,
            mut text,
            target,
            edition,
            populate_reused,
            start,
            mut prior,
            mut reparsed,
            recovered_parse,
            mut light_recovery,
            mut recovery_idx_diff,
        } = *pending;
        // Fast path 1b: instant recovery when editing back to the clean snapshot saved by `patch::make_error_outcome`.
        // Guarded by empty `old.hir.items` and identical `combined_hash` so `old.index` is guaranteed clean
        // and no signature/projection change is ever hidden from `update_overlay`.
        if let Some(old) = prior.as_ref() {
            if let Some(snap) = old.last_good.as_ref() {
                if snap.target == target
                    && snap.text == text
                    && old.hir.items.is_empty()
                    && old.fingerprints.combined_hash == snap.fingerprints.combined_hash
                    && snap.hir.is_some()
                    && snap.check.is_some()
                {
                    let mut old = prior.take().expect("checked is_some");
                    let mut snap = old.last_good.take().expect("checked is_some");
                    let hir = snap.hir.take().expect("checked is_some");
                    let check = snap.check.take().expect("checked is_some");
                    let syntax = snap.syntax.take().or_else(|| reparsed.take().map(|(m, _)| m));
                    let rev = old.revision + 1;
                    let mir_reused_functions = snap.verified.functions.len();
                    let navigation_reused_functions = hir.fns.len();
                    let reused_defs: Vec<String> = snap.fingerprints.defs.keys().cloned().collect();
                    let mut index = old.index;
                    index.rev_deps = snap.rev_deps;
                    index.rev_proj_deps = snap.rev_proj_deps;
                    let snap_has_mir_linear = snap.verified.has_linear_types();
                    self.total_cache_hits += 1;
                    self.files.insert(
                        fid,
                        FileEntry {
                            path: old.path,
                            text,
                            revision: rev,
                            gpu_functions: snap.gpu_functions,
                            target,
                            verified: Some(snap.verified),
                            mir_unique_names: snap.mir_unique_names,
                            mir_fn_index: snap.mir_fn_index,
                            mir_spec_gc: snap.mir_spec_gc,
                            check_sigs: snap.check_sigs,
                            cached_def_keys: snap.cached_def_keys,
                            cached_all_fn_ids: snap.cached_all_fn_ids,
                            cached_all_keys: snap.cached_all_keys,
                            intervals_disjoint: snap.intervals_disjoint,
                            has_comptime_blocks: snap.text.contains("comptime"),
                            has_block_items: hir.defs.iter().any(|d| d.name.starts_with("__slime_local_")),
                            has_hir_linear: hir_has_linear_types(&hir),
                            has_mir_linear: snap_has_mir_linear,
                            has_generic_fns: hir
                                .fns
                                .values()
                                .any(|f| !f.from_std && !f.generics.is_empty()),
                            has_lowering_diags: false,
                            last_reparse_items: None,
                            fingerprints: snap.fingerprints,
                            syntax,
                            parse_diags: Vec::new(),
                            hir,
                            check,
                            index,
                            last_good: None,
                        },
                    );
                    return Ok(UpdateReport {
                        file: fid,
                        revision: rev,
                        cache_hit: true,
                        check_skipped: true,
                        changed_sigs: Vec::new(),
                        changed_bodies: Vec::new(),
                        rechecked_defs: Vec::new(),
                        reused_defs,
                        mir_reused_functions,
                        mir_evicted_specializations: 0,
                        index_reused: true,
                        navigation_reused_functions,
                        changed_generics: Vec::new(),
                        changed_effects: Vec::new(),
                        target_changed: false,
                        config_changed: false,
                        reused_callers: Vec::new(),
                        affected_tests: Vec::new(),
                        elapsed_us: start.elapsed().as_micros() as u64,
                    });
                }
            }
        }

        // Fast path 1c: fine-grained single-file mini-module splice for `sig`, `field_add`,
        // `variant_add`, and clean -> error transitions when structs/enums are present.
        let can_try_patch = reparsed.as_ref().is_some_and(|(module, edit)| {
            prior.as_ref().is_some_and(|old| {
                old.last_good.is_none()
                    && old.target == target
                    && old.parse_diags.is_empty()
                    && old.hir.diagnostics.is_empty()
                    && old.check.diagnostics.is_empty()
                    && old.verified.as_ref().is_some_and(|v| {
                        old.hir.fns.len() >= 128
                            && (!old.hir.structs.is_empty() || !old.hir.enums.is_empty())
                            && crate::patch::can_attempt_patch(&old.hir, v)
                            && crate::patch::edit_matches_patch_shape(module, edit)
                    })
            })
        });
        if can_try_patch {
            let (module, edit) = reparsed.take().expect("checked is_some");
            let old = prior.take().expect("checked is_some");
            let old_rev = old.revision;
            let old_mir_unique = old.mir_unique_names;
            let old_gpu = old.gpu_functions;
            let input = Box::new(crate::patch::PatchInput {
                fid,
                path: old.path,
                old_text: old.text,
                new_text: text,
                target,
                new_ast: module,
                edit,
                hir: old.hir,
                check: old.check,
                verified: old.verified.expect("checked is_some"),
                index: old.index,
                fingerprints: old.fingerprints,
            });
            match crate::patch::try_patch_single_file(input) {
                Ok(outcome) => {
                    self.total_checks_run += 1;
                    let is_err = outcome.is_error;
                    let last_good = outcome.restore_saved_clean.map(
                        |(saved_text, saved_hir, saved_check, saved_verified, saved_fp)| {
                            let saved_rev_deps = outcome.index.rev_deps.clone();
                            let saved_rev_proj_deps = outcome.index.rev_proj_deps.clone();
                            Box::new(RecoverySnapshot {
                                text: saved_text,
                                target,
                                gpu_functions: old_gpu.clone(),
                                fingerprints: saved_fp,
                                hir: Some(saved_hir),
                                check: Some(saved_check),
                                verified: saved_verified,
                                rev_deps: saved_rev_deps,
                                rev_proj_deps: saved_rev_proj_deps,
                                syntax: None,
                                dirty_items: None,
                                check_sigs: None,
                                mir_fn_index: None,
                                mir_spec_gc: None,
                                mir_unique_names: old_mir_unique,
                                cached_def_keys: None,
                                cached_all_fn_ids: None,
                                cached_all_keys: None,
                                intervals_disjoint: false,
                            })
                        },
                    );
                    let rep = UpdateReport {
                        file: fid,
                        revision: old_rev + 1,
                        cache_hit: false,
                        check_skipped: false,
                        changed_sigs: outcome.changed_sigs,
                        changed_bodies: outcome.changed_bodies,
                        rechecked_defs: outcome.rechecked_defs,
                        reused_defs: outcome.reused_defs,
                        mir_reused_functions: outcome.mir_reused_functions,
                        mir_evicted_specializations: 0,
                        index_reused: false,
                        navigation_reused_functions: outcome.navigation_reused_functions,
                        changed_generics: Vec::new(),
                        changed_effects: Vec::new(),
                        target_changed: false,
                        config_changed: false,
                        reused_callers: Vec::new(),
                        affected_tests: Vec::new(),
                        elapsed_us: start.elapsed().as_micros() as u64,
                    };
                    let has_comptime_blocks = outcome.new_text.contains("comptime");
                    let has_block_items = outcome.hir.defs.iter().any(|d| d.name.starts_with("__slime_local_"));
                    let has_hir_linear = hir_has_linear_types(&outcome.hir);
                    let has_mir_linear = outcome.verified.as_ref().is_some_and(slime_mir::Module::has_linear_types);
                    let has_generic_fns = outcome
                        .hir
                        .fns
                        .values()
                        .any(|f| !f.from_std && !f.generics.is_empty());
                    self.files.insert(
                        fid,
                        FileEntry {
                            path,
                            text: outcome.new_text,
                            revision: old_rev + 1,
                            gpu_functions: if is_err { BTreeSet::new() } else { old_gpu },
                            target,
                            verified: outcome.verified,
                            mir_unique_names: old_mir_unique,
                            mir_fn_index: None,
                            mir_spec_gc: None,
                            check_sigs: None,
                            cached_def_keys: None,
                            cached_all_fn_ids: None,
                            cached_all_keys: None,
                            intervals_disjoint: false,
                            has_comptime_blocks,
                            has_block_items,
                            has_hir_linear,
                            has_mir_linear,
                            has_generic_fns,
                            has_lowering_diags: false,
                            last_reparse_items: Some(outcome.edit_new_items),
                            fingerprints: outcome.fingerprints,
                            syntax: Some(outcome.new_ast),
                            parse_diags: Vec::new(),
                            hir: outcome.hir,
                            check: outcome.check,
                            index: outcome.index,
                            last_good,
                        },
                    );
                    return Ok(rep);
                }
                Err(input) => {
                    text = input.new_text;
                    reparsed = Some((input.new_ast, input.edit));
                    let has_comptime_blocks = input.old_text.contains("comptime");
                    let has_block_items = input.hir.defs.iter().any(|d| d.name.starts_with("__slime_local_"));
                    let has_hir_linear = hir_has_linear_types(&input.hir);
                    let has_mir_linear = input.verified.has_linear_types();
                    let has_generic_fns = input
                        .hir
                        .fns
                        .values()
                        .any(|f| !f.from_std && !f.generics.is_empty());
                    prior = Some(FileEntry {
                        path: input.path,
                        text: input.old_text,
                        revision: old_rev,
                        gpu_functions: old_gpu,
                        target,
                        verified: Some(input.verified),
                        mir_unique_names: old_mir_unique,
                        mir_fn_index: None,
                        mir_spec_gc: None,
                        check_sigs: None,
                        cached_def_keys: None,
                        cached_all_fn_ids: None,
                        cached_all_keys: None,
                        intervals_disjoint: false,
                        has_comptime_blocks,
                        has_block_items,
                        has_hir_linear,
                        has_mir_linear,
                        has_generic_fns,
                        has_lowering_diags: false,
                        last_reparse_items: None,
                        fingerprints: input.fingerprints,
                        syntax: None,
                        parse_diags: Vec::new(),
                        hir: input.hir,
                        check: input.check,
                        index: input.index,
                        last_good: None,
                    });
                }
            }
        }

        // Fast path 2a: invalid -> clean recovery against the retained clean snapshot.
        // Only runs when the clean snapshot AST + caches are available and the edit
        // strictly touches matching Fn/Test items.
        let can_light_recover = reparsed.is_some()
            && recovered_parse.is_none()
            && prior.as_ref().is_some_and(|old| {
                old.parse_diags.is_empty()
                    && old.hir.diagnostics.is_empty()
                    && old.check_sigs.is_some()
                    && old.last_good.as_ref().is_some_and(|snap| {
                        snap.target == target
                            && snap.hir.is_none()
                            && snap.check.is_none()
                            && snap.dirty_items.is_some()
                            && snap.mir_fn_index.is_some()
                            && snap.fingerprints.config == old.fingerprints.config
                    })
            });
        if can_light_recover {
            let (old_mod, old_edit) = reparsed.take().expect("checked is_some");
            let mut old = prior.take().expect("checked is_some");
            let mut snap = old.last_good.take().expect("checked is_some");
            let dirty_items = snap.dirty_items.clone().expect("checked is_some");
            let all_diags_in_edit = old.check.diagnostics.as_slice().iter().all(|d| {
                !d.labels.is_empty()
                    && d.labels.iter().all(|l| {
                        l.span.start >= old_edit.old_range.start
                            && l.span.end <= old_edit.old_range.end
                    })
                    && d.suggestions.iter().all(|s| {
                        s.span.start >= old_edit.old_range.start
                            && s.span.end <= old_edit.old_range.end
                    })
            });
            let derived_snap_edit = {
                let old_start = old_edit.old_range.start as usize;
                let new_end_i = i64::from(old_edit.old_range.end) + old_edit.byte_delta;
                let snap_byte_delta = text.len() as i64 - snap.text.len() as i64;
                let snap_old_end_i = new_end_i - snap_byte_delta;
                if new_end_i >= old_start as i64
                    && snap_old_end_i >= old_start as i64
                    && (new_end_i as usize) <= text.len()
                    && (snap_old_end_i as usize) <= snap.text.len()
                    && snap.text.get(..old_start) == text.get(..old_start)
                    && snap.text.get(snap_old_end_i as usize..) == text.get(new_end_i as usize..)
                {
                    Some(slime_syntax::ReparseEdit {
                        old_items: old_edit.old_items.clone(),
                        new_item_count: old_edit.new_item_count,
                        old_range: old_edit.old_range.start..snap_old_end_i as u32,
                        byte_delta: snap_byte_delta,
                    })
                } else {
                    None
                }
            };
            let items_match = old_edit.old_items == dirty_items
                && old_edit.old_items.len() == old_edit.new_item_count
                && all_diags_in_edit
                && hir_item_range(&old_mod, &old_edit.old_items).is_some_and(|hr| {
                    old.hir.items.get(hr).is_some_and(|old_slice| {
                        old_mod
                            .items
                            .get(old_edit.old_items.start..old_edit.old_items.start + old_edit.new_item_count)
                            .is_some_and(|new_slice| {
                                old_slice.iter().zip(new_slice).all(|(old_item, new_item)| {
                                    match (old_item, &new_item.kind) {
                                        (slime_hir::HirItem::Fn(id), ast::ItemKind::Fn(f)) => {
                                            old.hir.fns.get(id).is_some_and(|old_f| {
                                                let k = fn_key(&old.hir, old_f);
                                                old_f.name == f.name.name
                                                    && matches!(
                                                        (old.fingerprints.defs.get(&k), snap.fingerprints.defs.get(&k)),
                                                        (Some(o), Some(s)) if o.sig_hash == s.sig_hash
                                                    )
                                            })
                                        }
                                        _ => false,
                                    }
                                })
                            })
                    })
                });
            if let (true, Some(snap_edit)) = (items_match, derived_snap_edit) {
                let old_diags = std::mem::take(&mut old.check.diagnostics);
                old.verified = Some(snap.verified);
                old.mir_unique_names = snap.mir_unique_names;
                old.mir_fn_index = snap.mir_fn_index.take();
                old.mir_spec_gc = snap.mir_spec_gc.take();
                old.gpu_functions = std::mem::take(&mut snap.gpu_functions);
                // Put an empty placeholder in `snap.verified` while borrowing `old.verified`.
                snap.verified = slime_mir::Module::new("");
                light_recovery = Some(LightRecovery {
                    snap,
                    snap_edit,
                    dirty_items,
                    old_diags,
                });
                reparsed = Some((old_mod, old_edit));
                prior = Some(old);
            } else {
                snap.ensure_materialized(fid, edition);
                old.last_good = Some(snap);
                reparsed = Some((old_mod, old_edit));
                prior = Some(old);
            }
        }
        let can_recover_owned = light_recovery.is_none()
            && reparsed.is_some()
            && recovered_parse.is_none()
            && prior.as_ref().is_some_and(|old| {
                old.last_good.as_ref().is_some_and(|snap| {
                    snap.target == target
                        && snap.hir.is_some()
                        && snap.check.is_some()
                        && snap.syntax.is_some()
                        && snap.check_sigs.is_some()
                        && snap.mir_fn_index.is_some()
                })
            });
        if can_recover_owned {
            let (old_mod, old_edit) = reparsed.take().expect("checked is_some");
            let mut old = prior.take().expect("checked is_some");
            let mut snap = old.last_good.take().expect("checked is_some");
            let mut snap_mod = snap.syntax.take().expect("checked is_some");
            let snap_hir_ref = snap.hir.as_ref().expect("checked is_some");
            // Derive the snapshot edit directly from the already-parsed `old_mod` when
            // bytes outside `old_edit` match `snap.text` verbatim, skipping a second full reparse.
            let derived_snap_edit = {
                let old_start = old_edit.old_range.start as usize;
                let new_end_i = i64::from(old_edit.old_range.end) + old_edit.byte_delta;
                let snap_byte_delta = text.len() as i64 - snap.text.len() as i64;
                let snap_old_end_i = new_end_i - snap_byte_delta;
                if new_end_i >= old_start as i64
                    && snap_old_end_i >= old_start as i64
                    && (new_end_i as usize) <= text.len()
                    && (snap_old_end_i as usize) <= snap.text.len()
                    && snap.text.get(..old_start) == text.get(..old_start)
                    && snap.text.get(snap_old_end_i as usize..) == text.get(new_end_i as usize..)
                    && old_edit.old_items.len() == old_edit.new_item_count
                    && hir_item_range(&old_mod, &old_edit.old_items).is_some_and(|hr| {
                        let before_ok = hr.start == 0
                            || hir_item_span(snap_hir_ref, &snap_hir_ref.items[hr.start - 1])
                                .is_some_and(|sp| (sp.end as usize) <= old_start);
                        let after_ok = hr.end >= snap_hir_ref.items.len()
                            || hir_item_span(snap_hir_ref, &snap_hir_ref.items[hr.end])
                                .is_some_and(|sp| (sp.start as i64) >= snap_old_end_i);
                        before_ok && after_ok
                    })
                {
                    Some(slime_syntax::ReparseEdit {
                        old_items: old_edit.old_items.clone(),
                        new_item_count: old_edit.new_item_count,
                        old_range: old_edit.old_range.start..snap_old_end_i as u32,
                        byte_delta: snap_byte_delta,
                    })
                } else {
                    None
                }
            };
            let (used_old_mod, active_mod, unused_mod, snap_edit_opt) =
                if let Some(edit) = derived_snap_edit {
                    (true, old_mod, snap_mod, Some(edit))
                } else {
                    let edit = reparse_module_range(&mut snap_mod, &snap.text, &text);
                    (false, snap_mod, old_mod, edit)
                };
            let snap_matches = snap_edit_opt.as_ref().is_some_and(|edit| {
                edit.old_items.len() == edit.new_item_count
                    && hir_item_range(&active_mod, &edit.old_items).is_some_and(|hir_range| {
                        snap_hir_ref.items.get(hir_range).is_some_and(|old_slice| {
                            active_mod
                                .items
                                .get(edit.old_items.start..edit.old_items.start + edit.new_item_count)
                                .is_some_and(|new_slice| {
                                    old_slice.iter().zip(new_slice).all(|(old_item, new_item)| {
                                        match (old_item, &new_item.kind) {
                                            (slime_hir::HirItem::Fn(id), ast::ItemKind::Fn(f)) => snap_hir_ref
                                                .fns
                                                .get(id)
                                                .is_some_and(|old_f| old_f.name == f.name.name),
                                            (slime_hir::HirItem::Test(idx), ast::ItemKind::Test(t)) => {
                                                snap_hir_ref
                                                    .tests
                                                    .get(*idx)
                                                    .is_some_and(|old_t| old_t.name == t.name)
                                            }
                                            _ => false,
                                        }
                                    })
                                })
                        })
                    })
            });
            let snap_edit_ok = snap_matches
                && snap_edit_opt.as_ref().is_some_and(|snap_edit| {
                    old.parse_diags.is_empty()
                        && old.hir.diagnostics.is_empty()
                        && old.fingerprints.config == snap.fingerprints.config
                        && old_edit.old_items == snap_edit.old_items
                        && old_edit.old_items.len() == old_edit.new_item_count
                        && hir_item_range(&active_mod, &snap_edit.old_items).is_some_and(|hr| {
                            snap_hir_ref.items[hr].iter().all(|it| match *it {
                                slime_hir::HirItem::Fn(id) => {
                                    let k = fn_key(snap_hir_ref, &snap_hir_ref.fns[&id]);
                                    matches!(
                                        (old.fingerprints.defs.get(&k), snap.fingerprints.defs.get(&k)),
                                        (Some(o), Some(s)) if o.sig_hash == s.sig_hash
                                    )
                                }
                                slime_hir::HirItem::Test(tidx) => {
                                    let k = format!("test:{}", snap_hir_ref.tests[tidx].name);
                                    matches!(
                                        (old.fingerprints.defs.get(&k), snap.fingerprints.defs.get(&k)),
                                        (Some(o), Some(s)) if o.sig_hash == s.sig_hash
                                    )
                                }
                                _ => false,
                            })
                        })
                });
            if snap_edit_ok {
                let snap_edit = snap_edit_opt.expect("checked is_some");
                recovery_idx_diff = Some((
                    old_edit.old_range.clone(),
                    old_edit.byte_delta,
                    old_edit.old_items.clone(),
                    old.hir.locals.len(),
                ));
                let mut idx_to_keep = std::mem::take(&mut old.index);
                idx_to_keep.rev_deps = snap.rev_deps;
                idx_to_keep.rev_proj_deps = snap.rev_proj_deps;
                reparsed = Some((active_mod, snap_edit));
                let snap_has_comptime = snap.text.contains("comptime");
                let snap_hir = snap.hir.expect("checked is_some");
                let snap_has_block_items = snap_hir
                    .defs
                    .iter()
                    .any(|d| d.name.starts_with("__slime_local_"));
                let snap_has_hir_linear = hir_has_linear_types(&snap_hir);
                let snap_has_generic_fns = snap_hir
                    .fns
                    .values()
                    .any(|f| !f.from_std && !f.generics.is_empty());
                let snap_has_mir_linear = snap.verified.has_linear_types();
                prior = Some(FileEntry {
                    path: old.path,
                    text: snap.text,
                    revision: old.revision,
                    gpu_functions: snap.gpu_functions,
                    target: snap.target,
                    verified: Some(snap.verified),
                    mir_unique_names: snap.mir_unique_names,
                    mir_fn_index: snap.mir_fn_index,
                    mir_spec_gc: snap.mir_spec_gc,
                    check_sigs: snap.check_sigs,
                    cached_def_keys: snap.cached_def_keys,
                    cached_all_fn_ids: snap.cached_all_fn_ids,
                    cached_all_keys: snap.cached_all_keys,
                    intervals_disjoint: snap.intervals_disjoint,
                    has_comptime_blocks: snap_has_comptime,
                    has_block_items: snap_has_block_items,
                    has_hir_linear: snap_has_hir_linear,
                    has_mir_linear: snap_has_mir_linear,
                    has_generic_fns: snap_has_generic_fns,
                    has_lowering_diags: false,
                    last_reparse_items: None,
                    fingerprints: snap.fingerprints,
                    syntax: None,
                    parse_diags: Vec::new(),
                    hir: snap_hir,
                    check: snap.check.expect("checked is_some"),
                    index: idx_to_keep,
                    last_good: None,
                });
                drop(unused_mod);
            } else if used_old_mod {
                snap.syntax = Some(unused_mod);
                old.last_good = Some(snap);
                reparsed = Some((active_mod, old_edit));
                prior = Some(old);
            } else {
                snap.syntax = Some(active_mod);
                old.last_good = Some(snap);
                reparsed = Some((unused_mod, old_edit));
                prior = Some(old);
            }
        }
        if light_recovery.is_none() {
            if let Some(snap) = prior.as_mut().and_then(|o| o.last_good.as_deref_mut()) {
                snap.ensure_materialized(fid, edition);
            }
        }

        // Fast path 1d: pure non-doc trivia edit between items (same or variable length).
        // Shifts AST (already shifted by `reparse_module_recovering`), HIR, diagnostics,
        // verified MIR (refusing `dbg@<offset>`), and navigation index without rechecking.
        let is_pure_trivia_edit = reparsed
            .as_ref()
            .is_some_and(|(_, edit)| edit.old_items.is_empty() && edit.new_item_count == 0);
        if is_pure_trivia_edit
            && prior.as_ref().is_some_and(|old| {
                old.last_good.is_none()
                    && old.target == target
                    && old.parse_diags.is_empty()
                    && old.hir.diagnostics.is_empty()
            })
        {
            let (module, edit) = reparsed.take().expect("checked is_some");
            let mut old = prior.take().expect("checked is_some");
            let shifted_ok = if edit.byte_delta == 0 {
                true
            } else {
                let delta = edit.byte_delta;
                let old_end = edit.old_range.end;
                let diags_ok = old
                    .check
                    .diagnostics
                    .as_slice()
                    .iter()
                    .all(|d| can_shift_diagnostic(d, &edit.old_range, delta));
                // Embedded std and compiler float_fmt items share `fid` in MIR
                // without a `from_std` flag, so never shift MIR spans in place
                // when either is present.
                let mir_ok = old.verified.as_ref().map_or(true, |m| {
                    !old.hir.defs.iter().any(|d| d.from_std)
                        && !old.hir.fns.values().any(|f| f.from_std)
                        && !m.functions.iter().any(|f| f.name.starts_with("__slime.float_fmt."))
                        && can_shift_mir_spans_from(m, fid, old_end, delta)
                });
                diags_ok
                    && mir_ok
                    && old.index.can_shift_spans_from(fid, old_end, delta)
                    && slime_hir::shift_hir_spans_from(&mut old.hir, fid, old_end, delta)
                    && old.index.shift_spans_from(fid, old_end, delta)
                    && {
                        for d in old.check.diagnostics.as_mut_slice() {
                            shift_diagnostic_in_place(d, old_end, delta);
                        }
                        if let Some(m) = old.verified.as_mut() {
                            shift_mir_spans_from(m, fid, old_end, delta);
                        }
                        true
                    }
            };
            if shifted_ok {
                old.text = text;
                old.revision += 1;
                old.syntax = Some(module);
                old.last_reparse_items = Some((edit.old_items.start, edit.old_items.start));
                self.total_cache_hits += 1;
                let reused_defs = old
                    .cached_all_keys
                    .clone()
                    .unwrap_or_else(|| old.fingerprints.defs.keys().cloned().collect());
                let report = UpdateReport {
                    file: fid,
                    revision: old.revision,
                    cache_hit: true,
                    check_skipped: true,
                    changed_sigs: Vec::new(),
                    changed_bodies: Vec::new(),
                    rechecked_defs: Vec::new(),
                    reused_defs,
                    mir_reused_functions: old.verified.as_ref().map_or(0, |m| m.functions.len()),
                    mir_evicted_specializations: 0,
                    index_reused: true,
                    navigation_reused_functions: old.hir.fns.len(),
                    changed_generics: Vec::new(),
                    changed_effects: Vec::new(),
                    target_changed: false,
                    config_changed: false,
                    reused_callers: Vec::new(),
                    affected_tests: Vec::new(),
                    elapsed_us: start.elapsed().as_micros() as u64,
                };
                self.files.insert(fid, old);
                return Ok(report);
            }
            reparsed = Some((module, edit));
            prior = Some(old);
        }
        Err(Box::new(PendingUpdate {
            fid,
            path,
            text,
            target,
            edition,
            populate_reused,
            start,
            prior,
            reparsed,
            recovered_parse,
            light_recovery,
            recovery_idx_diff,
        }))
    }

    fn update_file_owned_incremental(
        &mut self,
        pending: Box<PendingUpdate>,
    ) -> Result<UpdateReport, Box<PendingUpdate>> {
        let PendingUpdate {
            fid,
            path,
            text,
            target,
            edition,
            populate_reused,
            start,
            mut prior,
            mut reparsed,
            recovered_parse,
            mut light_recovery,
            recovery_idx_diff,
        } = *pending;
        // Fast path 2: clean -> clean incremental edit with stable bindings.
        // Moves `hir`, `fingerprints`, `check`, `verified`, and `index` directly
        // without retaining duplicate copies of the 50k-line module.
        let can_try_owned = reparsed.as_ref().is_some_and(|(module, edit)| {
            // A shifted trivia edit reaching here failed the cache-wide span
            // checks in fast path 1d. HIR relocation alone cannot prove MIR reuse.
            if edit.old_items.is_empty() && edit.byte_delta != 0 {
                return false;
            }
            prior.as_ref().is_some_and(|old| {
                let check_ok = old.check.diagnostics.is_empty()
                    || (old.verified.is_none()
                        && old.check_sigs.is_some()
                        && !old.has_lowering_diags
                        && !old.hir.has_shader_operations
                        && !old
                            .hir
                            .fns
                            .values()
                            .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
                        && old.check.diagnostics.as_slice().iter().all(|d| {
                            can_shift_diagnostic(d, &edit.old_range, edit.byte_delta)
                        }));
                old.last_good.is_none()
                    && old.target == target
                    && old.parse_diags.is_empty()
                    && old.hir.diagnostics.is_empty()
                    && (old.verified.is_some() || old.check_sigs.is_some())
                    && check_ok
                    && edit.old_items.len() == edit.new_item_count
                    && hir_item_range(module, &edit.old_items).is_some_and(|hir_range| {
                        old.hir.items.get(hir_range).is_some_and(|old_slice| {
                            module
                                .items
                                .get(edit.old_items.start..edit.old_items.start + edit.new_item_count)
                                .is_some_and(|new_slice| {
                                    old_slice.iter().zip(new_slice).all(|(old_item, new_item)| {
                                        match (old_item, &new_item.kind) {
                                            (slime_hir::HirItem::Fn(id), ast::ItemKind::Fn(f)) => {
                                                old.hir
                                                    .fns
                                                    .get(id)
                                                    .is_some_and(|old_f| old_f.name == f.name.name)
                                            }
                                            (slime_hir::HirItem::Test(idx), ast::ItemKind::Test(t)) => {
                                                old.hir
                                                    .tests
                                                    .get(*idx)
                                                    .is_some_and(|old_t| old_t.name == t.name)
                                            }
                                            _ => false,
                                        }
                                    })
                                })
                        })
                    })
            })
        });
        if can_try_owned {
            let (module, edit) = reparsed.take().expect("checked is_some");
            let mut old = prior.take().expect("checked is_some");
            if edit.old_items.is_empty() && edit.new_item_count == 0 && edit.byte_delta == 0 {
                old.text = text;
                old.revision += 1;
                old.syntax = Some(module);
                old.last_reparse_items = Some((edit.old_items.start, edit.old_items.start));
                self.total_cache_hits += 1;
                let reused_defs = old
                    .cached_all_keys
                    .clone()
                    .unwrap_or_else(|| old.fingerprints.defs.keys().cloned().collect());
                let report = UpdateReport {
                    file: fid,
                    revision: old.revision,
                    cache_hit: true,
                    check_skipped: true,
                    changed_sigs: Vec::new(),
                    changed_bodies: Vec::new(),
                    rechecked_defs: Vec::new(),
                    reused_defs,
                    mir_reused_functions: old.verified.as_ref().map_or(0, |m| m.functions.len()),
                    mir_evicted_specializations: 0,
                    index_reused: true,
                    navigation_reused_functions: old.hir.fns.len(),
                    changed_generics: Vec::new(),
                    changed_effects: Vec::new(),
                    target_changed: false,
                    config_changed: false,
                    reused_callers: Vec::new(),
                    affected_tests: Vec::new(),
                    elapsed_us: start.elapsed().as_micros() as u64,
                };
                self.files.insert(fid, old);
                return Ok(report);
            }
            let old_mir_unique = old.mir_unique_names;
            let old_has_diags = !old.check.diagnostics.is_empty();
            let had_verified = old.verified.is_some();
            let check_cache_pure = old_mir_unique
                && old.hir.capabilities.is_empty()
                && old.hir.traits.is_empty()
                && old.hir.impls.is_empty()
                && old.hir.type_aliases.is_empty()
                && old.hir.consts.is_empty()
                && !old.has_hir_linear;
            let fast_pure = check_cache_pure && had_verified && !old.has_mir_linear;
            let edit_old_range = edit.old_range.clone();
            let edit_new_items =
                (edit.old_items.start, edit.old_items.start + edit.new_item_count);
            let (edit_old_items, prev_fn_meta, prev_index_snap) = if check_cache_pure {
                let hir_range = hir_item_range(&module, &edit.old_items)
                    .expect("checked in can_try_owned");
                let mut items = Vec::with_capacity(hir_range.len());
                for item in &old.hir.items[hir_range] {
                    match *item {
                        slime_hir::HirItem::Fn(id) => {
                            if let Some(f) = old.hir.fns.get(&id) {
                                items.push((id, f.span, fn_key(&old.hir, f), true));
                            }
                        }
                        slime_hir::HirItem::Test(idx) => {
                            if let Some(t) = old.hir.tests.get(idx) {
                                items.push((t.def_id, t.span, format!("test:{}", t.name), false));
                            }
                        }
                        _ => {}
                    }
                }
                (Some(items), None, None)
            } else {
                (
                    None,
                    Some(slime_lower::snapshot_fn_meta(&old.hir)),
                    Some(crate::index::PrevIndexSnapshot::capture(&old.hir)),
                )
            };
            let old_text = old.text;
            let old_rev = old.revision;
            let old_gpu = old.gpu_functions;
            let old_verified = old.verified;
            let mut old_check_sigs = old.check_sigs;
            let mut old_mir_fn_index = old.mir_fn_index;
            let mut old_mir_spec_gc = old.mir_spec_gc;
            let old_cached_def_keys = old.cached_def_keys;
            let old_cached_all_fn_ids = old.cached_all_fn_ids;
            let old_cached_all_keys = old.cached_all_keys;
            let old_intervals_disjoint = old.intervals_disjoint;
            let old_has_comptime_blocks = old.has_comptime_blocks;
            let old_has_block_items = old.has_block_items;
            let old_has_hir_linear = old.has_hir_linear;
            let old_has_mir_linear = old.has_mir_linear;
            let old_has_generic_fns = old.has_generic_fns;
            let old_has_lowering_diags = old.has_lowering_diags;
            let mut old_fp = old.fingerprints;
            let old_check = old.check;
            let old_index = old.index;
            let old_defs_len = old.hir.defs.len();
            let old_hir = old.hir;

            match relower_module(old_hir, &module, edit, target.pointer_width()) {
                Ok((hir, summary))
                    if summary.same_bindings
                        && !old_has_block_items
                        && hir.defs.len() == old_defs_len
                        && !summary.changed_defs.iter().any(|id| {
                            hir.def(*id).is_some_and(|d| d.name.starts_with("__slime_local_"))
                        }) => {
                    let fp_diff = update_def_fingerprints_for_changed(
                        &mut old_fp,
                        &hir,
                        &summary.changed_defs,
                        true,
                    );
                    let (fingerprints, fp_diff) = match fp_diff {
                        Some(diff) => (old_fp, Some(diff)),
                        None => (compute_def_fingerprints(&hir), None),
                    };
                    let (signatures, bodies) = match &fp_diff {
                        Some(diff) => (diff.changed_sigs.clone(), diff.changed_bodies.clone()),
                        None => (fingerprints.defs.keys().cloned().collect(), BTreeSet::new()),
                    };
                    let config_changed = fp_diff.is_none();
                    let intervals_disjoint = old_intervals_disjoint && summary.hir_delta == 0;
                    let (mut reuse, mut changed_key_set) = if fp_diff.is_some() {
                        let all_ranges: Vec<_> = summary
                            .unchanged_ranges
                            .iter()
                            .chain(&summary.replaced_ranges)
                            .cloned()
                            .collect();
                        reuse::plan_from_ranges_fast(
                            &hir,
                            &fingerprints,
                            &signatures,
                            &bodies,
                            &old_index.rev_deps,
                            &old_index.rev_proj_deps,
                            &all_ranges,
                            old_cached_def_keys.as_ref(),
                            intervals_disjoint,
                            old_cached_all_fn_ids.as_ref(),
                        )
                    } else {
                        (reuse::Reuse::default(), BTreeSet::new())
                    };
                    changed_key_set.extend(reuse.invalidate_caps(
                        &hir, &old_check, summary.changed_defs.iter().copied(), &old_index.rev_deps,
                    ));
                    if old_has_comptime_blocks
                        || summary.changed_defs.iter().any(|id| {
                            hir.fns.get(id).is_some_and(|f| {
                                text.get(f.span.start as usize..f.span.end as usize)
                                    .is_some_and(|s| s.contains("comptime"))
                            })
                        })
                    {
                        changed_key_set.extend(invalidate_comptime_dependents(
                            &hir,
                            &changed_key_set,
                            &mut reuse,
                        ));
                    }
                    let mut mir_changed_ids: Option<Vec<DefId>> = None;
                    let (mut check, saved_check) = if reuse.skip_module {
                        let mut c = old_check;
                        if old_has_diags && summary.byte_delta != 0 {
                            for d in c.diagnostics.as_mut_slice() {
                                shift_diagnostic_in_place(d, edit_old_range.end, summary.byte_delta);
                            }
                        }
                        (c, None)
                    } else if !reuse.ranges.is_empty() {
                        let outcome = if let (true, true, true, Some(sig_cache)) = (
                            check_cache_pure,
                            fp_diff.is_some(),
                            edit_old_items
                                .as_deref()
                                .is_some_and(|items| items.iter().all(|(_, _, _, is_fn)| *is_fn)),
                            old_check_sigs.as_mut(),
                        ) {
                            let rechecked_ids: Vec<DefId> = if signatures.is_empty()
                                && edit_old_items.as_deref().is_some_and(|items| {
                                    items.len() == summary.changed_defs.len()
                                        && reuse.ids.len() + items.len()
                                            == hir.fns.len() + hir.tests.len()
                                })
                            {
                                summary.changed_defs.clone()
                            } else {
                                let mut ids: Vec<DefId> = hir
                                    .fns
                                    .keys()
                                    .copied()
                                    .chain(hir.tests.iter().map(|t| t.def_id))
                                    .filter(|id| !reuse.ids.contains(id))
                                    .collect();
                                ids.sort_unstable();
                                ids
                            };
                            if old_has_diags && !signatures.is_empty() {
                                old_check_sigs = None;
                                OwnedCheckOutcome::Fallback(old_check)
                            } else {
                                let old_rechecked_ranges: Vec<(u32, u32)> = if summary.hir_delta == 0
                                    && rechecked_ids.len() == summary.replaced_ranges.len()
                                    && summary
                                        .replaced_ranges
                                        .iter()
                                        .all(|(_, old_r, new_r)| old_r == new_r)
                                {
                                    summary
                                        .replaced_ranges
                                        .iter()
                                        .map(|(_, old_r, _)| (old_r.start, old_r.end))
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                                let old_check_clean_for_mini = !old_has_diags
                                    || edit_old_items.as_deref().is_some_and(|items| {
                                        items.iter().all(|(_, sp, _, _)| {
                                            let range = sp.start..sp.end;
                                            old_check
                                                .diagnostics
                                                .as_slice()
                                                .iter()
                                                .all(|d| !diag_overlaps_range(d, &range))
                                        })
                                    });
                                let saved_untouched_diags = if old_has_diags {
                                    let mut diags = old_check.diagnostics.as_slice().to_vec();
                                    if summary.byte_delta != 0 {
                                        for d in &mut diags {
                                            shift_diagnostic_in_place(d, edit_old_range.end, summary.byte_delta);
                                        }
                                    }
                                    Some(diags)
                                } else {
                                    None
                                };
                                let mut old_check_for_owned = old_check;
                                if old_has_diags && summary.byte_delta != 0 {
                                    for d in old_check_for_owned.diagnostics.as_mut_slice() {
                                        shift_diagnostic_in_place(d, edit_old_range.end, summary.byte_delta);
                                    }
                                }
                                let direct_fast = !old_rechecked_ranges.is_empty()
                                    && summary.hir_delta == 0
                                    && old_rechecked_ranges
                                        .iter()
                                        .map(|&(s, e)| e.saturating_sub(s))
                                        .sum::<u32>()
                                        <= 512;
                                mir_changed_ids = Some(rechecked_ids.clone());
                                let mini_ok = signatures.is_empty()
                                    && old_check_clean_for_mini
                                    && summary.changed_defs.len() == 1
                                    && rechecked_ids.len() == 1
                                    && rechecked_ids[0] == summary.changed_defs[0]
                                    && old_rechecked_ranges.len() == 1
                                    && summary.hir_delta == 0
                                    && crate::mini_check::try_check_single_pure_fn(
                                        &hir,
                                        &mut old_check_for_owned,
                                        summary.changed_defs[0],
                                        old_rechecked_ranges[0],
                                        old_has_generic_fns,
                                        old_has_hir_linear,
                                        !signatures.is_empty(),
                                    );
                                if mini_ok {
                                    OwnedCheckOutcome::Clean(old_check_for_owned)
                                } else {
                                    match slime_check::check_module_same_bindings_owned(
                                        &hir,
                                        old_check_for_owned,
                                        sig_cache,
                                        &summary.changed_defs,
                                        &rechecked_ids,
                                        !signatures.is_empty(),
                                        &reuse.ranges,
                                        &old_rechecked_ranges,
                                        summary.hir_delta,
                                    ) {
                                        OwnedCheckOutcome::Clean(mut res) => {
                                            if let Some(diags) = saved_untouched_diags {
                                                if !direct_fast {
                                                    res.diagnostics.extend(diags);
                                                }
                                            }
                                            OwnedCheckOutcome::Clean(res)
                                        }
                                        OwnedCheckOutcome::WithErrors {
                                            mut current,
                                            previous,
                                        } => {
                                            if let Some(diags) = saved_untouched_diags {
                                                current.diagnostics.extend(diags);
                                            }
                                            OwnedCheckOutcome::WithErrors { current, previous }
                                        }
                                        OwnedCheckOutcome::Fallback(previous) => {
                                            old_check_sigs = None;
                                            try_check_module_incremental_owned(
                                                &hir,
                                                previous,
                                                &reuse.ranges,
                                                None,
                                            )
                                        }
                                    }
                                }
                            }
                        } else if old_has_diags {
                            old_check_sigs = None;
                            OwnedCheckOutcome::Fallback(old_check)
                        } else {
                            try_check_module_incremental_owned(
                                &hir,
                                old_check,
                                &reuse.ranges,
                                None,
                            )
                        };
                        match outcome {
                            OwnedCheckOutcome::Clean(res) => (res, None),
                            OwnedCheckOutcome::WithErrors { current, previous } => {
                                (current, Some(*previous))
                            }
                            OwnedCheckOutcome::Fallback(previous) => {
                                old_check_sigs = None;
                                reuse = reuse::Reuse::default();
                                (
                                    check_module_for_target(&hir, target.pointer_width()),
                                    Some(previous),
                                )
                            }
                        }
                    } else {
                        old_check_sigs = None;
                        (
                            check_module_for_target(&hir, target.pointer_width()),
                            Some(old_check),
                        )
                    };
                    if reuse.skip_module {
                        self.total_cache_hits += 1;
                    } else {
                        self.total_checks_run += 1;
                    }
                    let mut verified = None;
                    let mut saved_verified = old_verified;
                    let mut mir_reused_functions = 0;
                    let mut mir_evicted_specializations = 0;
                    let mut gpu_functions = BTreeSet::new();
                    let mut has_lowering_diags = false;
                    if had_verified && !hir.diagnostics.has_errors() && !check.diagnostics.has_errors() {
                        let mut ran_in_place = false;
                        let result = if fast_pure {
                            let previous = saved_verified.take().expect("verified present");
                            let (mir_old_range, mir_byte_delta) = match light_recovery.as_ref() {
                                Some(lr) => (lr.snap_edit.old_range.clone(), lr.snap_edit.byte_delta),
                                None => (edit_old_range.clone(), summary.byte_delta),
                            };
                            let specialization_overlaps_edit = !previous.specializations.is_empty()
                                && previous.functions.iter().any(|f| {
                                    previous.specializations.contains_key(&f.name)
                                        && f.span.start < mir_old_range.end
                                        && f.span.end > mir_old_range.start
                                });
                            let same = slime_lower::MirSameBindings {
                                previous,
                                definitions: &reuse.ids,
                                edit_old_range: mir_old_range.clone(),
                                byte_delta: mir_byte_delta,
                                unique_names: old_mir_unique,
                            };
                            let only_fns = edit_old_items
                                .as_deref()
                                .is_some_and(|items| items.iter().all(|(_, _, _, is_fn)| *is_fn));
                            // Specialization bodies cache spans relative to the template
                            // source; an overlapping byte-shifting edit requires rebuilding them.
                            let generic_shift = mir_byte_delta != 0 && specialization_overlaps_edit;
                            if only_fns && !generic_shift {
                                if let Some(fn_idx) = old_mir_fn_index.as_deref_mut() {
                                    let changed_ids = mir_changed_ids
                                        .as_deref()
                                        .unwrap_or(&summary.changed_defs);
                                    match slime_lower::lower_to_mir_in_place_same_bindings(
                                        &path,
                                        &hir,
                                        &check,
                                        same,
                                        fn_idx,
                                        changed_ids,
                                    ) {
                                        slime_lower::InPlaceMirOutcome::Updated(mir, reused) => {
                                            ran_in_place = true;
                                            Ok((mir, reused))
                                        }
                                        slime_lower::InPlaceMirOutcome::Fallback(previous) => {
                                            slime_lower::lower_to_mir_reusing_same_bindings_indexed(
                                                &path,
                                                &hir,
                                                &check,
                                                slime_lower::BuildProfile::Dev,
                                                slime_lower::MirSameBindings {
                                                    previous,
                                                    definitions: &reuse.ids,
                                                    edit_old_range: mir_old_range,
                                                    byte_delta: mir_byte_delta,
                                                    unique_names: old_mir_unique,
                                                },
                                                Some(fn_idx),
                                            )
                                        }
                                    }
                                } else {
                                    slime_lower::lower_to_mir_reusing_same_bindings(
                                        &path,
                                        &hir,
                                        &check,
                                        slime_lower::BuildProfile::Dev,
                                        same,
                                    )
                                }
                            } else {
                                slime_lower::lower_to_mir_reusing_same_bindings(
                                    &path,
                                    &hir,
                                    &check,
                                    slime_lower::BuildProfile::Dev,
                                    same,
                                )
                            }
                        } else {
                            let mir_reuse = saved_verified.take().map(|previous| {
                                slime_lower::MirReuseOwned {
                                    previous,
                                    previous_fns: prev_fn_meta.as_deref().unwrap_or(&[]),
                                    previous_text: &old_text,
                                    text: &text,
                                    definitions: &reuse.ids,
                                }
                            });
                            slime_lower::lower_to_mir_reusing_owned(
                                &path,
                                &hir,
                                &check,
                                slime_lower::BuildProfile::Dev,
                                mir_reuse,
                            )
                        }
                        .and_then(|(mut mir, mut reused)| {
                            if ran_in_place {
                                if let Some(gc) = old_mir_spec_gc.as_deref_mut() {
                                    let regular_fn_len = hir.fns.len();
                                    let mut is_reused = vec![false; mir.functions.len()];
                                    for fid in &reused {
                                        if let Some(slot) = is_reused.get_mut(fid.index()) {
                                            *slot = true;
                                        }
                                    }
                                    let changed_fids: Vec<_> = (0..mir.functions.len())
                                        .filter(|&i| !is_reused[i])
                                        .map(|i| slime_mir::FuncId(i as u32))
                                        .collect();
                                    let gc_res = gc.update_and_collect(
                                        &mut mir,
                                        &changed_fids,
                                        &mut reused,
                                        regular_fn_len,
                                    );
                                    mir_evicted_specializations = gc_res.evicted;
                                    if gc_res.invalidated_regular_index {
                                        old_mir_fn_index = None;
                                    }
                                }
                            } else {
                                old_mir_spec_gc = SpecializationGc::build(&mir).map(Box::new);
                            }
                            slime_lower::verify_mir_reusing(&mut mir, &reused)?;
                            mir_reused_functions = reused.len();
                            Ok(mir)
                        });
                        if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu) {
                            if signatures.is_empty()
                                && !old_gpu.is_empty()
                                && old_gpu.is_subset(&reuse.keys)
                            {
                                gpu_functions = old_gpu.clone();
                            } else {
                                match slime_lower::lower_to_gpu(&path, &hir, &check) {
                                    Ok(gm) => {
                                        let names: BTreeSet<_> = gm
                                            .functions
                                            .iter()
                                            .map(|function| function.name.as_str())
                                            .collect();
                                        gpu_functions.extend(
                                            hir.fns
                                                .values()
                                                .filter(|function| {
                                                    names.contains(function.name.as_str())
                                                })
                                                .map(|function| fn_key(&hir, function)),
                                        );
                                    }
                                    Err(errors) => {
                                        has_lowering_diags = true;
                                        check.diagnostics.extend(errors);
                                    }
                                }
                            }
                        }
                        match result {
                            Ok(mir) if !check.diagnostics.has_errors() => verified = Some(mir),
                            Ok(_) => {}
                            Err(errors) => {
                                has_lowering_diags = true;
                                check.diagnostics.extend(errors);
                            }
                        }
                    } else if !hir.diagnostics.has_errors() && !check.diagnostics.has_errors() {
                        if hir
                            .fns
                            .values()
                            .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
                        {
                            match slime_lower::lower_to_gpu(&path, &hir, &check) {
                                Ok(gm) => {
                                    let names: BTreeSet<_> = gm
                                        .functions
                                        .iter()
                                        .map(|function| function.name.as_str())
                                        .collect();
                                    gpu_functions.extend(
                                        hir.fns
                                            .values()
                                            .filter(|function| names.contains(function.name.as_str()))
                                            .map(|function| fn_key(&hir, function)),
                                    );
                                }
                                Err(errors) => {
                                    has_lowering_diags = true;
                                    check.diagnostics.extend(errors);
                                }
                            }
                        }
                        match slime_lower::lower_to_mir_with_profile(
                            &path,
                            &hir,
                            &check,
                            slime_lower::BuildProfile::Dev,
                        )
                        .and_then(|mut mir| {
                            slime_lower::verify_mir(&mut mir)?;
                            Ok(mir)
                        }) {
                            Ok(mir) if !check.diagnostics.has_errors() => verified = Some(mir),
                            Ok(_) => {}
                            Err(errors) => {
                                has_lowering_diags = true;
                                check.diagnostics.extend(errors);
                            }
                        }
                    } else {
                        has_lowering_diags = old_has_lowering_diags;
                    }
                    let changed: BTreeSet<_> = signatures.union(&bodies).cloned().collect();
                    let mut affected: BTreeSet<_> =
                        old_index.affected_tests_for(&changed).into_iter().collect();
                    let current_valid = hir.diagnostics.is_empty()
                        && check.diagnostics.is_empty()
                        && verified.is_some();
                    let saved_rev_deps = (!current_valid).then(|| old_index.rev_deps.clone());
                    let saved_rev_proj_deps = (!current_valid).then(|| old_index.rev_proj_deps.clone());
                    let nav_ids = (!reuse.ids.is_empty()).then_some(&reuse.ids);
                    let (index, navigation_reused_functions) = if let Some(old_items) =
                        edit_old_items.as_deref()
                    {
                        let (idx_old_range, idx_byte_delta, idx_local_delta, idx_has_restored) =
                            if let Some((rr, bd, _, old_locals_len)) = &recovery_idx_diff {
                                (
                                    rr.clone(),
                                    *bd,
                                    hir.locals.len() as i64 - *old_locals_len as i64,
                                    true,
                                )
                            } else {
                                (edit_old_range.clone(), summary.byte_delta, summary.local_delta, true)
                            };
                        let suffix_new_start =
                            i64::from(edit_old_range.end) + summary.byte_delta;
                        let invert_span = |sp: Span| -> Option<Span> {
                            if sp.end <= edit_old_range.start {
                                Some(sp)
                            } else if i64::from(sp.start) >= suffix_new_start {
                                let s = i64::from(sp.start) - summary.byte_delta;
                                let e = i64::from(sp.end) - summary.byte_delta;
                                (s >= 0 && e >= s && e <= i64::from(u32::MAX))
                                    .then(|| Span::new(sp.file, s as u32, e as u32))
                            } else {
                                None
                            }
                        };
                        let mut edited_ids = std::collections::HashSet::with_capacity(old_items.len());
                        let mut excluded_old_spans =
                            Vec::with_capacity(old_items.len() + hir.tests.len() + 2);
                        let mut removed_fn_keys = Vec::with_capacity(old_items.len() + 2);
                        let mut reindex_ids = Vec::with_capacity(old_items.len() + 2);
                        let mut reindex_test_indices = Vec::new();
                        let mut preserved = Vec::new();
                        for (did, sp, key, is_fn) in old_items {
                            // Parser edits can include the untouched item next to
                            // changed trivia. Respect the checker's reuse decision
                            // only when every source byte in the item agrees.
                            if *is_fn && recovery_idx_diff.is_none() && reuse.ids.contains(did) {
                                if let Some(f) = hir.fns.get(did) {
                                    let before = old_text.get(sp.start as usize..sp.end as usize);
                                    let after = text.get(f.span.start as usize..f.span.end as usize);
                                    if before.is_some() && before == after {
                                        preserved.push((*sp, f.span));
                                        continue;
                                    }
                                }
                            }
                            edited_ids.insert(*did);
                            excluded_old_spans.push(*sp);
                            removed_fn_keys.push(key.clone());
                            if *is_fn {
                                reindex_ids.push(*did);
                            }
                        }
                        for (tidx, t) in hir.tests.iter().enumerate() {
                            if edited_ids.contains(&t.def_id) {
                                reindex_test_indices.push(tidx);
                            } else if !reuse.ids.contains(&t.def_id) {
                                if let Some(sp) = invert_span(t.span) {
                                    excluded_old_spans.push(sp);
                                    reindex_test_indices.push(tidx);
                                } else {
                                    reindex_test_indices.push(tidx);
                                }
                            }
                        }
                        let mut extra_reindexed = false;
                        // Fast path: when only edited items were not reused, skip scanning all functions.
                        let user_fn_count = hir
                            .fns
                            .values()
                            .filter(|f| !hir.is_std_def(f.def_id))
                            .count();
                        let reused_id_count = reuse
                            .ids
                            .iter()
                            .filter(|id| {
                                !hir
                                    .fns
                                    .get(id)
                                    .is_some_and(|f| hir.is_std_def(f.def_id))
                            })
                            .count();
                        let only_edited_reindexed = reused_id_count
                            + old_items.iter().filter(|(_, _, _, is_fn)| *is_fn).count()
                            + reindex_test_indices
                                .iter()
                                .filter(|&&tidx| {
                                    !edited_ids.contains(&hir.tests[tidx].def_id)
                                })
                                .count()
                            == user_fn_count + hir.tests.len()
                            && old_items.iter().all(|(did, _, _, is_fn)| !*is_fn || !reuse.ids.contains(did));
                        if !only_edited_reindexed {
                            for f in hir.fns.values() {
                                if hir.is_std_def(f.def_id) {
                                    continue;
                                }
                                if !edited_ids.contains(&f.def_id) && !reuse.ids.contains(&f.def_id) {
                                    if let Some(sp) = invert_span(f.span) {
                                        excluded_old_spans.push(sp);
                                        removed_fn_keys.push(fn_key(&hir, f));
                                        reindex_ids.push(f.def_id);
                                    } else {
                                        extra_reindexed = true;
                                    }
                                }
                            }
                        }
                        let has_restored = if recovery_idx_diff.is_some() {
                            idx_has_restored && !extra_reindexed && !reuse.ids.is_empty()
                        } else {
                            !extra_reindexed && !reuse.ids.is_empty()
                        };
                        let idx_excluded = if let Some((rr, _, _, _)) = &recovery_idx_diff {
                            let mut ex = excluded_old_spans.clone();
                            ex.push(Span::new(fid, rr.start, rr.end));
                            ex
                        } else {
                            excluded_old_spans
                        };
                        FileIndex::refresh_same_bindings(
                            &hir,
                            &check,
                            old_index,
                            idx_old_range,
                            idx_byte_delta,
                            idx_local_delta,
                            &idx_excluded,
                            &removed_fn_keys,
                            &preserved,
                            &reindex_ids,
                            &reindex_test_indices,
                            has_restored,
                        )
                    } else {
                        FileIndex::refresh_from_snapshot(
                            &hir,
                            &check,
                            &text,
                            (
                                old_index,
                                prev_index_snap.as_ref().expect("snapshot present"),
                                old_text.as_str(),
                            ),
                            &reuse.keys,
                            nav_ids,
                        )
                    };
                    affected.extend(index.affected_tests_for(&changed));
                    if config_changed {
                        affected.extend(index.tests.values().cloned());
                    }
                    let (changed_generics, changed_effects) = match fp_diff.as_ref() {
                        Some(diff) => (diff.changed_generics.clone(), diff.changed_effects.clone()),
                        None => (
                            fingerprints.generics.keys().cloned().collect(),
                            fingerprints.effects.keys().cloned().collect(),
                        ),
                    };
                    let fast_keys = (fp_diff.is_some() && !reuse.ids.is_empty())
                        .then_some(old_cached_all_keys.as_ref())
                        .flatten();
                    let (reused_defs, rechecked_defs, reused_callers) = if let Some(all_keys) = fast_keys {
                        let callers: Vec<String> = index
                            .direct_callers_of(&bodies)
                            .into_iter()
                            .filter(|k| !changed_key_set.contains(k))
                            .collect();
                        if !populate_reused {
                            (Vec::new(), changed_key_set.iter().cloned().collect(), callers)
                        } else if reuse.skip_module {
                            (all_keys.clone(), Vec::new(), callers)
                        } else {
                            let reused = all_keys
                                .iter()
                                .filter(|k| !changed_key_set.contains(k.as_str()))
                                .cloned()
                                .collect();
                            let rechecked = changed_key_set.iter().cloned().collect();
                            (reused, rechecked, callers)
                        }
                    } else {
                        let reused_callers = index
                            .direct_callers_of(&bodies)
                            .intersection(&reuse.keys)
                            .cloned()
                            .collect();
                        let rechecked_defs = fingerprints
                            .defs
                            .keys()
                            .filter(|k| !reuse.keys.contains(*k))
                            .cloned()
                            .collect();
                        (reuse.keys.into_iter().collect(), rechecked_defs, reused_callers)
                    };
                    let sigs_empty = signatures.is_empty();
                    let report = UpdateReport {
                        file: fid,
                        revision: old_rev + 1,
                        cache_hit: reuse.skip_module,
                        check_skipped: reuse.skip_module,
                        changed_generics,
                        changed_effects,
                        target_changed: false,
                        config_changed,
                        changed_sigs: signatures.into_iter().collect(),
                        reused_callers,
                        changed_bodies: bodies.into_iter().collect(),
                        rechecked_defs,
                        reused_defs,
                        mir_reused_functions,
                        mir_evicted_specializations,
                        index_reused: false,
                        navigation_reused_functions,
                        affected_tests: affected.into_iter().collect(),
                        elapsed_us: start.elapsed().as_micros() as u64,
                    };
                    let lightweight_snap = light_recovery.is_some()
                        || (fast_pure
                            && !old_has_diags
                            && sigs_empty
                            && hir.diagnostics.is_empty()
                            && old_check_sigs.is_some()
                            && old_mir_fn_index.is_some()
                            && saved_verified.is_some()
                            && edit_old_items.as_deref().is_some_and(|items| {
                                !items.is_empty() && items.iter().all(|(_, _, _, is_fn)| *is_fn)
                            }));
                    let last_good = if current_valid || !had_verified {
                        None
                    } else if let Some(lr) = light_recovery {
                        let mut snap = lr.snap;
                        if let Some(m) = saved_verified {
                            snap.verified = m;
                            snap.mir_fn_index = old_mir_fn_index.take();
                            snap.mir_spec_gc = old_mir_spec_gc.take();
                            snap.gpu_functions = old_gpu;
                            snap.dirty_items = Some(lr.dirty_items);
                            if !sigs_empty {
                                snap.ensure_materialized(fid, edition);
                            }
                            Some(snap)
                        } else {
                            None
                        }
                    } else if lightweight_snap {
                        drop(prev_fn_meta);
                        drop(prev_index_snap);
                        drop(saved_check);
                        let saved_fp = match fp_diff {
                            Some(diff) => diff.restore_previous(&fingerprints),
                            None => compute_def_fingerprints(&hir),
                        };
                        saved_verified.map(|verified| {
                            Box::new(RecoverySnapshot {
                                text: old_text,
                                target,
                                gpu_functions: old_gpu,
                                fingerprints: saved_fp,
                                hir: None,
                                check: None,
                                verified,
                                rev_deps: saved_rev_deps.unwrap_or_default(),
                                rev_proj_deps: saved_rev_proj_deps.unwrap_or_default(),
                                syntax: None,
                                dirty_items: Some(edit_new_items.0..edit_new_items.1),
                                check_sigs: None,
                                mir_fn_index: old_mir_fn_index.take(),
                                mir_spec_gc: old_mir_spec_gc.take(),
                                mir_unique_names: old_mir_unique,
                                cached_def_keys: None,
                                cached_all_fn_ids: None,
                                cached_all_keys: None,
                                intervals_disjoint: old_intervals_disjoint,
                            })
                        })
                    } else {
                        drop(prev_fn_meta);
                        drop(prev_index_snap);
                        // Rebuild the prior clean snapshot only once on the rare clean -> invalid edge.
                        let rebuilt_parsed = parse_with_edition(fid, &old_text, edition);
                        let rebuilt_hir = lower_module_for_target(
                            ModuleId(fid.0),
                            &rebuilt_parsed.module,
                            target.pointer_width(),
                        );
                        let saved_fp = match fp_diff {
                            Some(diff) => diff.restore_previous(&fingerprints),
                            None => compute_def_fingerprints(&rebuilt_hir),
                        };
                        let rebuilt_check = match saved_check {
                            Some(c) => c,
                            None => check_module_for_target(&rebuilt_hir, target.pointer_width()),
                        };
                        let rebuilt_mir = match saved_verified {
                            Some(m) => Some(m),
                            None => slime_lower::lower_to_mir_with_profile(
                                &path,
                                &rebuilt_hir,
                                &rebuilt_check,
                                slime_lower::BuildProfile::Dev,
                            )
                            .ok()
                            .and_then(|mut m| {
                                slime_lower::verify_mir(&mut m).ok().map(|()| m)
                            }),
                        };
                        let rebuilt_gpu = if rebuilt_hir
                            .fns
                            .values()
                            .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
                        {
                            slime_lower::lower_to_gpu(&path, &rebuilt_hir, &rebuilt_check)
                                .ok()
                                .map(|gm| {
                                    let names: BTreeSet<_> = gm
                                        .functions
                                        .iter()
                                        .map(|f| f.name.as_str())
                                        .collect();
                                    rebuilt_hir
                                        .fns
                                        .values()
                                        .filter(|f| names.contains(f.name.as_str()))
                                        .map(|f| fn_key(&rebuilt_hir, f))
                                        .collect()
                                })
                                .unwrap_or_default()
                        } else {
                            BTreeSet::new()
                        };
                        let snap_check_sigs = (old_mir_unique
                            && rebuilt_hir.capabilities.is_empty()
                            && rebuilt_hir.traits.is_empty()
                            && rebuilt_hir.impls.is_empty()
                            && rebuilt_hir.type_aliases.is_empty()
                            && rebuilt_hir.consts.is_empty()
                            && !hir_has_linear_types(&rebuilt_hir))
                        .then(|| Box::new(slime_check::build_sig_cache(&rebuilt_hir, target.pointer_width())));
                        let snap_mir_fn_index = snap_check_sigs
                            .as_ref()
                            .and_then(|_| {
                                slime_lower::build_mir_fn_index(
                                    &rebuilt_hir,
                                    &rebuilt_check.shader_only,
                                    old_mir_unique,
                                )
                            })
                            .map(Box::new);
                        rebuilt_mir.map(|verified| {
                            let snap_spec_gc = SpecializationGc::build(&verified).map(Box::new);
                            Box::new(RecoverySnapshot {
                                text: old_text,
                                target,
                                gpu_functions: rebuilt_gpu,
                                fingerprints: saved_fp,
                                hir: Some(rebuilt_hir),
                                check: Some(rebuilt_check),
                                verified,
                                rev_deps: saved_rev_deps.unwrap_or_default(),
                                rev_proj_deps: saved_rev_proj_deps.unwrap_or_default(),
                                syntax: Some(rebuilt_parsed.module),
                                dirty_items: None,
                                check_sigs: snap_check_sigs,
                                mir_fn_index: snap_mir_fn_index,
                                mir_spec_gc: snap_spec_gc,
                                mir_unique_names: old_mir_unique,
                                cached_def_keys: old_cached_def_keys.clone(),
                                cached_all_fn_ids: old_cached_all_fn_ids.clone(),
                                cached_all_keys: old_cached_all_keys.clone(),
                                intervals_disjoint: old_intervals_disjoint,
                            })
                        })
                    };
                    let keep_check_cache = check_cache_pure
                        && (current_valid
                            || (lightweight_snap && last_good.is_some())
                            || (!had_verified
                                && hir.diagnostics.is_empty()
                                && old_check_sigs.is_some()));
                    let next_has_comptime = old_has_comptime_blocks
                        || summary.changed_defs.iter().any(|id| {
                            hir.fns.get(id).is_some_and(|f| {
                                text.get(f.span.start as usize..f.span.end as usize)
                                    .is_some_and(|s| s.contains("comptime"))
                            })
                        });
                    let next_has_mir_linear = if current_valid {
                        old_has_mir_linear
                    } else {
                        verified.as_ref().is_some_and(slime_mir::Module::has_linear_types)
                    };
                    let next_has_generic_fns = old_has_generic_fns
                        || summary.changed_defs.iter().any(|id| {
                            hir.fns
                                .get(id)
                                .is_some_and(|f| !f.from_std && !f.generics.is_empty())
                        });
                    self.files.insert(
                        fid,
                        FileEntry {
                            path,
                            text,
                            revision: old_rev + 1,
                            gpu_functions: if current_valid {
                                gpu_functions
                            } else {
                                BTreeSet::new()
                            },
                            target,
                            verified,
                            mir_unique_names: if current_valid
                                || (!had_verified && hir.diagnostics.is_empty())
                            {
                                old_mir_unique
                            } else {
                                slime_lower::has_unique_fn_keys(&hir)
                            },
                            mir_fn_index: if current_valid && fast_pure {
                                old_mir_fn_index
                            } else {
                                None
                            },
                            mir_spec_gc: if current_valid {
                                old_mir_spec_gc
                            } else {
                                None
                            },
                            check_sigs: if keep_check_cache {
                                old_check_sigs
                            } else {
                                None
                            },
                            cached_def_keys: if keep_check_cache {
                                old_cached_def_keys
                            } else {
                                None
                            },
                            cached_all_fn_ids: if keep_check_cache {
                                old_cached_all_fn_ids
                            } else {
                                None
                            },
                            cached_all_keys: if keep_check_cache {
                                old_cached_all_keys
                            } else {
                                None
                            },
                            intervals_disjoint: keep_check_cache && intervals_disjoint,
                            has_comptime_blocks: next_has_comptime,
                            has_block_items: old_has_block_items,
                            has_hir_linear: old_has_hir_linear,
                            has_mir_linear: next_has_mir_linear,
                            has_generic_fns: next_has_generic_fns,
                            has_lowering_diags,
                            last_reparse_items: Some(edit_new_items),
                            fingerprints,
                            syntax: Some(module),
                            parse_diags: Vec::new(),
                            hir,
                            check,
                            index,
                            last_good,
                        },
                    );
                    return Ok(report);
                }
                _ => {
                    // Fall back cleanly when bindings changed (move/delete/add) or
                    // `relower_module` declined. Rebuild prior HIR from `old_text`
                    // so the general remapping path has the exact clean baseline.
                    let mut old_verified = old_verified;
                    let (old_check_restored, last_good) = match light_recovery.take() {
                        Some(mut lr) => {
                            let mut c = old_check;
                            c.diagnostics = lr.old_diags;
                            if let Some(m) = old_verified.take() {
                                lr.snap.verified = m;
                            }
                            lr.snap.mir_fn_index = old_mir_fn_index;
                            lr.snap.mir_spec_gc = old_mir_spec_gc;
                            lr.snap.gpu_functions = old_gpu.clone();
                            lr.snap.ensure_materialized(fid, edition);
                            (c, Some(lr.snap))
                        }
                        None => (old_check, None),
                    };
                    let prev_parsed = parse_with_edition(fid, &old_text, edition);
                    let rebuilt_hir = lower_module_for_target(
                        ModuleId(fid.0),
                        &prev_parsed.module,
                        target.pointer_width(),
                    );
                    prior = Some(FileEntry {
                        path: path.clone(),
                        text: old_text,
                        revision: old_rev,
                        gpu_functions: old_gpu,
                        target,
                        verified: if last_good.is_some() { None } else { old_verified },
                        mir_unique_names: old_mir_unique,
                        mir_fn_index: None,
                        mir_spec_gc: None,
                        check_sigs: None,
                        cached_def_keys: None,
                        cached_all_fn_ids: None,
                        cached_all_keys: None,
                        intervals_disjoint: false,
                        has_comptime_blocks: old_has_comptime_blocks,
                        has_block_items: old_has_block_items,
                        has_hir_linear: old_has_hir_linear,
                        has_mir_linear: old_has_mir_linear,
                        has_generic_fns: old_has_generic_fns,
                        has_lowering_diags: old_has_lowering_diags,
                        last_reparse_items: None,
                        fingerprints: old_fp,
                        syntax: Some(module),
                        parse_diags: Vec::new(),
                        hir: rebuilt_hir,
                        check: old_check_restored,
                        index: old_index,
                        last_good,
                    });
                }
            }
        }
        Err(Box::new(PendingUpdate {
            fid,
            path,
            text,
            target,
            edition,
            populate_reused,
            start,
            prior,
            reparsed,
            recovered_parse,
            light_recovery,
            recovery_idx_diff,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn update_file_rebuild(
        &mut self,
        fid: FileId,
        path: String,
        text: String,
        target: TargetKind,
        edition: Edition,
        incremental: bool,
        start: Instant,
        input_change: Option<(u64, TargetKind)>,
        mut prior: Option<FileEntry>,
        recovered_parse: Option<(ast::Module, Vec<Diagnostic>)>,
        reparsed: Option<(ast::Module, slime_syntax::ReparseEdit)>,
    ) -> UpdateReport {
        let (module, parse_diags) = match reparsed {
            Some((module, _edit)) => (module, Vec::new()),
            None => match recovered_parse {
                Some((module, diags)) => (module, diags),
                None => match prior.as_mut().and_then(|old| old.syntax.take()) {
                    Some(module) => (module, Vec::new()),
                    None => {
                        let parsed = parse_with_edition(fid, &text, edition);
                        (parsed.module, parsed.diagnostics.as_slice().to_vec())
                    }
                },
            },
        };
        let hir = lower_module_for_target(ModuleId(fid.0), &module, target.pointer_width());
        let syntax = parse_diags.is_empty().then_some(module);
        let recovering_from_invalid = prior.as_ref().is_some_and(|old| old.last_good.is_some());
        let target_changed = prior.as_ref().is_some_and(|old| old.target != target)
            || input_change.is_some_and(|(_, old)| old != target);
        let same_bind = {
            let reusable = prior.as_ref().map(|old| {
                old.last_good
                    .as_deref()
                    .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
            });
            reusable
                .filter(|old| old.target == target && parse_diags.is_empty())
                .is_some_and(|old| reuse::same_bindings(old.hir, &hir))
        };
        let in_place_fp = if !recovering_from_invalid && !target_changed && parse_diags.is_empty() && same_bind {
            if let Some(old) = prior.as_mut() {
                let mut fp = std::mem::replace(&mut old.fingerprints, FileFingerprints::empty());
                match update_def_fingerprints_in_place(&mut fp, &old.hir, &old.text, &hir, &text) {
                    Some(diff) => Some((fp, diff)),
                    None => {
                        old.fingerprints = fp;
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let (fingerprints, fp_diff) = match in_place_fp {
            None if !incremental => (FileFingerprints::empty(), None),
            Some((fp, diff)) => (fp, Some(diff)),
            None => {
                let reusable = prior.as_ref().map(|old| {
                    old.last_good
                        .as_deref()
                        .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
                });
                let fp = compute_def_fingerprints_reusing(
                    &hir,
                    &text,
                    reusable
                        .filter(|old| old.target == target)
                        .map(|old| (old.hir, old.text, old.fingerprints, same_bind)),
                );
                (fp, None)
            }
        };
        let prev = prior.as_ref();
        let reusable = prev.map(|old| {
            old.last_good
                .as_deref()
                .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
        });
        let config_changed = input_change.is_some() || (fp_diff.is_none()
            && prev.is_some_and(|old| old.fingerprints.config != fingerprints.config));
        let (signatures, bodies) = match &fp_diff {
            Some(diff) => (diff.changed_sigs.clone(), diff.changed_bodies.clone()),
            None => match prev {
                Some(old) => diff_fingerprints(&old.fingerprints, &fingerprints),
                None => (fingerprints.defs.keys().cloned().collect(), BTreeSet::new()),
            },
        };
        let (reuse_signatures, reuse_bodies) = match reusable {
            Some(old) if recovering_from_invalid => {
                diff_fingerprints(old.fingerprints, &fingerprints)
            }
            _ => (signatures.clone(), bodies.clone()),
        };

        let old_has_diags = reusable.is_some_and(|old| !old.check.diagnostics.is_empty());
        let mut reuse = reusable
            .filter(|old| {
                old.target == target
                    && (fp_diff.is_some() || old.fingerprints.config == fingerprints.config)
                    && parse_diags.is_empty()
            })
            .map(|old| {
                reuse::plan(
                    old,
                    &hir,
                    &fingerprints,
                    &reuse_signatures,
                    &reuse_bodies,
                    fp_diff.as_ref().map(|d| &d.changed_projections),
                    same_bind,
                )
            })
            .unwrap_or_default();
        // Rekeyed declarations move diagnostic spans to unrelated offsets.
        // With existing warnings or errors, recompute them against the fresh source.
        if old_has_diags && reuse.def_remap.is_some() {
            reuse = reuse::Reuse::default();
        }
        if let Some(old) = reusable.filter(|_| !reuse.skip_module && !reuse.ranges.is_empty()) {
            let changed: Vec<_> = hir
                .fns
                .keys()
                .copied()
                .filter(|id| !reuse.ids.contains(id) && !hir.is_std_def(*id))
                .collect();
            reuse.invalidate_caps(&hir, old.check, changed, old.rev_deps);
            let mut ct_changed: BTreeSet<String> = reuse_signatures
                .iter()
                .chain(reuse_bodies.iter())
                .cloned()
                .collect();
            for (id, f) in &hir.fns {
                if !reuse.ids.contains(id) && !hir.is_std_def(*id) {
                    ct_changed.insert(crate::hash::fn_key(&hir, f));
                }
            }
            let _ = invalidate_comptime_dependents(&hir, &ct_changed, &mut reuse);
        }
        let use_owned_recovery = recovering_from_invalid
            && !target_changed
            && parse_diags.is_empty()
            && !hir.diagnostics.has_errors()
            && !reuse.ranges.is_empty()
            && !reuse.skip_module
            && prior.as_ref().is_some_and(|old| {
                old.last_good
                    .as_ref()
                    .is_some_and(|snap| snap.target == target)
            });
        let use_owned_general = !recovering_from_invalid
            && !target_changed
            && parse_diags.is_empty()
            && !hir.diagnostics.has_errors()
            && !reuse.ranges.is_empty()
            && !reuse.skip_module
            && prior
                .as_ref()
                .is_some_and(|old| old.last_good.is_none() && old.verified.is_some());
        let (mut check, general_saved_check, general_saved_verified, mut recovery_mir_hir) =
            if use_owned_recovery {
                let mut snap = prior
                    .as_mut()
                    .and_then(|o| o.last_good.take())
                    .expect("checked is_some");
                let (c, restored_chk) = match try_check_module_incremental_owned(
                    &hir,
                    snap.check.take().expect("materialized"),
                    &reuse.ranges,
                    reuse.def_remap.as_ref(),
                ) {
                    OwnedCheckOutcome::Clean(res) => (res, None),
                    OwnedCheckOutcome::WithErrors { current, previous } => (current, Some(*previous)),
                    OwnedCheckOutcome::Fallback(previous) => {
                        reuse = reuse::Reuse::default();
                        (
                            check_module_for_target(&hir, target.pointer_width()),
                            Some(previous),
                        )
                    }
                };
                snap.check = Some(restored_chk.unwrap_or(CheckResult {
                    embed_requests: Default::default(),
                    pointer_width: c.pointer_width,
                    shader_only: std::collections::HashSet::new(),
                    expr_types: slime_check::HirIdMap::default(),
                    call_type_args: slime_check::HirIdMap::default(),
                    call_trait_ids: slime_check::HirIdMap::default(),
                    diagnostics: slime_diagnostics::DiagnosticBag::new(),
                    gpu_dispatches: Vec::new(),
                    coerced_string_literals: None,
                    coerced_vec_literals: None,
                    inferred_caps: Default::default(),
                    transfers: Default::default(),
                    try_from_impls: None,
                    extern_lends: None,
                    opaque_returns: None,
                }));
                let (saved_v, rec_hir) = if c.diagnostics.has_errors() || reuse.ids.is_empty() {
                    if let Some(old) = prior.as_mut() {
                        old.last_good = Some(snap);
                    }
                    (None, None)
                } else {
                    (
                        Some(snap.verified),
                        Some((
                            snap.hir.expect("materialized"),
                            snap.text,
                            snap.target,
                            snap.gpu_functions,
                            snap.fingerprints,
                            snap.check.expect("materialized"),
                            snap.rev_deps,
                            snap.rev_proj_deps,
                        )),
                    )
                };
                (c, None, saved_v, rec_hir)
            } else if use_owned_general {
            let old = prior.as_mut().expect("checked is_some");
            let dummy_check = CheckResult {
                embed_requests: Default::default(),
                pointer_width: old.check.pointer_width,
                shader_only: std::collections::HashSet::new(),
                expr_types: slime_check::HirIdMap::default(),
                call_type_args: slime_check::HirIdMap::default(),
                call_trait_ids: slime_check::HirIdMap::default(),
                diagnostics: slime_diagnostics::DiagnosticBag::new(),
                gpu_dispatches: Vec::new(),
                coerced_string_literals: None,
                coerced_vec_literals: None,
                inferred_caps: Default::default(),
                transfers: Default::default(),
                try_from_impls: None,
                extern_lends: None,
                opaque_returns: None,
            };
            let old_check = std::mem::replace(&mut old.check, dummy_check);
            let old_verified = old.verified.take();
            match try_check_module_incremental_owned(
                &hir,
                old_check,
                &reuse.ranges,
                reuse.def_remap.as_ref(),
            ) {
                OwnedCheckOutcome::Clean(res) => (res, None, old_verified, None),
                OwnedCheckOutcome::WithErrors { current, previous } => {
                    (current, Some(*previous), old_verified, None)
                }
                OwnedCheckOutcome::Fallback(previous) => {
                    reuse = reuse::Reuse::default();
                    (
                        check_module_for_target(&hir, target.pointer_width()),
                        Some(previous),
                        old_verified,
                        None,
                    )
                }
            }
        } else {
            let reusable = prior.as_ref().map(|old| {
                old.last_good
                    .as_deref()
                    .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
            });
            let c = match reusable {
                Some(old) if reuse.skip_module => old.check.clone(),
                Some(old) if !reuse.ranges.is_empty() => match &reuse.def_remap {
                    Some(remap) => match try_check_module_incremental_rekeyed(
                        &hir,
                        old.check,
                        &reuse.ranges,
                        remap,
                    ) {
                        Some(result) => result,
                        None => {
                            reuse = reuse::Reuse::default();
                            check_module_for_target(&hir, target.pointer_width())
                        }
                    },
                    None => check_module_incremental(&hir, old.check, &reuse.ranges),
                },
                _ => check_module_for_target(&hir, target.pointer_width()),
            };
            (c, None, None, None)
        };
        if reuse.skip_module {
            self.total_cache_hits += 1;
        } else {
            self.total_checks_run += 1;
        }
        let mut verified = None;
        let mut mir_reused_functions = 0;
        let mut gpu_functions = BTreeSet::new();
        let mut has_lowering_diags = false;
        let mut restored_verified = general_saved_verified;
        if parse_diags.is_empty() && !hir.diagnostics.has_errors() && !check.diagnostics.has_errors() {
            let owned_recovery_mir = if use_owned_recovery && !reuse.ids.is_empty() {
                restored_verified.take().zip(recovery_mir_hir.as_ref())
            } else {
                None
            };
            let owned_mir = if use_owned_general && !reuse.ids.is_empty() {
                restored_verified.take().zip(prior.as_ref())
            } else {
                None
            };
            let result = if let Some((previous, (old_hir, old_text, _, _, _, _, _, _))) =
                owned_recovery_mir
            {
                let prev_fn_meta = slime_lower::snapshot_fn_meta(old_hir);
                let mir_reuse = slime_lower::MirReuseOwned {
                    previous,
                    previous_fns: &prev_fn_meta,
                    previous_text: old_text,
                    text: &text,
                    definitions: &reuse.ids,
                };
                slime_lower::lower_to_mir_reusing_owned(
                    &path,
                    &hir,
                    &check,
                    slime_lower::BuildProfile::Dev,
                    Some(mir_reuse),
                )
            } else if let Some((previous, old)) = owned_mir {
                let prev_fn_meta = slime_lower::snapshot_fn_meta(&old.hir);
                let mir_reuse = slime_lower::MirReuseOwned {
                    previous,
                    previous_fns: &prev_fn_meta,
                    previous_text: &old.text,
                    text: &text,
                    definitions: &reuse.ids,
                };
                slime_lower::lower_to_mir_reusing_owned(
                    &path,
                    &hir,
                    &check,
                    slime_lower::BuildProfile::Dev,
                    Some(mir_reuse),
                )
            } else {
                let reusable = prior.as_ref().map(|old| {
                    old.last_good
                        .as_deref()
                        .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
                });
                let mir_reuse = reusable.filter(|_| !reuse.ids.is_empty()).and_then(|old| {
                    old.verified.map(|previous| slime_lower::MirReuse {
                        previous,
                        previous_hir: old.hir,
                        previous_text: old.text,
                        text: &text,
                        definitions: &reuse.ids,
                    })
                });
                slime_lower::lower_to_mir_reusing(
                    &path,
                    &hir,
                    &check,
                    slime_lower::BuildProfile::Dev,
                    mir_reuse.as_ref(),
                )
            }
            .and_then(|(mut module, reused)| {
                slime_lower::verify_mir_reusing(&mut module, &reused)?;
                mir_reused_functions = reused.len();
                Ok(module)
            });
            let reusable_gpu = recovery_mir_hir
                .as_ref()
                .map(|(_, _, _, g, _, _, _, _)| g)
                .or_else(|| {
                    prior.as_ref().map(|old| {
                        old.last_good
                            .as_deref()
                            .map_or(&old.gpu_functions, |s| &s.gpu_functions)
                    })
                });
            if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu) {
                // Successful GPU lowering enumerates all transitive helpers.
                // Reuse its clean verdict only when the checker reused each
                // of these bodies and no interface or layout changed.
                if let Some(old_gpu) = reusable_gpu.filter(|g| {
                    reuse_signatures.is_empty()
                        && reuse.def_remap.is_none()
                        && !g.is_empty()
                        && g.is_subset(&reuse.keys)
                }) {
                    gpu_functions.clone_from(old_gpu);
                } else {
                    match slime_lower::lower_to_gpu(&path, &hir, &check) {
                        Ok(module) => {
                            // A name can also belong to a method. Track every
                            // matching definition, including qualified names.
                            let names: BTreeSet<_> = module.functions.iter()
                                .map(|function| function.name.as_str())
                                .collect();
                            gpu_functions.extend(hir.fns.values()
                                .filter(|function| names.contains(function.name.as_str()))
                                .map(|function| fn_key(&hir, function)));
                        }
                        Err(errors) => {
                            has_lowering_diags = true;
                            check.diagnostics.extend(errors);
                        }
                    }
                }
            }
            match result {
                Ok(module) if !check.diagnostics.has_errors() => verified = Some(module),
                Ok(_) => {}
                Err(errors) => {
                    has_lowering_diags = true;
                    check.diagnostics.extend(errors);
                }
            }
        }
        if use_owned_recovery && verified.is_none() {
            if let Some((old_hir, old_text, old_target, old_gpu, old_fp, old_check, old_rev_deps, old_rev_proj_deps)) =
                recovery_mir_hir.take()
            {
                let rebuilt_check = if old_check.expr_types.is_empty() && !old_hir.fns.is_empty() {
                    check_module_for_target(&old_hir, old_target.pointer_width())
                } else {
                    old_check
                };
                if let Ok(mut m) = slime_lower::lower_to_mir_with_profile(
                    &path,
                    &old_hir,
                    &rebuilt_check,
                    slime_lower::BuildProfile::Dev,
                ) {
                    if slime_lower::verify_mir(&mut m).is_ok() {
                        if let Some(old) = prior.as_mut() {
                            old.last_good = Some(Box::new(RecoverySnapshot {
                                text: old_text,
                                target: old_target,
                                gpu_functions: old_gpu,
                                fingerprints: old_fp,
                                hir: Some(old_hir),
                                check: Some(rebuilt_check),
                                verified: m,
                                rev_deps: old_rev_deps,
                                rev_proj_deps: old_rev_proj_deps,
                                syntax: None,
                                dirty_items: None,
                                check_sigs: None,
                                mir_fn_index: None,
                                mir_spec_gc: None,
                                mir_unique_names: false,
                                cached_def_keys: None,
                                cached_all_fn_ids: None,
                                cached_all_keys: None,
                                intervals_disjoint: false,
                            }));
                        }
                    }
                }
            }
        } else {
            drop(recovery_mir_hir);
        }
        if use_owned_general {
            if let Some(old) = prior.as_mut() {
                if let Some(c) = general_saved_check {
                    old.check = c;
                }
                if let Some(v) = restored_verified {
                    old.verified = Some(v);
                }
            }
        }
        let changed: BTreeSet<_> = signatures.union(&bodies).cloned().collect();
        let mut affected = BTreeSet::new();
        if let Some(old) = prior.as_ref() {
            affected.extend(old.index.affected_tests_for(&changed));
        }
        // A target switch can require a fresh checker and MIR while leaving
        // navigation byte-for-byte identical. The index depends on source
        // spans, bindings and checked expression types, not pointer width
        // directly. Retain it only after those inputs agree exactly.
        let index_reused = prior.as_ref().is_some_and(|old| {
            old.text == text
                && old.parse_diags.is_empty()
                && parse_diags.is_empty()
                && old.hir.diagnostics.is_empty()
                && hir.diagnostics.is_empty()
                && old.check.diagnostics.is_empty()
                && check.diagnostics.is_empty()
                && old.fingerprints == fingerprints
                && reuse::same_bindings(&old.hir, &hir)
                && old.check.expr_types == check.expr_types
                && old.check.call_type_args == check.call_type_args
        });
        let mut navigation_keys = reuse.keys.clone();
        let user_fn_count = hir
            .fns
            .values()
            .filter(|f| !hir.is_std_def(f.def_id))
            .count();
        let already_covered = reuse.skip_module
            || !signatures.is_empty()
            || (same_bind
                && reuse.keys.len() + bodies.len() >= user_fn_count + hir.tests.len());
        if reuse.def_remap.is_none() && !already_covered {
            let reusable = prior.as_ref().map(|old| {
                old.last_good
                    .as_deref()
                    .map_or_else(|| old.as_reuse_view(), RecoverySnapshot::as_reuse_view)
            });
            if let Some(old) = reusable.filter(|old| {
                old.target == target
                    && parse_diags.is_empty()
                    && check.diagnostics.is_empty()
            }) {
                navigation_keys.extend(reuse::index_keys(old, &hir, &fingerprints));
            }
        }
        let current_valid = parse_diags.is_empty() && hir.diagnostics.is_empty()
            && check.diagnostics.is_empty() && verified.is_some();
        // Navigation keys above were proved against `reusable`. During a
        // continuing invalid sequence that is the last clean snapshot, not
        // the immediately previous invalid index. Rebuild navigation for the
        // invalid revision instead of mixing those two source histories.
        if !current_valid && recovering_from_invalid {
            navigation_keys.clear();
        }
        let saved_rev_deps = if !current_valid
            && !recovering_from_invalid
            && prior.as_ref().is_some_and(|old| old.verified.is_some())
        {
            prior.as_ref().map(|old| (old.index.rev_deps.clone(), old.index.rev_proj_deps.clone()))
        } else {
            None
        };
        let previous_index = match prior.as_mut() {
            Some(old) if recovering_from_invalid => {
                if current_valid {
                    drop(std::mem::take(&mut old.index));
                }
                None
            }
            Some(old) => Some((std::mem::take(&mut old.index), &old.hir, old.text.as_str())),
            None => None,
        };
        let identity_bindings = same_bind && !recovering_from_invalid && reuse.def_remap.is_none();
        let nav_ids = (already_covered && !reuse.ids.is_empty()).then_some(&reuse.ids);
        let need_index = incremental || !parse_diags.is_empty()
            || !hir.diagnostics.is_empty() || !check.diagnostics.is_empty();
        let (index, navigation_reused_functions) = match previous_index {
            None if !need_index => (FileIndex::default(), 0),
            Some((index, _, _)) if index_reused => (index, hir.fns.len()),
            previous => FileIndex::refresh(
                &hir,
                &check,
                &text,
                previous,
                &navigation_keys,
                nav_ids,
                reuse.def_remap.as_ref(),
                identity_bindings,
            ),
        };
        affected.extend(index.affected_tests_for(&changed));
        let prev = prior.as_ref();
        if target_changed || config_changed {
            affected.extend(index.tests.values().cloned());
        }
        let revision = prev.map(|old| old.revision)
            .or_else(|| input_change.map(|(rev, _)| rev))
            .unwrap_or(0) + 1;
        let (changed_generics, changed_effects) = match fp_diff.as_ref() {
            Some(diff) => (diff.changed_generics.clone(), diff.changed_effects.clone()),
            None => (
                changed_contracts(prev.map(|e| &e.fingerprints.generics), &fingerprints.generics),
                changed_contracts(prev.map(|e| &e.fingerprints.effects), &fingerprints.effects),
            ),
        };
        let mut report = UpdateReport {
            file: fid,
            revision,
            cache_hit: reuse.skip_module,
            check_skipped: reuse.skip_module,
            changed_generics,
            changed_effects,
            target_changed,
            config_changed,
            changed_sigs: signatures.into_iter().collect(),
            reused_callers: index.direct_callers_of(&bodies).intersection(&reuse.keys).cloned().collect(),
            changed_bodies: bodies.into_iter().collect(),
            rechecked_defs: fingerprints.defs.keys().filter(|k| !reuse.keys.contains(*k)).cloned().collect(),
            reused_defs: reuse.keys.into_iter().collect(),
            mir_reused_functions,
            mir_evicted_specializations: 0,
            index_reused,
            navigation_reused_functions,
            affected_tests: affected.into_iter().collect(),
            elapsed_us: 0,
        };
        let last_good = if current_valid {
            None
        } else if prior.as_ref().is_some_and(|old| old.last_good.is_some()) {
            prior.as_mut().and_then(|old| old.last_good.take())
        } else if let Some(old) = prior.take().filter(|old| old.verified.is_some()) {
            let saved_fp = match fp_diff {
                Some(diff) => diff.restore_previous(&fingerprints),
                None => old.fingerprints,
            };
            let (rev_deps, rev_proj_deps) = saved_rev_deps.unwrap_or_default();
            let snap_syntax = if old.parse_diags.is_empty() {
                Some(parse_with_edition(fid, &old.text, edition).module)
            } else {
                None
            };
            Some(Box::new(RecoverySnapshot {
                text: old.text,
                target: old.target,
                gpu_functions: old.gpu_functions,
                fingerprints: saved_fp,
                hir: Some(old.hir),
                check: Some(old.check),
                verified: old.verified.expect("checked verified MIR"),
                rev_deps,
                rev_proj_deps,
                syntax: snap_syntax,
                dirty_items: None,
                check_sigs: old.check_sigs,
                mir_fn_index: old.mir_fn_index,
                mir_spec_gc: old.mir_spec_gc,
                mir_unique_names: old.mir_unique_names,
                cached_def_keys: old.cached_def_keys,
                cached_all_fn_ids: old.cached_all_fn_ids,
                cached_all_keys: old.cached_all_keys,
                intervals_disjoint: old.intervals_disjoint,
            }))
        } else {
            None
        };
        let mir_unique_names = incremental && slime_lower::has_unique_fn_keys(&hir);
        let check_cache_pure = parse_diags.is_empty()
            && hir.diagnostics.is_empty()
            && mir_unique_names
            && hir.capabilities.is_empty()
            && hir.traits.is_empty()
            && hir.impls.is_empty()
            && hir.type_aliases.is_empty()
            && hir.consts.is_empty()
            && !hir_has_linear_types(&hir);
        let pure_valid = verified.is_some()
            && check_cache_pure
            && !verified.as_ref().is_some_and(slime_mir::Module::has_linear_types);
        let mir_fn_index = pure_valid
            .then(|| slime_lower::build_mir_fn_index(&hir, &check.shader_only, mir_unique_names))
            .flatten()
            .map(Box::new);
        let mir_spec_gc = verified
            .as_ref()
            .filter(|_| incremental)
            .and_then(SpecializationGc::build)
            .map(Box::new);
        let check_sigs = check_cache_pure
            .then(|| Box::new(slime_check::build_sig_cache(&hir, target.pointer_width())));
        let (cached_def_keys, cached_all_fn_ids, cached_all_keys, intervals_disjoint) =
            if check_cache_pure {
            let mut map = HashMap::with_capacity(hir.fns.len() + hir.tests.len());
            let mut fn_ids = BTreeSet::new();
            let mut intervals = Vec::with_capacity(hir.fns.len() + hir.tests.len());
            for (&id, f) in &hir.fns {
                map.insert(id, fn_key(&hir, f));
                fn_ids.insert(id);
                intervals.push(&f.node_ids);
            }
            for t in &hir.tests {
                map.insert(t.def_id, format!("test:{}", t.name));
                fn_ids.insert(t.def_id);
                intervals.push(&t.node_ids);
            }
            let mut all_keys: Vec<String> = map.values().cloned().collect();
            all_keys.sort();
            intervals.sort_unstable_by_key(|r| r.start);
            let disjoint = intervals.windows(2).all(|p| p[0].end <= p[1].start);
            (Some(map), Some(fn_ids), Some(all_keys), disjoint)
        } else {
            (None, None, None, false)
        };
        let has_comptime_blocks = text.contains("comptime");
        let has_block_items = hir.defs.iter().any(|d| d.name.starts_with("__slime_local_"));
        let has_hir_linear = hir_has_linear_types(&hir);
        let has_mir_linear = verified.as_ref().is_some_and(slime_mir::Module::has_linear_types);
        let has_generic_fns = hir
            .fns
            .values()
            .any(|f| !f.from_std && !f.generics.is_empty());
        self.files.insert(fid, FileEntry {
            path, text, revision, gpu_functions, target, verified, mir_unique_names, mir_fn_index, mir_spec_gc, check_sigs, cached_def_keys, cached_all_fn_ids, cached_all_keys, intervals_disjoint, has_comptime_blocks, has_block_items, has_hir_linear, has_mir_linear, has_generic_fns, has_lowering_diags, last_reparse_items: None, fingerprints, syntax, parse_diags,
            hir, check, index, last_good,
        });
        drop(prior);
        report.elapsed_us = start.elapsed().as_micros() as u64;
        report
    }

    /// Verified development MIR of the latest buffer, absent on compile errors.
    pub fn verified_mir(&self, file: FileId) -> Option<&slime_mir::Module> {
        self.files.get(&file)?.verified.as_ref()
    }

    /// Removes a file from the database.
    pub fn remove_file(&mut self, path: &str) -> bool {
        let Some(fid) = self.path_to_id.remove(path) else {
            return false;
        };
        self.files.remove(&fid);
        self.source_map.take();
        true
    }

    /// Looks up the [`FileId`] for a registered path/URI.
    pub fn file_id(&self, path: &str) -> Option<FileId> {
        self.path_to_id.get(path).copied()
    }

    /// Returns the path/URI associated with a [`FileId`].
    pub fn file_path(&self, file: FileId) -> Option<&str> {
        self.files.get(&file).map(|e| e.path.as_str())
    }

    /// Returns the current source text of `file`.
    pub fn source(&self, file: FileId) -> Option<&str> {
        self.files.get(&file).map(|e| e.text.as_str())
    }

    /// Returns a snapshot [`SourceMap`] containing all loaded files.
    pub fn source_map(&self) -> &SourceMap {
        self.source_map.get_or_init(|| {
            let mut sources = SourceMap::new();
            for idx in 0..self.next_file_id {
                if let Some(entry) = self.files.get(&FileId(idx)) {
                    sources.add_file(entry.path.clone(), entry.text.clone());
                } else {
                    // Preserve FileId indices when a file is closed.
                    sources.add_file(String::new(), String::new());
                }
            }
            sources
        })
    }

    /// Returns all parse, HIR, and type/safety diagnostics for `file`.
    pub fn diagnostics(&self, file: FileId) -> Vec<Diagnostic> {
        let Some(entry) = self.files.get(&file) else {
            return Vec::new();
        };
        let mut out = entry.parse_diags.clone();
        out.extend(entry.hir.diagnostics.as_slice().iter().cloned());
        out.extend(entry.check.diagnostics.as_slice().iter().cloned());
        if !out.is_empty() {
            let owned_single;
            let sources = if let Some(shared) = self.source_map.get() {
                shared
            } else {
                let mut single = SourceMap::new();
                let _ = single.add_file_with_id(file, entry.path.clone(), entry.text.clone());
                slime_hir::register_std_sources(&mut single);
                owned_single = single;
                &owned_single
            };
            let ctx = crate::fix_ctx::build_fix_context(
                &entry.hir,
                &entry.index,
                entry.syntax.as_ref(),
                sources,
            );
            slime_diagnostics::synthesize_suggestions(&mut out, sources, &ctx);
            // Diagnostic emission order depends on hash-map iteration in std-module
            // loading and type collection. Keep published editor diagnostics stable.
            out.sort_by(|a, b| {
                let span = |d: &Diagnostic| {
                    d.primary_span()
                        .map_or((u32::MAX, u32::MAX, u32::MAX), |s| (s.file.0, s.start, s.end))
                };
                span(a)
                    .cmp(&span(b))
                    .then_with(|| a.code.map(|c| c.as_str()).cmp(&b.code.map(|c| c.as_str())))
                    .then_with(|| a.message.cmp(&b.message))
                    .then_with(|| a.severity.as_str().cmp(b.severity.as_str()))
            });
        }
        out
    }

    /// Renders diagnostics for `file` as human-readable terminal text.
    pub fn diagnostics_human(&self, file: FileId) -> String {
        let diags = self.diagnostics(file);
        if diags.is_empty() {
            return String::new();
        }
        let owned_single;
        let sources = if let Some(shared) = self.source_map.get() {
            shared
        } else if let Some(entry) = self.files.get(&file) {
            let mut single = SourceMap::new();
            let _ = single.add_file_with_id(file, entry.path.clone(), entry.text.clone());
            slime_hir::register_std_sources(&mut single);
            owned_single = single;
            &owned_single
        } else {
            self.source_map()
        };
        render_diagnostics_human(
            &diags,
            sources,
            RenderConfig {
                color: ColorMode::Never,
                ..RenderConfig::default()
            },
        )
    }

    /// Renders diagnostics for `file` as structured JSON.
    pub fn diagnostics_json(&self, file: FileId) -> String {
        let diags = self.diagnostics(file);
        if diags.is_empty() {
            return "[]".to_owned();
        }
        let owned_single;
        let sources = if let Some(shared) = self.source_map.get() {
            shared
        } else if let Some(entry) = self.files.get(&file) {
            let mut single = SourceMap::new();
            let _ = single.add_file_with_id(file, entry.path.clone(), entry.text.clone());
            slime_hir::register_std_sources(&mut single);
            owned_single = single;
            &owned_single
        } else {
            self.source_map()
        };
        render_diagnostics_json(&diags, sources)
    }

    /// Returns semantic hover information at byte offset `offset` inside `file`.
    pub fn hover(&self, file: FileId, offset: u32) -> Option<HoverInfo> {
        self.files.get(&file)?.index.hover_at(offset).cloned()
    }

    /// Resolves go-to-definition for the symbol at byte offset `offset` inside `file`.
    pub fn goto_definition(&self, file: FileId, offset: u32) -> Option<Location> {
        self.files.get(&file)?.index.definition_at(offset)
    }

    /// Returns hierarchical document symbols for `file`.
    pub fn document_symbols(&self, file: FileId) -> Vec<DocumentSymbol> {
        self.files
            .get(&file)
            .map(|e| e.index.symbols.clone())
            .unwrap_or_default()
    }

    /// Returns all references to the symbol at byte offset `offset` inside `file`.
    pub fn references(&self, file: FileId, offset: u32) -> Vec<Location> {
        self.files
            .get(&file)
            .map(|e| e.index.references_at(offset))
            .unwrap_or_default()
    }

    /// Returns all references to `def_id` inside `file`.
    pub fn references_of_def(&self, file: FileId, def_id: DefId) -> Vec<Location> {
        self.files
            .get(&file)
            .map(|e| e.index.references_of_def(def_id))
            .unwrap_or_default()
    }

    /// Computes context-aware completions at byte offset `offset` inside `file`.
    pub fn completions(&self, file: FileId, offset: u32) -> Vec<CompletionItem> {
        let Some(entry) = self.files.get(&file) else {
            return Vec::new();
        };
        entry.index.completions_at(&entry.text, offset)
    }

    /// Returns all test names registered in `file`.
    pub fn all_tests(&self, file: FileId) -> Vec<String> {
        self.files
            .get(&file)
            .map(|e| e.index.tests.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Formats `file` using `slime-syntax::format_source`, returning `None` if parsing failed.
    pub fn format_file(&self, file: FileId) -> Option<String> {
        let entry = self.files.get(&file)?;
        format_source_with_edition(&entry.text, entry.hir.edition).ok()
    }

    /// Returns the total number of semantic checks executed vs total updates and cache hits.
    pub fn stats(&self) -> (u64, u64, u64) {
        (
            self.total_updates,
            self.total_cache_hits,
            self.total_checks_run,
        )
    }

    /// Executes a structured JSON query matching `slime query --json`.
    pub fn query_json(
        &self,
        query: &str,
        file: FileId,
        offset: Option<u32>,
    ) -> Result<String, QueryError> {
        if !self.files.contains_key(&file) {
            return Err(QueryError::UnknownFile(format!("file#{}", file.0)));
        }
        match query {
            "diagnostics" => Ok(self.diagnostics_json(file)),
            "hover" => match self.hover(file, offset.unwrap_or(0)) {
                Some(h) => Ok(format!(
                    "{{\"label\":\"{}\",\"type\":\"{}\",\"span\":[{},{}],\"markdown\":\"{}\"}}",
                    json_escape(&h.label),
                    json_escape(&h.type_str),
                    h.span.start,
                    h.span.end,
                    json_escape(&h.markdown)
                )),
                None => Ok("null".to_string()),
            },
            "definition" => match self.goto_definition(file, offset.unwrap_or(0)) {
                Some(loc) => Ok(format!(
                    "{{\"file\":{},\"start\":{},\"end\":{}}}",
                    loc.file.0, loc.span.start, loc.span.end
                )),
                None => Ok("null".to_string()),
            },
            "symbols" => {
                let syms = self.document_symbols(file);
                let mut out = String::from("[");
                for (i, s) in syms.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(
                        out,
                        "{{\"name\":\"{}\",\"kind\":\"{:?}\",\"start\":{},\"end\":{}}}",
                        json_escape(&s.name),
                        s.kind,
                        s.span.start,
                        s.span.end
                    );
                }
                out.push(']');
                Ok(out)
            }
            "completions" => {
                let items = self.completions(file, offset.unwrap_or(0));
                let mut out = String::from("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let detail = item
                        .detail
                        .as_deref()
                        .map(|d| format!("\"{}\"", json_escape(d)))
                        .unwrap_or_else(|| "null".to_string());
                    let _ = write!(
                        out,
                        "{{\"label\":\"{}\",\"kind\":\"{:?}\",\"detail\":{detail}}}",
                        json_escape(&item.label),
                        item.kind
                    );
                }
                out.push(']');
                Ok(out)
            }
            "references" => {
                let locs = self.references(file, offset.unwrap_or(0));
                let mut out = String::from("[");
                for (i, loc) in locs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(
                        out,
                        "{{\"file\":{},\"start\":{},\"end\":{}}}",
                        loc.file.0, loc.span.start, loc.span.end
                    );
                }
                out.push(']');
                Ok(out)
            }
            "stats" => {
                let (updates, hits, checks) = self.stats();
                Ok(format!(
                    "{{\"updates\":{updates},\"cache_hits\":{hits},\"checks_run\":{checks}}}"
                ))
            }
            other => Err(QueryError::UnknownQuery(other.to_string())),
        }
    }

    /// Accesses the lowered [`HirModule`] for `file`.
    pub fn hir(&self, file: FileId) -> Option<&HirModule> {
        self.files.get(&file).map(|e| &e.hir)
    }

    /// Accesses the latest [`CheckResult`] for `file`.
    pub fn check_result(&self, file: FileId) -> Option<&CheckResult> {
        self.files.get(&file).map(|e| &e.check)
    }

    /// Accesses the [`FileIndex`] for `file`.
    pub fn file_index(&self, file: FileId) -> Option<&FileIndex> {
        self.files.get(&file).map(|e| &e.index)
    }

    /// Helper returning 1-based `(start_line, start_col), (end_line, end_col)` via `SourceMap`.
    pub fn span_line_col(&self, span: Span) -> Option<((usize, usize), (usize, usize))> {
        let sf = self.source_map().get(span.file)?;
        let (s, e) = sf.span_line_cols(span);
        Some(((s.line, s.column), (e.line, e.column)))
    }
}

/// Both revisions already use sorted keys. Merge them in one pass, visiting
/// a changed key exactly once, including insertions and removals.
fn visit_changes<T: PartialEq>(
    previous: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
    mut changed: impl FnMut(&str, Option<(&T, &T)>),
) {
    let mut old = previous.iter().peekable();
    for (key, value) in current {
        while let Some((removed, _)) = old.next_if(|(name, _)| *name < key) {
            changed(removed, None);
        }
        match old.next_if(|(name, _)| *name == key) {
            Some((_, prior)) if prior == value => {}
            Some((_, prior)) => changed(key, Some((prior, value))),
            None => changed(key, None),
        }
    }
    for (removed, _) in old {
        changed(removed, None);
    }
}

fn changed_contracts(
    previous: Option<&BTreeMap<String, DefHash>>,
    current: &BTreeMap<String, DefHash>,
) -> Vec<String> {
    let Some(previous) = previous else {
        return current.keys().cloned().collect();
    };
    let mut keys = Vec::new();
    visit_changes(previous, current, |key, _| keys.push(key.to_owned()));
    keys
}

fn diff_fingerprints(
    prev: &FileFingerprints,
    cur: &FileFingerprints,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut changed_sigs = BTreeSet::new();
    let mut changed_bodies = BTreeSet::new();
    visit_changes(&prev.defs, &cur.defs, |key, values| {
        if values.is_some_and(|(old, new)| old.sig_hash == new.sig_hash) {
            changed_bodies.insert(key.to_owned());
        } else {
            changed_sigs.insert(key.to_owned());
        }
    });
    (changed_sigs, changed_bodies)
}

fn span_overlaps_range(span: Span, range: &std::ops::Range<u32>) -> bool {
    if span.start == span.end {
        span.start >= range.start && span.start <= range.end
    } else {
        span.start < range.end && span.end > range.start
    }
}

fn diag_overlaps_range(d: &Diagnostic, range: &std::ops::Range<u32>) -> bool {
    if d.labels.is_empty() {
        return true;
    }
    d.labels.iter().any(|l| span_overlaps_range(l.span, range))
        || d.suggestions.iter().any(|s| span_overlaps_range(s.span, range))
}

fn can_shift_span(span: Span, edit_old_range: &std::ops::Range<u32>, byte_delta: i64) -> bool {
    if span.end <= edit_old_range.start {
        return true;
    }
    if span.start < edit_old_range.end {
        return false;
    }
    let s = i64::from(span.start) + byte_delta;
    let e = i64::from(span.end) + byte_delta;
    s >= 0 && e >= s && e <= i64::from(u32::MAX)
}

fn can_shift_diagnostic(
    d: &Diagnostic,
    edit_old_range: &std::ops::Range<u32>,
    byte_delta: i64,
) -> bool {
    !diag_overlaps_range(d, edit_old_range)
        && d.labels
            .iter()
            .all(|l| can_shift_span(l.span, edit_old_range, byte_delta))
        && d.suggestions
            .iter()
            .all(|s| can_shift_span(s.span, edit_old_range, byte_delta))
}

fn can_shift_mir_spans_from(
    mir: &slime_mir::Module,
    file: FileId,
    old_end: u32,
    byte_delta: i64,
) -> bool {
    let shift = |sp: slime_mir::Span| -> Option<slime_mir::Span> {
        if sp.is_synthetic() || sp.file != file.0 || sp.end <= old_end {
            return Some(sp);
        }
        if sp.start < old_end {
            return None;
        }
        let s = u32::try_from(i64::from(sp.start) + byte_delta).ok()?;
        let e = u32::try_from(i64::from(sp.end) + byte_delta).ok()?;
        Some(slime_mir::Span::new(sp.file, s, e))
    };
    for f in &mir.functions {
        let Some(next) = shift(f.span) else {
            return false;
        };
        if next != f.span && !f.can_relocate_source_spans(f.span, next) {
            return false;
        }
    }
    mir.globals.iter().all(|g| shift(g.span).is_some())
        && mir.embedded_assets.keys().all(|&sp| shift(sp).is_some())
        && mir.assertion_messages.keys().all(|&sp| shift(sp).is_some())
}

fn shift_mir_spans_from(
    mir: &mut slime_mir::Module,
    file: FileId,
    old_end: u32,
    byte_delta: i64,
) {
    let shift = |sp: slime_mir::Span| -> slime_mir::Span {
        if sp.is_synthetic() || sp.file != file.0 || sp.end <= old_end {
            return sp;
        }
        slime_mir::Span::new(
            sp.file,
            (i64::from(sp.start) + byte_delta) as u32,
            (i64::from(sp.end) + byte_delta) as u32,
        )
    };
    for f in &mut mir.functions {
        let old = f.span;
        let next = shift(old);
        if next != old {
            let ok = f.relocate_source_spans_in_place(old, next);
            debug_assert!(ok, "pre-checked MIR relocation failed");
        }
    }
    for g in &mut mir.globals {
        g.span = shift(g.span);
    }
    if !mir.embedded_assets.is_empty() {
        let old_assets = std::mem::take(&mut mir.embedded_assets);
        for (sp, v) in old_assets {
            mir.embedded_assets.insert(shift(sp), v);
        }
    }
    if !mir.assertion_messages.is_empty() {
        let old_msgs = std::mem::take(&mut mir.assertion_messages);
        for (sp, v) in old_msgs {
            mir.assertion_messages.insert(shift(sp), v);
        }
    }
}

fn shift_span_in_place(span: &mut Span, edit_old_end: u32, byte_delta: i64) {
    if byte_delta != 0 && span.start >= edit_old_end {
        span.start = (i64::from(span.start) + byte_delta) as u32;
        span.end = (i64::from(span.end) + byte_delta) as u32;
    }
}

fn shift_diagnostic_in_place(d: &mut Diagnostic, edit_old_end: u32, byte_delta: i64) {
    if byte_delta == 0 {
        return;
    }
    for l in &mut d.labels {
        shift_span_in_place(&mut l.span, edit_old_end, byte_delta);
    }
    for s in &mut d.suggestions {
        shift_span_in_place(&mut s.span, edit_old_end, byte_delta);
    }
}

fn hir_item_span(hir: &HirModule, item: &slime_hir::HirItem) -> Option<Span> {
    match item {
        slime_hir::HirItem::Fn(id) => hir.fns.get(id).map(|f| f.span),
        slime_hir::HirItem::Test(idx) => hir.tests.get(*idx).map(|t| t.span),
        slime_hir::HirItem::Struct(id) => hir.structs.get(id).map(|s| s.span),
        slime_hir::HirItem::Enum(id) => hir.enums.get(id).map(|e| e.span),
        slime_hir::HirItem::Trait(id) => hir.traits.get(id).map(|t| t.span),
        slime_hir::HirItem::Const(id) => hir.consts.get(id).map(|c| c.span),
        slime_hir::HirItem::TypeAlias(id) => hir.type_aliases.get(id).map(|t| t.span),
        _ => None,
    }
}

fn hir_item_range(
    module: &ast::Module,
    range: &std::ops::Range<usize>,
) -> Option<std::ops::Range<usize>> {
    let leading_uses = module
        .items
        .get(..range.start)?
        .iter()
        .filter(|item| matches!(item.kind, ast::ItemKind::Use(_)))
        .count();
    if module
        .items
        .get(range.clone())?
        .iter()
        .any(|item| matches!(item.kind, ast::ItemKind::Use(_)))
    {
        return None;
    }
    Some(range.start.checked_sub(leading_uses)?..range.end.checked_sub(leading_uses)?)
}

fn hir_has_linear_types(hir: &HirModule) -> bool {
    hir.structs.values().any(|s| s.attrs.is_linear)
        || hir.enums.values().any(|e| e.attrs.is_linear)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod snapshot_tests {
    use super::SlimeDb;

    #[test]
    fn invalid_edit_sequence_retains_at_most_one_clean_revision() {
        let mut db = SlimeDb::new();
        let first = db.set_file("bounded.slime", "fn value() -> u32 { 1u32 }");
        for step in 0..20 {
            db.set_file("bounded.slime", format!("fn value() -> u32 {{ absent_{step} }}"));
            let current = db.files.get(&first.file).expect("loaded file");
            assert!(current.verified.is_none());
            let clean = current.last_good.as_ref().expect("one clean snapshot");
            assert!(!clean.verified.functions.is_empty());
        }
        db.set_file("bounded.slime", "fn value() -> u32 { 2u32 }");
        assert!(db.files.get(&first.file).expect("loaded file").last_good.is_none());
    }
}
