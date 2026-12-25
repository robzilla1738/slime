//! Multi-file incremental [`SlimeDb`] query store powering `slime lsp` and `slime query --json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::sync::OnceLock;
use std::time::Instant;

mod reuse;

use slime_check::{check_module_for_target, check_module_incremental, try_check_module_incremental_rekeyed, CheckResult};
use slime_pkg::TargetKind;
use slime_diagnostics::{
    render_diagnostics_human, render_diagnostics_json, ColorMode, Diagnostic, FileId, RenderConfig,
    SourceMap, Span,
};
use slime_hir::{lower_module_for_target, DefHash, DefId, HirModule, ModuleId};
use slime_syntax::{ast, format_source, parse, reparse_module_range};

use crate::hash::{
    compute_def_fingerprints_reusing, fn_key, update_def_fingerprints_in_place, FileFingerprints,
};
use crate::index::{CompletionItem, DocumentSymbol, FileIndex, HoverInfo, Location};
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
struct RecoverySnapshot {
    text: String,
    target: TargetKind,
    gpu_functions: BTreeSet<String>,
    fingerprints: FileFingerprints,
    hir: HirModule,
    check: CheckResult,
    verified: slime_mir::Module,
    rev_deps: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Copy)]
struct ReuseView<'a> {
    text: &'a str,
    target: TargetKind,
    gpu_functions: &'a BTreeSet<String>,
    fingerprints: &'a FileFingerprints,
    hir: &'a HirModule,
    check: &'a CheckResult,
    verified: Option<&'a slime_mir::Module>,
    rev_deps: &'a BTreeMap<String, BTreeSet<String>>,
    parse_clean: bool,
    check_clean: bool,
}

impl FileEntry {
    fn as_reuse_view(&self) -> ReuseView<'_> {
        ReuseView {
            text: &self.text,
            target: self.target,
            gpu_functions: &self.gpu_functions,
            fingerprints: &self.fingerprints,
            hir: &self.hir,
            check: &self.check,
            verified: self.verified.as_ref(),
            rev_deps: &self.index.rev_deps,
            parse_clean: self.parse_diags.is_empty(),
            check_clean: self.check.diagnostics.as_slice().is_empty(),
        }
    }
}

impl RecoverySnapshot {
    fn as_reuse_view(&self) -> ReuseView<'_> {
        ReuseView {
            text: &self.text,
            target: self.target,
            gpu_functions: &self.gpu_functions,
            fingerprints: &self.fingerprints,
            hir: &self.hir,
            check: &self.check,
            verified: Some(&self.verified),
            rev_deps: &self.rev_deps,
            parse_clean: true,
            check_clean: true,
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

/// Multi-file definition-addressed incremental query database for Slime.
pub struct SlimeDb {
    next_file_id: u32,
    path_to_id: BTreeMap<String, FileId>,
    files: BTreeMap<FileId, FileEntry>,
    source_map: OnceLock<SourceMap>,
    total_updates: u64,
    total_cache_hits: u64,
    total_checks_run: u64,
    pub(crate) workspace: Option<WorkspaceState>,
}

impl Default for SlimeDb {
    fn default() -> Self {
        Self::new()
    }
}

impl SlimeDb {
    /// Creates an empty [`SlimeDb`].
    pub fn new() -> Self {
        Self {
            next_file_id: 0,
            path_to_id: BTreeMap::new(),
            files: BTreeMap::new(),
            source_map: OnceLock::new(),
            total_updates: 0,
            total_cache_hits: 0,
            total_checks_run: 0,
            workspace: None,
        }
    }

    /// Returns the combined semantic fingerprint hash of `file`, if loaded.
    pub(crate) fn file_combined_hash(&self, file: FileId) -> Option<DefHash> {
        self.files
            .get(&file)
            .map(|e| e.fingerprints.combined_hash)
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
        let start = Instant::now();
        let path = path.into();
        let text = text.into();
        self.total_updates += 1;

        let existing_id = self.path_to_id.get(&path).copied();

        // Fast path 1: byte-identical content — zero parse, zero lower, zero check.
        if let Some(fid) = existing_id {
            if let Some(entry) = self.files.get_mut(&fid) {
                if entry.target == target && entry.text == text {
                    entry.revision += 1;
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
        let reparsed = prior.as_mut().and_then(|old| {
            let mut module = old.syntax.take()?;
            let edit = reparse_module_range(&mut module, &old.text, &text)?;
            Some((module, edit))
        });
        let (module, parse_diags) = match reparsed {
            Some((module, _edit)) => (module, Vec::new()),
            None => {
                let parsed = parse(fid, &text);
                (parsed.module, parsed.diagnostics.as_slice().to_vec())
            }
        };
        let hir = lower_module_for_target(ModuleId(fid.0), &module, target.pointer_width());
        let syntax = parse_diags.is_empty().then_some(module);
        let recovering_from_invalid = prior.as_ref().is_some_and(|old| old.last_good.is_some());
        let target_changed = prior.as_ref().is_some_and(|old| old.target != target);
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
                let mut fp = std::mem::replace(
                    &mut old.fingerprints,
                    FileFingerprints {
                        defs: BTreeMap::new(),
                        generics: BTreeMap::new(),
                        effects: BTreeMap::new(),
                        config: DefHash(0),
                        combined_hash: DefHash(0),
                    },
                );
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
        let config_changed = fp_diff.is_none()
            && prev.is_some_and(|old| old.fingerprints.config != fingerprints.config);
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

        let mut reuse = reusable
            .filter(|old| {
                old.target == target
                    && (fp_diff.is_some() || old.fingerprints.config == fingerprints.config)
                    && parse_diags.is_empty()
            })
            .map(|old| reuse::plan(old, &hir, &fingerprints, &reuse_signatures, &reuse_bodies, same_bind))
            .unwrap_or_default();
        let mut check = match reusable {
            Some(old) if reuse.skip_module => old.check.clone(),
            Some(old) if !reuse.ranges.is_empty() => {
                match &reuse.def_remap {
                    Some(remap) => match try_check_module_incremental_rekeyed(
                        &hir, old.check, &reuse.ranges, remap,
                    ) {
                        Some(result) => result,
                        None => {
                            reuse = reuse::Reuse::default();
                            check_module_for_target(&hir, target.pointer_width())
                        }
                    },
                    None => check_module_incremental(&hir, old.check, &reuse.ranges),
                }
            }
            _ => check_module_for_target(&hir, target.pointer_width()),
        };
        if reuse.skip_module {
            self.total_cache_hits += 1;
        } else {
            self.total_checks_run += 1;
        }
        let mut verified = None;
        let mut mir_reused_functions = 0;
        let mut gpu_functions = BTreeSet::new();
        if parse_diags.is_empty() && !hir.diagnostics.has_errors() && !check.diagnostics.has_errors() {
            let mir_reuse = reusable
                .filter(|_| !reuse.ids.is_empty())
                .and_then(|old| old.verified.map(|previous| slime_lower::MirReuse {
                    previous,
                    previous_hir: old.hir,
                    previous_text: old.text,
                    text: &text,
                    definitions: &reuse.ids,
                }));
            let result = slime_lower::lower_to_mir_reusing(
                &path, &hir, &check, slime_lower::BuildProfile::Dev, mir_reuse.as_ref(),
            ).and_then(|(mut module, reused)| {
                slime_lower::verify_mir_reusing(&mut module, &reused)?;
                mir_reused_functions = reused.len();
                Ok(module)
            });
            if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some()) {
                // Successful GPU lowering enumerates all transitive helpers.
                // Reuse its clean verdict only when the checker reused each
                // of these bodies and no interface or layout changed.
                if let Some(old) = reusable.filter(|old| {
                    reuse_signatures.is_empty()
                        && reuse.def_remap.is_none()
                        && !old.gpu_functions.is_empty()
                        && old.gpu_functions.is_subset(&reuse.keys)
                }) {
                    gpu_functions.clone_from(old.gpu_functions);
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
                        Err(errors) => check.diagnostics.extend(errors),
                    }
                }
            }
            match result {
                Ok(module) if !check.diagnostics.has_errors() => verified = Some(module),
                Ok(_) => {}
                Err(errors) => check.diagnostics.extend(errors),
            }
        }
        let changed: BTreeSet<_> = signatures.union(&bodies).cloned().collect();
        let mut affected = BTreeSet::new();
        if let Some(old) = prev {
            affected.extend(old.index.affected_tests_for(&changed));
        }
        // A target switch can require a fresh checker and MIR while leaving
        // navigation byte-for-byte identical. The index depends on source
        // spans, bindings and checked expression types, not pointer width
        // directly. Retain it only after those inputs agree exactly.
        let index_reused = prev.is_some_and(|old| {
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
        let already_covered = reuse.skip_module
            || !signatures.is_empty()
            || (same_bind
                && reuse.keys.len() + bodies.len() >= hir.fns.len() + hir.tests.len());
        if reuse.def_remap.is_none() && !already_covered {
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
            prior.as_ref().map(|old| old.index.rev_deps.clone())
        } else {
            None
        };
        let previous_index = match prior.as_mut() {
            Some(_) if recovering_from_invalid => None,
            Some(old) => Some((std::mem::take(&mut old.index), &old.hir, old.text.as_str())),
            None => None,
        };
        let identity_bindings = same_bind && !recovering_from_invalid && reuse.def_remap.is_none();
        let nav_ids = (already_covered && !reuse.ids.is_empty()).then_some(&reuse.ids);
        let (index, navigation_reused_functions) = match previous_index {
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
        let revision = prev.map_or(1, |old| old.revision + 1);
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
            Some(Box::new(RecoverySnapshot {
                text: old.text,
                target: old.target,
                gpu_functions: old.gpu_functions,
                fingerprints: saved_fp,
                hir: old.hir,
                check: old.check,
                verified: old.verified.expect("checked verified MIR"),
                rev_deps: saved_rev_deps.unwrap_or_default(),
            }))
        } else {
            None
        };
        self.files.insert(fid, FileEntry {
            path, text, revision, gpu_functions, target, verified, fingerprints, syntax, parse_diags,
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
        out
    }

    /// Renders diagnostics for `file` as human-readable terminal text.
    pub fn diagnostics_human(&self, file: FileId) -> String {
        let diags = self.diagnostics(file);
        if diags.is_empty() {
            return String::new();
        }
        render_diagnostics_human(
            &diags,
            self.source_map(),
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
        render_diagnostics_json(&diags, self.source_map())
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
        format_source(&entry.text).ok()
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
