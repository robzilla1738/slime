//! Checked Rust-to-Slime module translator, obligation annotator, and differential verifier.

mod block_imports;
pub mod comments;
mod emit;
pub mod emit_expr;
mod emit_item;
mod forward;
mod generated;
mod parent_imports;
mod glob_cycles;
mod glob_modules;
mod layout;
mod wrapping_constants;
pub mod index;
pub mod json;
pub mod keywords;
pub mod lifetimes;
pub mod macros;
pub mod safety;
pub mod types;
pub mod verify;

use crate::emit::{Emitter, FnRecord};
use crate::index::CrateIndex;
use crate::keywords::{sanitize_pkg_name, MigrateDiag};
use crate::macros::MacroTable;
use crate::safety::SafetyObligation;
use crate::verify::{check_with_slime, SlimeCheckOutcome};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Errors returned by `slime-migrate` when reading, checking, parsing, or writing crates.
#[derive(Debug)]
pub enum MigrateError {
    /// Filesystem I/O failure.
    Io(std::io::Error),
    /// Rust syntax parsing failure reported by `syn`.
    Parse {
        /// Source file path or label.
        file: String,
        /// Exact parser diagnostic.
        message: String,
    },
    /// Optional `cargo check` preflight failed on the source crate.
    RustCheckFailed(String),
    /// Missing manifest or invalid CLI input.
    InvalidInput(String),
}

impl fmt::Display for MigrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse { file, message } => write!(f, "failed to parse {file}: {message}"),
            Self::RustCheckFailed(msg) => write!(f, "rust check failed: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
        }
    }
}

impl std::error::Error for MigrateError {}

impl From<std::io::Error> for MigrateError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Configuration controlling a single-file or crate migration run.
#[derive(Clone, Debug)]
pub struct MigrateOptions {
    /// Run `cargo check --offline` before translating a crate directory.
    pub check_rust: bool,
    /// Include `tests/*.rs` and `#[cfg(test)]` items in the translated package.
    pub translate_tests: bool,
    /// Expand crate-local `macro_rules!` definitions prior to Slime emission.
    pub expand_macros: bool,
    /// Emit `slime.toml` for crate migrations.
    pub emit_slime_toml: bool,
    /// Override package name (defaults to `Cargo.toml` `[package].name`).
    pub package_name: Option<String>,
    /// Optional path to a `slime` binary used to check/test translated output.
    pub verify_with_slime: Option<PathBuf>,
    /// When `verify_with_slime` is set, also run `slime test` on the package.
    pub run_slime_tests: bool,
}

impl Default for MigrateOptions {
    fn default() -> Self {
        Self {
            check_rust: false,
            translate_tests: true,
            expand_macros: true,
            emit_slime_toml: true,
            package_name: None,
            verify_with_slime: None,
            run_slime_tests: true,
        }
    }
}

/// Translation result for one Rust source file.
#[derive(Clone, Debug)]
pub struct TranslatedModule {
    /// Relative source path (e.g. `src/lib.rs`).
    pub source_path: String,
    /// Emitted Slime source text.
    pub slime_source: String,
    /// Number of comments discovered in the original Rust source.
    pub comments_total: usize,
    /// Number of comments emitted into `slime_source`.
    pub comments_emitted: usize,
    /// Count of declarative `macro_rules!` invocations expanded.
    pub macros_expanded: usize,
    /// True if any `unsafe`, `extern "C"`, or raw pointer obligation exists.
    pub uses_trusted: bool,
    /// Per-function translation records.
    pub functions: Vec<FnRecord>,
    /// Structured manual-review diagnostics.
    pub diagnostics: Vec<MigrateDiag>,
    /// Extracted `trusted` safety obligations.
    pub obligations: Vec<SafetyObligation>,
}

impl TranslatedModule {
    /// Number of functions translated with zero `M_*` review diagnostics.
    pub fn clean_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| f.clean).count()
    }

    /// Number of test functions found.
    pub fn test_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| f.is_test).count()
    }

    /// Number of non-test production functions translated cleanly.
    pub fn clean_prod_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| !f.is_test && f.clean).count()
    }

    /// Number of non-test production functions total.
    pub fn prod_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| !f.is_test).count()
    }
}

/// Aggregate migration report for an entire Cargo crate.
#[derive(Clone, Debug)]
pub struct CrateReport {
    /// Crate package name from `Cargo.toml` (or directory name).
    pub name: String,
    /// Crate version from `Cargo.toml`.
    pub version: String,
    /// Crate license string from `Cargo.toml`.
    pub license: String,
    /// Source files translated.
    pub files_total: usize,
    /// Source files that failed `syn::parse_file`.
    pub parse_errors: usize,
    /// Source lines in Rust input files.
    pub rust_loc: usize,
    /// Source lines in emitted Slime output files.
    pub slime_loc: usize,
    /// Total production functions discovered.
    pub prod_fns_total: usize,
    /// Production functions translated with zero `M_*` diagnostics.
    pub prod_fns_clean: usize,
    /// Total test functions discovered.
    pub test_fns_total: usize,
    /// Test functions translated with zero `M_*` diagnostics.
    pub test_fns_clean: usize,
    /// Total `macro_rules!` invocations expanded.
    pub macros_expanded: usize,
    /// Total comments preserved / total comments found.
    pub comments_emitted: usize,
    /// Total comments found in source files.
    pub comments_total: usize,
    /// True if any module requires `trusted = true` in `slime.toml`.
    pub uses_trusted: bool,
    /// Total `@slime-obligation(...)` entries emitted.
    pub obligations_count: usize,
    /// Production functions whose ONLY diagnostic(s) are trust-boundary annotations (reported separately, never folded into `prod_fns_clean`).
    pub trusted_only_dirty_prod: usize,
    /// Histogram of `M_*` diagnostic codes across the crate (total occurrences).
    pub diag_counts: BTreeMap<String, usize>,
    /// Unique production functions dirtied by each `M_*` diagnostic code.
    pub dirty_prod_by_diag: BTreeMap<String, usize>,
    /// Optional `slime check` / `slime test` outcome.
    pub slime_check: Option<SlimeCheckOutcome>,
    /// True when `cargo check --offline` was requested and passed.
    pub rust_check_ok: Option<bool>,
}

impl CrateReport {
    /// Percentage of production functions translated cleanly without manual-review flags.
    /// Returns `0.0` when `parse_errors > 0` and no functions were parsed.
    pub fn clean_prod_pct(&self) -> f64 {
        if self.prod_fns_total == 0 {
            if self.parse_errors > 0 {
                0.0
            } else {
                100.0
            }
        } else {
            (self.prod_fns_clean as f64 / self.prod_fns_total as f64) * 100.0
        }
    }

    /// Serializes the report as stable, indented JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let mut first = true;
        macro_rules! field {
            ($k:expr, $v:expr) => {
                json::write_sep(&mut out, &mut first);
                json::write_key(&mut out, 2, $k);
                out.push_str(&$v);
            };
        }
        field!("name", json::quote(&self.name));
        field!("version", json::quote(&self.version));
        field!("license", json::quote(&self.license));
        field!("files_total", self.files_total.to_string());
        field!("parse_errors", self.parse_errors.to_string());
        field!("rust_loc", self.rust_loc.to_string());
        field!("slime_loc", self.slime_loc.to_string());
        field!("prod_fns_total", self.prod_fns_total.to_string());
        field!("prod_fns_clean", self.prod_fns_clean.to_string());
        field!("trusted_only_dirty_prod", self.trusted_only_dirty_prod.to_string());
        field!("clean_prod_pct", format!("{:.2}", self.clean_prod_pct()));
        field!("test_fns_total", self.test_fns_total.to_string());
        field!("test_fns_clean", self.test_fns_clean.to_string());
        field!("macros_expanded", self.macros_expanded.to_string());
        field!("comments_emitted", self.comments_emitted.to_string());
        field!("comments_total", self.comments_total.to_string());
        field!("uses_trusted", self.uses_trusted.to_string());
        field!("obligations_count", self.obligations_count.to_string());
        field!(
            "rust_check_ok",
            match self.rust_check_ok {
                Some(b) => b.to_string(),
                None => "null".to_owned(),
            }
        );

        json::write_sep(&mut out, &mut first);
        json::write_key(&mut out, 2, "diag_counts");
        write_usize_map(&mut out, &self.diag_counts);

        json::write_sep(&mut out, &mut first);
        json::write_key(&mut out, 2, "dirty_prod_by_diag");
        write_usize_map(&mut out, &self.dirty_prod_by_diag);

        if let Some(sc) = &self.slime_check {
            json::write_sep(&mut out, &mut first);
            json::write_key(&mut out, 2, "slime_check");
            out.push_str(&format!(
                "{{ \"check_ok\": {}, \"diag_count\": {}, \"check_ms\": {:.2}, \"tests_passed\": {}, \"tests_failed\": {}, \"test_ms\": {:.2}, \"verify_ok\": {}, \"summary\": {} }}",
                sc.check_ok,
                sc.diag_count,
                sc.check_ms,
                sc.tests_passed,
                sc.tests_failed,
                sc.test_ms,
                sc.verify_ok,
                json::quote(&sc.summary)
            ));
        }

        out.push_str("\n}\n");
        out
    }

    /// Formats a concise one-line human summary.
    pub fn to_human(&self) -> String {
        let check_part = match &self.slime_check {
            Some(sc) if sc.check_ok => format!("slime_check=OK tests={}/{}", sc.tests_passed, sc.tests_passed + sc.tests_failed),
            Some(sc) => format!("slime_check=FAIL({})", sc.diag_count),
            None => "slime_check=skipped".to_owned(),
        };
        format!(
            "{}@{}: {} files, prod_clean={}/{} ({:.1}%), tests={}/{}, macros={}, comments={}/{}, obligations={}, {}",
            self.name,
            self.version,
            self.files_total,
            self.prod_fns_clean,
            self.prod_fns_total,
            self.clean_prod_pct(),
            self.test_fns_clean,
            self.test_fns_total,
            self.macros_expanded,
            self.comments_emitted,
            self.comments_total,
            self.obligations_count,
            check_part
        )
    }
}

/// Translates a single Rust source string into readable Slime with preserved comments and names.
pub fn translate_source(
    source: &str,
    source_path: &str,
    opts: &MigrateOptions,
) -> Result<TranslatedModule, MigrateError> {
    let mut macros = MacroTable::default();
    translate_source_with_context(
        source,
        source_path,
        opts,
        &mut macros,
        "",
        &BTreeMap::new(),
        &BTreeSet::new(),
        &[],
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn translate_source_with_context(
    source: &str,
    source_path: &str,
    opts: &MigrateOptions,
    macros: &mut MacroTable,
    module_path: &str,
    crate_use_rewrites: &BTreeMap<String, String>,
    skip_root_items: &BTreeSet<usize>,
    extra_root_reexports: &[String],
    in_test_file: bool,
) -> Result<TranslatedModule, MigrateError> {
    let mut file = syn::parse_file(source).map_err(|e| MigrateError::Parse {
        file: source_path.to_owned(),
        message: e.to_string(),
    })?;

    let macros_expanded = if opts.expand_macros {
        let scoped = macros.for_file(&file);
        scoped.expand_file_items(&mut file)
    } else {
        0
    };

    if source.contains("size_of") || macros_expanded > 0 { layout::fold(&mut file.items); }
    if source.contains("wrapping_pow") || macros_expanded > 0 { wrapping_constants::fold(&mut file.items); }
    let mut symbols = block_imports::Symbols::default();
    symbols.collect("crate", "src/lib.rs", &file);
    symbols.lower("src/lib.rs", source, &mut file);
    emit_parsed_file(
        source,
        source_path,
        &file,
        macros_expanded,
        None,
        module_path,
        crate_use_rewrites,
        skip_root_items,
        extra_root_reexports,
        &[],
        &[],
        false,
        &[],
        &BTreeSet::new(),
        &BTreeSet::new(),
        &[],
        None,
        false,
        &BTreeSet::new(),
        &BTreeSet::new(),
        in_test_file,
    )
}

fn dedup_shared_slime(source: &str) -> String {
    let mut seen_uses = BTreeSet::new();
    let mut seen_helpers = BTreeSet::new();
    let mut out = String::with_capacity(source.len());
    let lines: Vec<&str> = source.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        let is_top_use =
            line == trimmed && (trimmed.starts_with("use ") || trimmed.starts_with("pub use "));
        if is_top_use && !seen_uses.insert(trimmed.to_owned()) {
            i += 1;
            continue;
        }
        let is_helper_header = line == trimmed
            && (trimmed.starts_with("trait RustIntoText")
                || trimmed.starts_with("pub trait RustIntoText")
                || trimmed.starts_with("impl RustIntoText ")
                || trimmed.starts_with("trait RustAsText")
                || trimmed.starts_with("pub trait RustAsText")
                || trimmed.starts_with("impl RustAsText ")
                || trimmed.starts_with("fn __migrate_utf8")
                || trimmed.starts_with("fn __dbg_")
                || trimmed.starts_with("fn __migrate_trunc"));
        if is_helper_header && trimmed.contains('{') {
            let mut block = String::new();
            let mut depth = 0i32;
            while i < lines.len() {
                let l = lines[i];
                block.push_str(l);
                block.push('\n');
                for ch in l.chars() {
                    if ch == '{' {
                        depth += 1;
                    } else if ch == '}' {
                        depth -= 1;
                    }
                }
                i += 1;
                if depth <= 0 {
                    break;
                }
            }
            if seen_helpers.insert(block.clone()) {
                out.push_str(&block);
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
        i += 1;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn emit_parsed_file(
    source: &str,
    source_path: &str,
    file: &syn::File,
    macros_expanded: usize,
    shared_index: Option<&CrateIndex>,
    module_path: &str,
    crate_use_rewrites: &BTreeMap<String, String>,
    skip_root_items: &BTreeSet<usize>,
    extra_root_reexports: &[String],
    extra_root_priv_reexports: &[String],
    extra_root_mods: &[(bool, String)],
    extra_root_mod_pub: bool,
    extra_sibling_mods: &[(bool, String)],
    extra_pub_mods: &BTreeSet<String>,
    promote_for_child: &BTreeSet<String>,
    extra_header_uses: &[String],
    super_glob_lines: Option<&[String]>,
    is_root_file: bool,
    known_modules: &BTreeSet<String>,
    dep_names: &BTreeSet<String>,
    in_test_file: bool,
) -> Result<TranslatedModule, MigrateError> {
    let mut emitter = Emitter::new(source, in_test_file);
    emitter.macros_expanded = macros_expanded;
    emitter.index = match shared_index {
        Some(idx) => idx.clone(),
        None => CrateIndex::from_file(file),
    };
    emitter.module_path = module_path.to_owned();
    emitter.crate_use_rewrites = crate_use_rewrites.clone();
    emitter.skip_root_items = skip_root_items.clone();
    emitter.extra_root_mod_pub = extra_root_mod_pub;
    emitter.extra_sibling_mods = extra_sibling_mods.to_vec();
    emitter.extra_pub_mods = extra_pub_mods.clone();
    emitter.promote_for_child = promote_for_child.clone();
    emitter.file_local_names = collect_file_local_names(&file.items);
    let mut implicit_deps =
        collect_implicit_dep_mods(file, dep_names, &emitter.file_local_names);
    let mut extra_header_uses_owned = extra_header_uses.to_vec();
    if let Some(lines) = super_glob_lines {
        let mut uncovered_by_dep: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        collect_dep_paths_in_file(file, dep_names, lines, &mut uncovered_by_dep);
        let submod_dep_roots: BTreeSet<&str> = lines
            .iter()
            .filter_map(|l| {
                let first = l.split(['.', ' ']).next()?;
                let rest = l.strip_prefix(first)?.strip_prefix('.')?;
                (rest.contains('.') && !rest.starts_with('{')).then_some(first)
            })
            .collect();
        implicit_deps.retain(|d| {
            let Some(uncovered) = uncovered_by_dep.get(d) else {
                return false;
            };
            if submod_dep_roots.contains(d.as_str()) {
                for p in uncovered {
                    let u = format!("use {p}");
                    if !extra_header_uses_owned.contains(&u) {
                        extra_header_uses_owned.push(u);
                    }
                }
                return false;
            }
            true
        });
    }
    emitter.extra_header_uses = extra_header_uses_owned;
    emitter.super_glob_lines = super_glob_lines.map(<[String]>::to_vec);
    emitter.is_root_file = is_root_file;
    emitter.known_modules = known_modules.clone();
    emitter.dep_names = dep_names.clone();
    emitter.implicit_dep_mods = implicit_deps;
    if !extra_root_reexports.is_empty()
        || !extra_root_priv_reexports.is_empty()
        || !extra_root_mods.is_empty()
    {
        emitter.extra_root_mod = true;
        emitter.extra_root_mod_path = if module_path.contains("::") {
            format!("crate.{}._crate_root", module_path.split_once("::").map_or("", |(_, r)| r).replace("::", "."))
        } else {
            "crate._crate_root".to_owned()
        };
        emitter.extra_root_reexports = extra_root_reexports.to_vec();
        emitter.extra_root_priv_reexports = extra_root_priv_reexports.to_vec();
        emitter.extra_root_mods = extra_root_mods.to_vec();
    }
    emitter.emit_file(file);

    let comments_total = emitter.comments.total();
    let comments_emitted = emitter.comments.emitted();

    Ok(TranslatedModule {
        source_path: source_path.to_owned(),
        slime_source: emitter.out,
        comments_total,
        comments_emitted,
        macros_expanded,
        uses_trusted: emitter.uses_trusted,
        functions: emitter.fn_records,
        diagnostics: emitter.diagnostics,
        obligations: emitter.obligations,
    })
}

/// Translates an entire Cargo crate directory into a Slime package under `out_dir`.
pub fn translate_crate(
    crate_dir: &Path,
    out_dir: &Path,
    opts: &MigrateOptions,
) -> Result<CrateReport, MigrateError> {
    let mut visited = BTreeSet::new();
    translate_crate_inner(crate_dir, out_dir, opts, &mut visited, None, &mut TranslationState::default(), 0)
}

#[derive(Default)]
struct TranslationState {
    translated_deps: BTreeMap<PathBuf, String>,
    outputs: generated::Outputs,
}

fn translate_crate_inner(
    crate_dir: &Path,
    out_dir: &Path,
    opts: &MigrateOptions,
    visited: &mut BTreeSet<PathBuf>,
    deps_root: Option<&Path>,
    state: &mut TranslationState,
    depth: usize,
) -> Result<CrateReport, MigrateError> {
    let manifest_path = crate_dir.join("Cargo.toml");
    if !manifest_path.is_file() {
        return Err(MigrateError::InvalidInput(format!(
            "missing Cargo.toml in {}",
            crate_dir.display()
        )));
    }
    let canon_self = fs::canonicalize(crate_dir).ok();
    if let Some(ref c) = canon_self {
        visited.insert(c.clone());
    }
    let res = translate_crate_with_active(
        crate_dir,
        out_dir,
        opts,
        visited,
        deps_root,
        state,
        depth,
    );
    if let Some(c) = canon_self {
        visited.remove(&c);
    }
    res
}

fn translate_crate_with_active(
    crate_dir: &Path,
    out_dir: &Path,
    opts: &MigrateOptions,
    visited: &mut BTreeSet<PathBuf>,
    deps_root: Option<&Path>,
    state: &mut TranslationState,
    depth: usize,
) -> Result<CrateReport, MigrateError> {
    let manifest_path = crate_dir.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)?;
    let (pkg_name, version, license) = parse_cargo_metadata(&manifest, crate_dir);
    let final_name = opts
        .package_name
        .clone()
        .unwrap_or_else(|| sanitize_pkg_name(&pkg_name));

    let rust_check_ok = if opts.check_rust {
        state.outputs = generated::Outputs::check(&manifest_path)?;
        Some(true)
    } else {
        None
    };

    let generated = state.outputs.for_manifest(&manifest_path).filter(|_| opts.expand_macros);
    let mut rs_files = Vec::new();
    collect_rs_files(&crate_dir.join("src"), &mut rs_files);
    if opts.translate_tests {
        collect_rs_files(&crate_dir.join("tests"), &mut rs_files);
    }
    rs_files.sort();

    // Pass 1: collect `#[macro_export]` macros, crate-wide type/struct index, and parsed ASTs.
    let mut macros = MacroTable::default();
    let mut crate_index = CrateIndex::default();
    let mut known_modules = BTreeSet::new();
    let mut cached_sources: Vec<(String, String, Result<syn::File, String>)> =
        Vec::with_capacity(rs_files.len());
    for path in &rs_files {
        let rel = path
            .strip_prefix(crate_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut src = fs::read_to_string(path)?;
        if let Some(root) = generated {
            src = generated::expand(src, root);
        }
        let parsed = syn::parse_file(&src).map_err(|e| e.to_string());
        if let Ok(ref pf) = parsed {
            if opts.expand_macros {
                macros.collect_exported_from_file(pf);
            }
            let mod_leaf = module_dot_path_for_rel(&rel)
                .rsplit('.')
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if rel.starts_with("src/") {
                crate_index.collect_file_with_mod(pf, mod_leaf.as_deref());
            }
        }
        cached_sources.push((rel, src, parsed));
    }

    relocate_path_mod_files(&mut cached_sources);

    // Pass 1b: expand macros once per parsed AST so `plan_cycle_breaks` and `lib.slime` share exact item indices.
    let mut expanded_files: Vec<(String, String, Option<syn::File>, usize)> =
        Vec::with_capacity(cached_sources.len());
    for (rel, src, parsed) in cached_sources {
        match parsed {
            Ok(mut pf) => {
                let expanded = if opts.expand_macros {
                    macros.for_file(&pf).expand_file_items(&mut pf)
                } else {
                    0
                };
                if src.contains("size_of") || expanded > 0 { layout::fold(&mut pf.items); }
                if src.contains("wrapping_pow") || expanded > 0 { wrapping_constants::fold(&mut pf.items); }
                let mod_dot = module_dot_path_for_rel(&rel);
                let mod_leaf = mod_dot
                    .rsplit('.')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if rel.starts_with("src/") {
                    crate_index.collect_file_with_mod(&pf, mod_leaf.as_deref());
                }
                if !mod_dot.is_empty() {
                    known_modules.insert(mod_dot.clone());
                }
                collect_inline_mod_paths(&pf.items, &mod_dot, &mut known_modules);
                expanded_files.push((rel, src, Some(pf), expanded));
            }
            Err(_) => {
                expanded_files.push((rel, src, None, 0));
            }
        }
    }

    extract_reexported_inline_mods(&mut expanded_files, &mut known_modules);
    let mut symbols = block_imports::Symbols::default();
    for (rel, _, parsed, _) in &expanded_files {
        if let Some(file) = parsed {
            symbols.collect("crate", rel, file);
        }
    }
    crate_index.glob_modules = glob_modules::index(&expanded_files, &known_modules);
    let (mod_exports, mod_non_trait, mod_all_non_trait) =
        collect_mod_exported_names(&expanded_files, &known_modules);
    crate_index.mod_exported_names = mod_exports;
    crate_index.mod_export_is_non_trait = mod_non_trait;
    crate_index.mod_all_item_is_non_trait = mod_all_non_trait;
    // Keep dependency signatures out of cycle planning, but resolve imported
    // variants before the planner examines module dependencies.
    let mut emit_index = crate_index.clone();
    if opts.emit_slime_toml && depth < 3 {
        let mut dep_seen = visited.clone();
        collect_local_dep_indices(&manifest, crate_dir, &mut emit_index, depth, &mut dep_seen, &mut symbols);
    }
    for (rel, source, parsed, _) in &mut expanded_files {
        if let Some(file) = parsed {
            symbols.lower(rel, source, file);
        }
    }

    // Break `crate -> submod -> crate`, `mod.rs -> child -> mod`, and sibling/external cycles
    // via direct re-export forwarding and extracted `_crate_root` / `_<mod>_shared` modules.
    // Keep submodule `_crate_root` rewrites scoped to descendants so external callers never
    // trigger `E0210: cannot import through private module`.
    let cycle_plan = plan_cycle_breaks(&expanded_files, &crate_index, &final_name, &known_modules);
    let mut submod_plans = plan_submod_cycle_breaks(&expanded_files, &crate_index, &final_name, &known_modules);
    if cycle_plan.extracted_module.is_some() {
        known_modules.insert("_crate_root".to_owned());
    }
    for (_, m) in &cycle_plan.extracted_mod_names {
        known_modules.insert(format!("_crate_root.{m}"));
    }
    for (_, prefix_dot, sp) in &submod_plans {
        if sp.extracted_module.is_some() {
            known_modules.insert(format!("{prefix_dot}._crate_root"));
        }
        for (_, m) in &sp.extracted_mod_names {
            known_modules.insert(format!("{prefix_dot}._crate_root.{m}"));
        }
    }
    let mut sibling_res = plan_sibling_cycle_breaks(
        &expanded_files,
        &crate_index,
        &final_name,
        &cycle_plan,
        &mut submod_plans,
        &mut known_modules,
    );
    let mut submod_by_rel: BTreeMap<String, (&str, &CyclePlan)> = BTreeMap::new();
    for (mod_rel, prefix_dot, sp) in &submod_plans {
        submod_by_rel.insert(mod_rel.clone(), (prefix_dot.as_str(), sp));
    }
    let mut glob_imports = BTreeMap::new();
    for (rel, _, parsed, _) in &expanded_files {
        let Some(file) = parsed else { continue };
        if let Some(lines) = compute_super_glob_lines(rel, file, &expanded_files, &submod_by_rel, &known_modules) {
            glob_imports.insert(rel.clone(), lines);
        }
    }
    propagate_empty_parent_globs(&expanded_files, &mut glob_imports);
    let private_mod_dots = collect_private_mod_dots(&expanded_files);
    promote_descendant_mod_imports(&expanded_files, &glob_imports, &mut sibling_res);
    let recursive = glob_cycles::plan(&expanded_files, &mut glob_imports, &mut sibling_res, &mut known_modules);
    plan_facade_cycle_breaks(
        &expanded_files,
        &cycle_plan,
        &submod_plans,
        &mut sibling_res,
        &recursive,
        &mut glob_imports,
        &known_modules,
    );
    let mut shared_sources = BTreeMap::<PathBuf, String>::new();
    let dep_names: BTreeSet<String> = if opts.emit_slime_toml && depth < 3 {
        parse_local_path_deps(&manifest, crate_dir)
            .into_iter()
            .filter_map(|(dep_name, dep_dir)| {
                let canon = fs::canonicalize(&dep_dir).ok()?;
                if visited.contains(&canon) || !dep_dir.join("Cargo.toml").is_file() {
                    return None;
                }
                Some(sanitize_pkg_name(&dep_name))
            })
            .collect()
    } else {
        BTreeSet::new()
    };

    fs::create_dir_all(out_dir)?;
    let mut report = CrateReport {
        name: pkg_name,
        version,
        license,
        files_total: expanded_files.len(),
        parse_errors: 0,
        rust_loc: 0,
        slime_loc: 0,
        prod_fns_total: 0,
        prod_fns_clean: 0,
        test_fns_total: 0,
        test_fns_clean: 0,
        macros_expanded: 0,
        comments_emitted: 0,
        comments_total: 0,
        uses_trusted: false,
        obligations_count: 0,
        trusted_only_dirty_prod: 0,
        diag_counts: BTreeMap::new(),
        dirty_prod_by_diag: BTreeMap::new(),
        slime_check: None,
        rust_check_ok,
    };

    for (rel, src, parsed, macros_expanded) in &expanded_files {
        report.rust_loc += src.lines().count();
        let Some(pf) = parsed.as_ref() else {
            report.parse_errors += 1;
            continue;
        };
        let is_test_file = rel.starts_with("tests/");
        let is_lib_rs = rel == "src/lib.rs";
        let is_root_file = is_lib_rs || rel == "src/main.rs";
        let mod_path = module_path_for_rel(&final_name, rel);
        let active_plan: Option<(&str, &CyclePlan)> = if is_lib_rs {
            Some(("", &cycle_plan))
        } else {
            submod_by_rel.get(rel).copied()
        };
        let skip_set_owned: BTreeSet<usize> = {
            let mut s = active_plan
                .map_or_else(BTreeSet::new, |(_, p)| p.skip_lib_items.clone());
            if let Some(extra) = sibling_res.extra_skip_items.get(rel) {
                s.extend(extra.iter().copied());
            }
            s
        };
        let mut file_rewrites = cycle_plan.rewrites.clone();
        for (mod_rel, _prefix_dot, sp) in &submod_plans {
            let Some(dir) = mod_root_dir_of_rel(mod_rel, &expanded_files) else {
                continue;
            };
            let dir_pfx = format!("{dir}/");
            if rel != mod_rel && rel.starts_with(&dir_pfx) {
                for (k, v) in &sp.rewrites {
                    file_rewrites.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(rw) = sibling_res.rewrites_by_rel.get(rel) {
            for (k, v) in rw {
                file_rewrites.insert(k.clone(), v.clone());
            }
        }
        let extra_reexports = active_plan.map_or(&[][..], |(_, p)| p.extracted_names.as_slice());
        let extra_priv_reexports = active_plan.map_or(&[][..], |(_, p)| p.extracted_priv_names.as_slice());
        let extra_mods = active_plan.map_or(&[][..], |(_, p)| p.extracted_mod_names.as_slice());
        let extra_root_mod_pub = active_plan.is_some_and(|(_, p)| p.extra_root_mod_pub);
        let extra_sibling_mods = sibling_res
            .extra_sibling_mods
            .get(rel)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let empty_pub_mods = BTreeSet::new();
        let extra_pub_mods = sibling_res
            .extra_pub_mods
            .get(rel)
            .unwrap_or(&empty_pub_mods);
        let extra_header_uses = sibling_res
            .extra_header_uses
            .get(rel)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let file_index_owned;
        let file_index = if is_test_file {
            let mut idx = emit_index.clone();
            idx.collect_file_with_mod(pf, None);
            file_index_owned = idx;
            &file_index_owned
        } else {
            &emit_index
        };
        let promote_for_child = if !is_test_file && private_mod_dots.contains(&module_dot_path_for_rel(rel)) {
            collect_inline_child_super_uses(pf)
        } else {
            BTreeSet::new()
        };
        let Ok(module) = emit_parsed_file(
            src,
            rel,
            pf,
            *macros_expanded,
            Some(file_index),
            &mod_path,
            &file_rewrites,
            &skip_set_owned,
            extra_reexports,
            extra_priv_reexports,
            extra_mods,
            extra_root_mod_pub,
            extra_sibling_mods,
            extra_pub_mods,
            &promote_for_child,
            extra_header_uses,
            glob_imports.get(rel).map(Vec::as_slice),
            is_root_file,
            &known_modules,
            &dep_names,
            is_test_file,
        ) else {
            report.parse_errors += 1;
            continue;
        };
        report.slime_loc += module.slime_source.lines().count();
        report.macros_expanded += module.macros_expanded;
        report.comments_emitted += module.comments_emitted;
        report.comments_total += module.comments_total;
        report.uses_trusted |= module.uses_trusted;
        report.obligations_count += module.obligations.len();
        record_module_fns(&mut report, &module.functions);
        for d in &module.diagnostics {
            *report.diag_counts.entry(d.code.clone()).or_insert(0) += 1;
        }
        let out_rel = rel.strip_suffix(".rs").unwrap_or(rel);
        let segs: Vec<&str> = out_rel.split('/').collect();
        let last_idx = segs.len().saturating_sub(1);
        let escaped_rel: Vec<String> = segs
            .into_iter()
            .enumerate()
            .map(|(idx, seg)| {
                if idx == 0 || (idx == last_idx && seg == "mod") {
                    seg.to_owned()
                } else {
                    crate::keywords::escape_ident(seg)
                }
            })
            .collect();
        let out_path = out_dir.join(format!("{}.slime", escaped_rel.join("/")));
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(member) = recursive.get(rel) {
            let shared = out_path.with_file_name(format!("{}.slime", member.shared));
            let body = shared_sources.entry(shared).or_default();
            body.push_str(&module.slime_source);
            body.push('\n');
            let exports = member.exports.join(", ");
            fs::write(&out_path, format!("pub use super.{}.{{{exports}}}\n", member.shared))?;
            report.slime_loc += 1;
        } else {
            fs::write(&out_path, &module.slime_source)?;
        }
    }
    for (path, source) in shared_sources {
        fs::write(path, dedup_shared_slime(&source))?;
    }

    if let Some(root_mod) = cycle_plan.extracted_module {
        let root_path = out_dir.join("src/_crate_root.slime");
        fs::write(&root_path, &root_mod.slime_source)?;
        report.slime_loc += root_mod.slime_source.lines().count();
        report.comments_emitted =
            (report.comments_emitted + root_mod.comments_emitted).min(report.comments_total);
        report.uses_trusted |= root_mod.uses_trusted;
        report.obligations_count += root_mod.obligations.len();
        record_module_fns(&mut report, &root_mod.functions);
        for d in &root_mod.diagnostics {
            *report.diag_counts.entry(d.code.clone()).or_insert(0) += 1;
        }
    }
    for (mod_rel, _prefix_dot, sp) in submod_plans {
        if let Some(root_mod) = sp.extracted_module {
            let parent_rel = mod_rel
                .strip_suffix("/mod.rs")
                .or_else(|| mod_rel.strip_suffix(".rs"))
                .unwrap_or("src");
            let segs: Vec<&str> = parent_rel.split('/').collect();
            let escaped_parent: Vec<String> = segs
                .into_iter()
                .enumerate()
                .map(|(i, s)| if i == 0 { s.to_owned() } else { crate::keywords::escape_ident(s) })
                .collect();
            let root_path = out_dir.join(format!("{}/_crate_root.slime", escaped_parent.join("/")));
            if let Some(parent) = root_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&root_path, &root_mod.slime_source)?;
            report.slime_loc += root_mod.slime_source.lines().count();
            report.comments_emitted =
                (report.comments_emitted + root_mod.comments_emitted).min(report.comments_total);
            report.uses_trusted |= root_mod.uses_trusted;
            report.obligations_count += root_mod.obligations.len();
            record_module_fns(&mut report, &root_mod.functions);
            for d in &root_mod.diagnostics {
                *report.diag_counts.entry(d.code.clone()).or_insert(0) += 1;
            }
        }
    }
    for (shared_rel, root_mod) in sibling_res.extracted_files {
        let out_path = out_dir.join(&shared_rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&out_path, &root_mod.slime_source)?;
        report.slime_loc += root_mod.slime_source.lines().count();
        report.comments_emitted =
            (report.comments_emitted + root_mod.comments_emitted).min(report.comments_total);
        report.uses_trusted |= root_mod.uses_trusted;
        report.obligations_count += root_mod.obligations.len();
        record_module_fns(&mut report, &root_mod.functions);
        for d in &root_mod.diagnostics {
            *report.diag_counts.entry(d.code.clone()).or_insert(0) += 1;
        }
    }

    // Recursively translate local Cargo `[dependencies]` path crates into one shared
    // `<root>/deps/` directory (bounded depth, cycle-safe) so diamond dependencies share
    // a single canonical path instead of triggering `E0204`.
    let mut slime_deps: Vec<(String, String)> = Vec::new();
    let mut seen_dep_pkgs = BTreeSet::new();
    if opts.emit_slime_toml && depth < 3 {
        let own_deps_root = out_dir.join("deps");
        let eff_deps_root = deps_root.unwrap_or(&own_deps_root);
        let rel_prefix = if depth == 0 { "deps" } else { ".." };
        let local_deps = parse_local_path_deps(&manifest, crate_dir);
        for (dep_name, dep_dir) in local_deps {
            let Ok(canon) = fs::canonicalize(&dep_dir) else {
                continue;
            };
            if visited.contains(&canon) {
                continue;
            }
            if let Some(existing_pkg) = state.translated_deps.get(&canon) {
                if seen_dep_pkgs.insert(existing_pkg.clone()) {
                    slime_deps.push((existing_pkg.clone(), format!("{rel_prefix}/{existing_pkg}")));
                }
                continue;
            }
            let dep_pkg = sanitize_pkg_name(&dep_name);
            let dep_out = eff_deps_root.join(&dep_pkg);
            let dep_opts = MigrateOptions {
                check_rust: false,
                translate_tests: false,
                expand_macros: opts.expand_macros,
                emit_slime_toml: true,
                package_name: Some(dep_pkg.clone()),
                verify_with_slime: None,
                run_slime_tests: false,
            };
            if translate_crate_inner(
                &dep_dir,
                &dep_out,
                &dep_opts,
                visited,
                Some(eff_deps_root),
                state,
                depth + 1,
            )
            .is_ok()
            {
                state.translated_deps.insert(canon, dep_pkg.clone());
                if seen_dep_pkgs.insert(dep_pkg.clone()) {
                    slime_deps.push((dep_pkg.clone(), format!("{rel_prefix}/{dep_pkg}")));
                }
            }
        }
    }

    if opts.emit_slime_toml {
        let target_section = if out_dir.join("src/lib.slime").is_file() {
            "[lib]\npath = \"src/lib.slime\"\n"
        } else if out_dir.join("src/main.slime").is_file() {
            "[[bin]]\nname = \"main\"\npath = \"src/main.slime\"\n"
        } else {
            "[lib]\npath = \"src/lib.slime\"\n"
        };
        let trusted_line = if report.uses_trusted {
            "trusted = true\n"
        } else {
            ""
        };
        let deps_section = if slime_deps.is_empty() {
            String::new()
        } else {
            let mut s = String::from("\n[dependencies]\n");
            for (k, v) in &slime_deps {
                s.push_str(&format!("{k} = {{ path = \"{v}\" }}\n"));
            }
            s
        };
        let toml = format!(
            "[package]\nname = \"{final_name}\"\nversion = \"{}\"\nedition = \"0.5\"\n{trusted_line}\n{target_section}{deps_section}",
            report.version
        );
        fs::write(out_dir.join("slime.toml"), toml)?;
    }

    if let Some(slime_bin) = &opts.verify_with_slime {
        let sc = check_with_slime(slime_bin, out_dir, opts.run_slime_tests, report.uses_trusted);
        report.slime_check = Some(sc);
    }

    fs::write(out_dir.join("migration_report.json"), report.to_json())?;
    Ok(report)
}

struct CyclePlan {
    rewrites: BTreeMap<String, String>,
    skip_lib_items: BTreeSet<usize>,
    extracted_names: Vec<String>,
    extracted_priv_names: Vec<String>,
    extracted_mod_names: Vec<(bool, String)>,
    extra_root_mod_pub: bool,
    extracted_module: Option<ExtractedRoot>,
}

struct SiblingCycleResult {
    extracted_files: Vec<(String, ExtractedRoot)>,
    extra_sibling_mods: BTreeMap<String, Vec<(bool, String)>>,
    extra_pub_mods: BTreeMap<String, BTreeSet<String>>,
    extra_header_uses: BTreeMap<String, Vec<String>>,
    extra_skip_items: BTreeMap<String, BTreeSet<usize>>,
    rewrites_by_rel: BTreeMap<String, BTreeMap<String, String>>,
}

struct ExtractedRoot {
    slime_source: String,
    functions: Vec<FnRecord>,
    diagnostics: Vec<MigrateDiag>,
    comments_emitted: usize,
    uses_trusted: bool,
    obligations: Vec<SafetyObligation>,
}

fn mod_root_dir_of_rel(
    rel: &str,
    files: &[(String, String, Option<syn::File>, usize)],
) -> Option<String> {
    if let Some(dir) = rel.strip_suffix("/mod.rs") {
        return Some(dir.to_owned());
    }
    if rel == "src/lib.rs" || rel == "src/main.rs" {
        return None;
    }
    let dir = rel.strip_suffix(".rs")?;
    let pfx = format!("{dir}/");
    files.iter().any(|(r, _, _, _)| r.starts_with(&pfx)).then(|| dir.to_owned())
}

fn plan_submod_cycle_breaks(
    files: &[(String, String, Option<syn::File>, usize)],
    crate_index: &CrateIndex,
    pkg_name: &str,
    known_modules: &BTreeSet<String>,
) -> Vec<(String, String, CyclePlan)> {
    let mut out = Vec::new();
    for (rel, _, parsed, _) in files {
        if parsed.is_none() || !rel.starts_with("src/") {
            continue;
        }
        let Some(mod_dir) = mod_root_dir_of_rel(rel, files) else {
            continue;
        };
        let Some(dir_part) = mod_dir.strip_prefix("src/") else {
            continue;
        };
        if dir_part.is_empty() {
            continue;
        }
        let prefix_segs: Vec<String> = dir_part
            .split('/')
            .map(crate::keywords::escape_path_seg)
            .collect();
        let prefix_dot = prefix_segs.join(".");
        let plan = plan_module_cycle_break(files, rel, &prefix_segs, crate_index, pkg_name, known_modules);
        if plan.extracted_module.is_some() || !plan.rewrites.is_empty() {
            out.push((rel.clone(), prefix_dot, plan));
        }
    }
    out
}

fn plan_cycle_breaks(
    files: &[(String, String, Option<syn::File>, usize)],
    crate_index: &CrateIndex,
    pkg_name: &str,
    known_modules: &BTreeSet<String>,
) -> CyclePlan {
    plan_module_cycle_break(files, "src/lib.rs", &[], crate_index, pkg_name, known_modules)
}

fn plan_module_cycle_break(
    files: &[(String, String, Option<syn::File>, usize)],
    root_rel: &str,
    prefix_segs: &[String],
    crate_index: &CrateIndex,
    pkg_name: &str,
    known_modules: &BTreeSet<String>,
) -> CyclePlan {
    let mut plan = CyclePlan {
        rewrites: BTreeMap::new(),
        skip_lib_items: BTreeSet::new(),
        extracted_names: Vec::new(),
        extracted_priv_names: Vec::new(),
        extracted_mod_names: Vec::new(),
        extra_root_mod_pub: false,
        extracted_module: None,
    };
    let Some((_, lib_src, Some(lib_file), _)) = files.iter().find(|(rel, _, _, _)| rel == root_rel) else {
        return plan;
    };
    let prefix_dot = prefix_segs.join(".");
    let dir_prefix = if prefix_segs.is_empty() {
        String::new()
    } else {
        let dir = root_rel
            .strip_suffix("/mod.rs")
            .or_else(|| root_rel.strip_suffix(".rs"))
            .unwrap_or("src");
        format!("{dir}/")
    };
    let target_base = if prefix_dot.is_empty() {
        "crate".to_owned()
    } else {
        format!("crate.{prefix_dot}")
    };

    // 1. Collect all `use crate::<prefix>::<Name>` (and `super::<Name>` for direct children,
    //    including direct children of `src/lib.rs` when `prefix_segs` is empty!).
    let mut needed_from_root = BTreeSet::new();
    let child_scan_prefix = if dir_prefix.is_empty() {
        "src/"
    } else {
        dir_prefix.as_str()
    };
    let root_decl_names: BTreeSet<String> = lib_file
        .items
        .iter()
        .filter_map(|it| item_decl_raw_name(it).map(|s| crate::keywords::escape_ident(&s)))
        .collect();
    for (rel, _, parsed, _) in files {
        if rel == root_rel {
            continue;
        }
        if !dir_prefix.is_empty() && !rel.starts_with(&dir_prefix) {
            continue;
        }
        let is_direct_child = rel.strip_prefix(child_scan_prefix).is_some_and(|rest| {
            !rest.contains('/')
                || rest
                    .split_once('/')
                    .is_some_and(|(_, tail)| tail == "mod.rs")
        });
        if let Some(pf) = parsed {
            collect_module_root_refs(&pf.items, prefix_segs, is_direct_child, &mut needed_from_root);
            if has_root_glob_use(&pf.items, prefix_segs, is_direct_child) {
                for item in &pf.items {
                    for tok in collect_item_ident_tokens(item) {
                        let esc = crate::keywords::escape_ident(&tok);
                        if root_decl_names.contains(&esc) {
                            needed_from_root.insert(esc);
                        }
                    }
                }
            }
        }
    }
    if needed_from_root.is_empty() {
        return plan;
    }

    let rewrite_key = |nm: &str| {
        if prefix_dot.is_empty() {
            nm.to_owned()
        } else {
            format!("{prefix_dot}.{nm}")
        }
    };

    // 2. Collect `pub use submod::{Item, ...};` re-exports in `root_rel` for direct forwarding.
    let mut reexports = BTreeMap::new();
    for item in &lib_file.items {
        if let syn::Item::Use(iu) = item {
            if matches!(iu.vis, syn::Visibility::Public(_)) {
                collect_reexport_targets(&iu.tree, Vec::new(), &mut reexports);
            }
        }
    }
    for name in &needed_from_root {
        if let Some(target) = reexports.get(name) {
            plan.rewrites
                .insert(rewrite_key(name), format!("{target_base}.{target}"));
        }
    }

    // 3. Collect root-defined items (`struct`, `enum`, `type`, `const`, `fn`, `trait`) imported
    //    by submodules (along with their inherent/trait impl blocks and local root dependencies)
    //    and extract into `<dir>/_crate_root.slime`.
    let mut extracted_names_set = BTreeSet::new();
    let mut root_item_names = BTreeSet::new();
    let root_decls: Vec<(usize, String, String)> = lib_file
        .items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let raw_nm = match item {
                syn::Item::Struct(s) => s.ident.to_string(),
                syn::Item::Enum(e) => e.ident.to_string(),
                syn::Item::Type(t) => t.ident.to_string(),
                syn::Item::Const(c) if c.ident != "_" => c.ident.to_string(),
                syn::Item::Fn(f) => f.sig.ident.to_string(),
                syn::Item::Trait(t) => t.ident.to_string(),
                syn::Item::Mod(m) if m.content.is_some() => m.ident.to_string(),
                _ => return None,
            };
            let nm = crate::keywords::escape_ident(&raw_nm);
            Some((idx, raw_nm, nm))
        })
        .collect();
    for (idx, raw_nm, nm) in &root_decls {
        if needed_from_root.contains(nm) && !plan.rewrites.contains_key(&rewrite_key(nm)) {
            plan.skip_lib_items.insert(*idx);
            extracted_names_set.insert(raw_nm.clone());
            root_item_names.insert(nm.clone());
        }
    }
    if !extracted_names_set.is_empty() {
        // Pull in any root-level declarations referenced by extracted items/impls so
        // `_crate_root.slime` remains self-contained without importing its parent module.
        let mut changed = true;
        while changed {
            changed = false;
            for (idx, item) in lib_file.items.iter().enumerate() {
                let is_selected = plan.skip_lib_items.contains(&idx)
                    || matches!(item, syn::Item::Impl(imp) if matches!(imp.self_ty.as_ref(), syn::Type::Path(tp) if tp.qself.is_none() && tp.path.segments.len() == 1 && extracted_names_set.contains(&tp.path.segments[0].ident.to_string())));
                if is_selected && plan.skip_lib_items.insert(idx) {
                    changed = true;
                }
                if !is_selected {
                    continue;
                }
                let refs = collect_item_ident_tokens(item);
                for (dep_idx, dep_raw, dep_nm) in &root_decls {
                    if !plan.skip_lib_items.contains(dep_idx)
                        && !plan.rewrites.contains_key(&rewrite_key(dep_nm))
                        && refs.contains(dep_raw)
                    {
                        plan.skip_lib_items.insert(*dep_idx);
                        extracted_names_set.insert(dep_raw.clone());
                        root_item_names.insert(dep_nm.clone());
                        changed = true;
                    }
                }
            }
        }
        let mut em = Emitter::new(lib_src, false);
        // Extraction changes the file, not the set of modules that a
        // public use may forward. Retain aliases through the same emitter.
        em.known_modules = known_modules.clone();
        em.index = crate_index.clone();
        em.module_path = if prefix_dot.is_empty() {
            format!("{pkg_name}::_crate_root")
        } else {
            format!("{pkg_name}::{}::_crate_root", prefix_dot.replace('.', "::"))
        };
        em.only_items = Some(plan.skip_lib_items.clone());
        em.out.push_str("//! Items extracted from module root to break `mod -> child -> mod` import cycles.\n\n");
        em.emit_file(lib_file);
        let mut needed_outside = BTreeSet::new();
        if !prefix_segs.is_empty() {
            for (rel, _, parsed, _) in files {
                if rel == root_rel || rel.starts_with(&dir_prefix) {
                    continue;
                }
                if let Some(pf) = parsed {
                    collect_module_root_refs(&pf.items, prefix_segs, false, &mut needed_outside);
                }
            }
        }
        let is_vis_exported = |v: &syn::Visibility| {
            crate::emit_item_is_exported_vis(v)
        };
        let mod_exposed = |m: &syn::ItemMod| {
            let esc = crate::keywords::escape_path_seg(&m.ident.to_string());
            matches!(m.vis, syn::Visibility::Public(_))
                || (matches!(&m.vis, syn::Visibility::Restricted(r) if !r.path.is_ident("self"))
                    && needed_outside.contains(&esc))
        };
        let item_is_pub: BTreeMap<String, bool> = lib_file
            .items
            .iter()
            .filter_map(|item| {
                let (raw_nm, is_pub) = match item {
                    syn::Item::Struct(s) => (s.ident.to_string(), is_vis_exported(&s.vis)),
                    syn::Item::Enum(e) => (e.ident.to_string(), is_vis_exported(&e.vis)),
                    syn::Item::Type(t) => (t.ident.to_string(), is_vis_exported(&t.vis)),
                    syn::Item::Const(c) if c.ident != "_" => (c.ident.to_string(), is_vis_exported(&c.vis)),
                    syn::Item::Fn(f) => (f.sig.ident.to_string(), is_vis_exported(&f.vis)),
                    syn::Item::Trait(t) => (t.ident.to_string(), is_vis_exported(&t.vis)),
                    syn::Item::Mod(m) if m.content.is_some() => (m.ident.to_string(), mod_exposed(m)),
                    _ => return None,
                };
                Some((crate::keywords::escape_ident(&raw_nm), is_pub))
            })
            .collect();
        let inline_extracted_mods: BTreeMap<String, bool> = lib_file
            .items
            .iter()
            .enumerate()
            .filter(|(idx, item)| {
                plan.skip_lib_items.contains(idx)
                    && matches!(item, syn::Item::Mod(m) if m.content.is_some())
            })
            .filter_map(|(_, item)| {
                if let syn::Item::Mod(m) = item {
                    Some((
                        crate::keywords::escape_path_seg(&m.ident.to_string()),
                        mod_exposed(m),
                    ))
                } else {
                    None
                }
            })
            .collect();
        for nm in &root_item_names {
            plan.rewrites
                .insert(rewrite_key(nm), format!("{target_base}._crate_root.{nm}"));
        }
        let emitted_comments = em.comments.emitted();
        for nm in root_item_names {
            if inline_extracted_mods.contains_key(&nm) {
                continue;
            }
            if item_is_pub.get(&nm).copied().unwrap_or(false) {
                plan.extracted_names.push(nm);
            } else {
                plan.extracted_priv_names.push(nm);
            }
        }
        plan.extracted_mod_names = inline_extracted_mods
            .into_iter()
            .map(|(nm, is_pub)| (is_pub, nm))
            .collect();
        plan.extracted_module = Some(ExtractedRoot {
            slime_source: em.out,
            functions: em.fn_records,
            diagnostics: em.diagnostics,
            comments_emitted: emitted_comments,
            uses_trusted: em.uses_trusted,
            obligations: em.obligations,
        });
    }

    plan
}

fn collect_module_root_refs(
    items: &[syn::Item],
    prefix_segs: &[String],
    include_super: bool,
    out: &mut BTreeSet<String>,
) {
    for item in items {
        match item {
            syn::Item::Use(iu) => {
                collect_use_tree_after_prefix(&iu.tree, "crate", prefix_segs, out);
                if include_super {
                    collect_use_tree_after_prefix(&iu.tree, "super", &[], out);
                }
            }
            syn::Item::Mod(im) => {
                if let Some((_, sub)) = &im.content {
                    collect_module_root_refs(sub, prefix_segs, false, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_use_tree_after_prefix(
    tree: &syn::UseTree,
    root_kw: &str,
    prefix_segs: &[String],
    out: &mut BTreeSet<String>,
) {
    let syn::UseTree::Path(p) = tree else {
        return;
    };
    if p.ident != root_kw {
        return;
    }
    let mut cur = p.tree.as_ref();
    for seg in prefix_segs {
        match cur {
            syn::UseTree::Path(next)
                if crate::keywords::escape_path_seg(&next.ident.to_string()) == *seg =>
            {
                cur = next.tree.as_ref();
            }
            _ => return,
        }
    }
    collect_immediate_use_names(cur, out);
}

fn collect_immediate_use_names(tree: &syn::UseTree, out: &mut BTreeSet<String>) {
    match tree {
        syn::UseTree::Name(n) => {
            out.insert(crate::keywords::escape_path_seg(&n.ident.to_string()));
        }
        syn::UseTree::Rename(r) => {
            out.insert(crate::keywords::escape_path_seg(&r.ident.to_string()));
        }
        syn::UseTree::Path(sub) => {
            out.insert(crate::keywords::escape_path_seg(&sub.ident.to_string()));
        }
        syn::UseTree::Group(g) => {
            for it in &g.items {
                collect_immediate_use_names(it, out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

fn collect_implicit_dep_mods(
    file: &syn::File,
    dep_names: &BTreeSet<String>,
    local_names: &BTreeSet<String>,
) -> Vec<String> {
    if dep_names.is_empty() {
        return Vec::new();
    }
    use syn::visit::Visit;
    struct DepPathVisitor<'a> {
        dep_names: &'a BTreeSet<String>,
        use_roots: BTreeSet<String>,
        used_deps: BTreeSet<String>,
    }
    impl<'a> Visit<'a> for DepPathVisitor<'a> {
        fn visit_item_use(&mut self, iu: &'a syn::ItemUse) {
            if let Some(root) = use_tree_root_ident(&iu.tree) {
                self.use_roots.insert(root);
            }
        }
        fn visit_path(&mut self, path: &'a syn::Path) {
            if path.segments.len() >= 2 {
                let first = path.segments[0].ident.to_string();
                if self.dep_names.contains(&first) {
                    self.used_deps.insert(first);
                }
            }
            syn::visit::visit_path(self, path);
        }
    }
    fn use_tree_root_ident(tree: &syn::UseTree) -> Option<String> {
        match tree {
            syn::UseTree::Path(p) => Some(p.ident.to_string()),
            syn::UseTree::Name(n) => Some(n.ident.to_string()),
            syn::UseTree::Rename(r) => Some(r.ident.to_string()),
            _ => None,
        }
    }
    let mut visitor = DepPathVisitor {
        dep_names,
        use_roots: BTreeSet::new(),
        used_deps: BTreeSet::new(),
    };
    visitor.visit_file(file);
    visitor
        .used_deps
        .into_iter()
        .filter(|d| !local_names.contains(d) && !visitor.use_roots.contains(d))
        .collect()
}



fn collect_reexport_targets(
    tree: &syn::UseTree,
    mut prefix: Vec<String>,
    out: &mut BTreeMap<String, String>,
) {
    match tree {
        syn::UseTree::Path(p) => {
            let seg = crate::keywords::escape_path_seg(&p.ident.to_string());
            if seg != "self" && seg != "crate" {
                prefix.push(seg);
            }
            collect_reexport_targets(&p.tree, prefix, out);
        }
        syn::UseTree::Name(n) => {
            let name = crate::keywords::escape_path_seg(&n.ident.to_string());
            if name != "self" && !prefix.is_empty() {
                let mut full = prefix;
                full.push(name.clone());
                out.entry(name).or_insert_with(|| full.join("."));
            }
        }
        syn::UseTree::Rename(r) => {
            let src = crate::keywords::escape_path_seg(&r.ident.to_string());
            let dst = crate::keywords::escape_ident(&r.rename.to_string());
            if dst != "_" && !prefix.is_empty() {
                let mut full = prefix;
                full.push(src);
                out.entry(dst).or_insert_with(|| full.join("."));
            }
        }
        syn::UseTree::Group(g) => {
            for item in &g.items {
                collect_reexport_targets(item, prefix.clone(), out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

fn write_usize_map(out: &mut String, map: &BTreeMap<String, usize>) {
    if map.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push('{');
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push(' ');
        json::write_str(out, k);
        out.push_str(&format!(": {v}"));
    }
    out.push_str(" }");
}

fn is_trust_boundary_diag(code: &str) -> bool {
    matches!(
        code,
        "M_UNSAFE"
            | "M_RAW_PTR"
            | "M_EXTERN_FN"
            | "M_EXTERN_STATIC"
            | "M_EXTERN_ITEM"
            | "M_STATIC_MUT"
            | "M_INLINE_ASM"
    )
}

fn record_module_fns(report: &mut CrateReport, functions: &[FnRecord]) {
    for f in functions {
        if f.is_test {
            report.test_fns_total += 1;
            if f.clean {
                report.test_fns_clean += 1;
            }
        } else {
            report.prod_fns_total += 1;
            if f.clean {
                report.prod_fns_clean += 1;
            } else {
                if !f.diag_codes.is_empty()
                    && f.diag_codes.iter().all(|c| is_trust_boundary_diag(c))
                {
                    report.trusted_only_dirty_prod += 1;
                }
                for code in &f.diag_codes {
                    *report.dirty_prod_by_diag.entry(code.clone()).or_insert(0) += 1;
                }
            }
        }
    }
}

fn collect_local_dep_indices(
    manifest: &str,
    crate_dir: &Path,
    out: &mut CrateIndex,
    depth: usize,
    seen: &mut BTreeSet<PathBuf>,
    symbols: &mut block_imports::Symbols,
) {
    if depth >= 8 {
        return;
    }
    for (dep_name, dep_dir) in parse_local_path_deps(manifest, crate_dir) {
        let dep_manifest_path = dep_dir.join("Cargo.toml");
        if !dep_manifest_path.is_file() {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&dep_dir) else {
            continue;
        };
        if !seen.insert(canon) {
            continue;
        }
        let dep_pkg = sanitize_pkg_name(&dep_name);
        let mut dep_rs = Vec::new();
        collect_rs_files(&dep_dir.join("src"), &mut dep_rs);
        dep_rs.sort();
        let mut dep_idx = CrateIndex::default();
        let mut dep_macros = MacroTable::default();
        let mut dep_known_modules = BTreeSet::new();
        let mut dep_files: Vec<(String, String, Option<syn::File>, usize)> = Vec::new();
        for p in &dep_rs {
            if let Ok(src) = fs::read_to_string(p) {
                if let Ok(pf) = syn::parse_file(&src) {
                    let rel = p
                        .strip_prefix(&dep_dir)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    dep_macros.collect_exported_from_file(&pf);
                    dep_files.push((rel, src, Some(pf), 0));
                }
            }
        }
        for (rel, _, parsed, _) in &mut dep_files {
            if let Some(pf) = parsed.as_mut() {
                let _ = dep_macros.for_file(pf).expand_file_items(pf);
                let mod_dot = module_dot_path_for_rel(rel);
                if !mod_dot.is_empty() {
                    dep_known_modules.insert(mod_dot.clone());
                }
                collect_inline_mod_paths(&pf.items, &mod_dot, &mut dep_known_modules);
                let mod_leaf = mod_dot
                    .rsplit('.')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                dep_idx.collect_file_with_mod(pf, mod_leaf.as_deref());
                symbols.collect(&dep_pkg, rel, pf);
            }
        }
        let (dep_exports, dep_non_trait, _) =
            collect_mod_exported_names(&dep_files, &dep_known_modules);
        let prefix_mod = |m: &str| {
            if m.is_empty() {
                dep_pkg.clone()
            } else {
                format!("{dep_pkg}.{m}")
            }
        };
        for (m, names) in dep_exports {
            let prefixed: BTreeSet<String> = names
                .into_iter()
                .map(|n| {
                    if let Some(g) = n.strip_prefix("glob:") {
                        format!("glob:{}", prefix_mod(g))
                    } else {
                        n
                    }
                })
                .collect();
            dep_idx
                .mod_exported_names
                .entry(prefix_mod(&m))
                .or_default()
                .extend(prefixed);
        }
        for ((m, item), is_non_trait) in dep_non_trait {
            dep_idx
                .mod_export_is_non_trait
                .insert((prefix_mod(&m), item), is_non_trait);
        }
        out.merge_from(&dep_idx);
        if let Ok(dep_manifest) = fs::read_to_string(&dep_manifest_path) {
            collect_local_dep_indices(&dep_manifest, &dep_dir, out, depth + 1, seen, symbols);
        }
    }
}

fn module_path_for_rel(pkg_name: &str, rel: &str) -> String {
    let dot = module_dot_path_for_rel(rel);
    if dot.is_empty() {
        pkg_name.to_owned()
    } else {
        format!("{pkg_name}::{}", dot.replace('.', "::"))
    }
}

fn module_dot_path_for_rel(rel: &str) -> String {
    let trimmed = rel
        .strip_prefix("src/")
        .unwrap_or(rel)
        .strip_suffix(".rs")
        .unwrap_or(rel);
    if trimmed == "lib" || trimmed == "main" {
        return String::new();
    }
    let clean = trimmed.strip_suffix("/mod").unwrap_or(trimmed);
    clean
        .split('/')
        .map(crate::keywords::escape_path_seg)
        .collect::<Vec<_>>()
        .join(".")
}

fn collect_inline_mod_paths(items: &[syn::Item], prefix: &str, out: &mut BTreeSet<String>) {
    for item in items {
        if let syn::Item::Mod(im) = item {
            let seg = crate::keywords::escape_path_seg(&im.ident.to_string());
            let full = if prefix.is_empty() {
                seg
            } else {
                format!("{prefix}.{seg}")
            };
            out.insert(full.clone());
            if let Some((_, sub)) = &im.content {
                collect_inline_mod_paths(sub, &full, out);
            }
        }
    }
}

fn collect_file_local_names(items: &[syn::Item]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in items {
        let name = match item {
            syn::Item::Mod(m) => Some(m.ident.to_string()),
            syn::Item::Struct(s) => Some(s.ident.to_string()),
            syn::Item::Enum(e) => Some(e.ident.to_string()),
            syn::Item::Fn(f) => Some(f.sig.ident.to_string()),
            syn::Item::Trait(t) => Some(t.ident.to_string()),
            syn::Item::Type(t) => Some(t.ident.to_string()),
            syn::Item::Const(c) => Some(c.ident.to_string()),
            syn::Item::Static(s) => Some(s.ident.to_string()),
            _ => None,
        };
        if let Some(n) = name {
            out.insert(crate::keywords::escape_path_seg(&n));
        }
    }
    out
}

fn collect_item_ident_tokens(item: &syn::Item) -> BTreeSet<String> {
    use syn::visit::Visit;
    struct ItemRefVisitor {
        out: BTreeSet<String>,
    }
    impl<'a> Visit<'a> for ItemRefVisitor {
        fn visit_path(&mut self, path: &'a syn::Path) {
            if path.leading_colon.is_none() {
                if let Some(first) = path.segments.first() {
                    let s = first.ident.to_string();
                    if !matches!(s.as_str(), "self" | "Self" | "crate" | "super") {
                        self.out.insert(s);
                    }
                }
            }
            syn::visit::visit_path(self, path);
        }
        fn visit_field(&mut self, f: &'a syn::Field) {
            // Skip field name `ident`; only visit field type and attributes.
            for attr in &f.attrs {
                self.visit_attribute(attr);
            }
            self.visit_type(&f.ty);
        }
        fn visit_field_value(&mut self, fv: &'a syn::FieldValue) {
            // Skip field name `member`; only visit initializer expression.
            self.visit_expr(&fv.expr);
        }
        fn visit_expr_field(&mut self, ef: &'a syn::ExprField) {
            // Skip field name `member`; only visit base expression.
            self.visit_expr(&ef.base);
        }
        fn visit_expr_method_call(&mut self, mc: &'a syn::ExprMethodCall) {
            // Skip method name `method`; visit receiver, turbofish, and args.
            self.visit_expr(&mc.receiver);
            if let Some(tb) = &mc.turbofish {
                self.visit_angle_bracketed_generic_arguments(tb);
            }
            for arg in &mc.args {
                self.visit_expr(arg);
            }
        }
        fn visit_pat_ident(&mut self, pi: &'a syn::PatIdent) {
            // Skip local binding name; still visit any `@ subpat`.
            if let Some((_, sub)) = &pi.subpat {
                self.visit_pat(sub);
            }
        }
        fn visit_macro(&mut self, mac: &'a syn::Macro) {
            self.visit_path(&mac.path);
            for tt in mac.tokens.clone() {
                walk_macro_idents(tt, &mut self.out);
            }
        }
    }
    fn walk_macro_idents(tt: proc_macro2::TokenTree, out: &mut BTreeSet<String>) {
        match tt {
            proc_macro2::TokenTree::Ident(id) => {
                out.insert(id.to_string());
            }
            proc_macro2::TokenTree::Group(g) => {
                for inner in g.stream() {
                    walk_macro_idents(inner, out);
                }
            }
            _ => {}
        }
    }
    let mut visitor = ItemRefVisitor {
        out: BTreeSet::new(),
    };
    visitor.visit_item(item);
    visitor.out
}

fn parse_local_path_deps(manifest: &str, crate_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut deps = Vec::new();
    let mut section = String::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
            continue;
        }
        if section == "dependencies" {
            if let Some((k, v)) = trimmed.split_once('=') {
                let name = k.trim();
                let val = v.trim();
                if let Some(inner) = val.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    for entry in inner.split(',') {
                        if let Some((ek, ev)) = entry.split_once('=') {
                            if ek.trim() == "path" {
                                if let Some(rel_p) = extract_toml_str(ev.trim()) {
                                    let full = crate_dir.join(rel_p);
                                    if full.join("Cargo.toml").is_file() {
                                        deps.push((name.to_owned(), full));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(name) = section.strip_prefix("dependencies.") {
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == "path" {
                    if let Some(rel_p) = extract_toml_str(v.trim()) {
                        let full = crate_dir.join(rel_p);
                        if full.join("Cargo.toml").is_file() {
                            deps.push((name.trim().to_owned(), full));
                        }
                    }
                }
            }
        }
    }
    deps
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Extracts `(name, version, license)` from `Cargo.toml`, inheriting real values from an
/// enclosing `[workspace.package]` when `version.workspace = true` / `license.workspace = true`.
/// Never fabricates defaults when metadata is absent.
pub fn parse_cargo_metadata(manifest: &str, crate_dir: &Path) -> (String, String, String) {
    let mut in_pkg = false;
    let mut name = None;
    let mut version = None;
    let mut license = None;
    let mut inherit_version = false;
    let mut inherit_license = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_pkg = trimmed == "[package]";
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k == "version.workspace" && v == "true" {
                inherit_version = true;
            } else if k == "license.workspace" && v == "true" {
                inherit_license = true;
            } else if let Some(s) = extract_toml_str(v) {
                match k {
                    "name" => name = Some(s),
                    "version" => version = Some(s),
                    "license" => license = Some(s),
                    _ => {}
                }
            } else if k == "version" && v.contains("workspace") && v.contains("true") {
                inherit_version = true;
            } else if k == "license" && v.contains("workspace") && v.contains("true") {
                inherit_license = true;
            }
        }
    }
    if (inherit_version && version.is_none()) || (inherit_license && license.is_none()) {
        let (ws_ver, ws_lic) = read_workspace_package_metadata(crate_dir);
        if inherit_version && version.is_none() {
            version = ws_ver;
        }
        if inherit_license && license.is_none() {
            license = ws_lic;
        }
    }
    let fallback_name = crate_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("migrated")
        .to_owned();
    (
        name.unwrap_or(fallback_name),
        version.unwrap_or_else(|| "unknown".to_owned()),
        license.unwrap_or_else(|| "unknown".to_owned()),
    )
}

fn read_workspace_package_metadata(crate_dir: &Path) -> (Option<String>, Option<String>) {
    let mut dir = crate_dir.parent();
    while let Some(cur) = dir {
        let cand = cur.join("Cargo.toml");
        if cand.is_file() {
            if let Ok(txt) = fs::read_to_string(&cand) {
                if txt.contains("[workspace.package]") {
                    let mut in_ws_pkg = false;
                    let mut ver = None;
                    let mut lic = None;
                    for line in txt.lines() {
                        let trimmed = line.trim();
                        if trimmed.starts_with('[') && trimmed.ends_with(']') {
                            in_ws_pkg = trimmed == "[workspace.package]";
                            continue;
                        }
                        if !in_ws_pkg {
                            continue;
                        }
                        if let Some((k, v)) = trimmed.split_once('=') {
                            if let Some(s) = extract_toml_str(v.trim()) {
                                match k.trim() {
                                    "version" => ver = Some(s),
                                    "license" => lic = Some(s),
                                    _ => {}
                                }
                            }
                        }
                    }
                    return (ver, lic);
                }
            }
        }
        dir = cur.parent();
    }
    (None, None)
}

fn extract_toml_str(v: &str) -> Option<String> {
    let v = v.strip_prefix('"')?;
    let end = v.find('"')?;
    Some(v[..end].to_owned())
}

fn item_decl_raw_name(item: &syn::Item) -> Option<String> {
    match item {
        syn::Item::Struct(s) => Some(s.ident.to_string()),
        syn::Item::Enum(e) => Some(e.ident.to_string()),
        syn::Item::Type(t) => Some(t.ident.to_string()),
        syn::Item::Const(c) if c.ident != "_" => Some(c.ident.to_string()),
        syn::Item::Fn(f) => Some(f.sig.ident.to_string()),
        syn::Item::Trait(t) => Some(t.ident.to_string()),
        syn::Item::Mod(m) if m.content.is_some() => Some(m.ident.to_string()),
        _ => None,
    }
}

fn item_is_public(item: &syn::Item) -> bool {
    match item {
        syn::Item::Struct(s) => matches!(s.vis, syn::Visibility::Public(_)),
        syn::Item::Enum(e) => matches!(e.vis, syn::Visibility::Public(_)),
        syn::Item::Type(t) => matches!(t.vis, syn::Visibility::Public(_)),
        syn::Item::Const(c) => matches!(c.vis, syn::Visibility::Public(_)),
        syn::Item::Fn(f) => matches!(f.vis, syn::Visibility::Public(_)),
        syn::Item::Trait(t) => matches!(t.vis, syn::Visibility::Public(_)),
        syn::Item::Mod(m) => matches!(m.vis, syn::Visibility::Public(_)),
        _ => false,
    }
}

fn compute_super_glob_lines(
    rel: &str,
    child_file: &syn::File,
    files: &[(String, String, Option<syn::File>, usize)],
    submod_by_rel: &BTreeMap<String, (&str, &CyclePlan)>,
    _known_modules: &BTreeSet<String>,
) -> Option<Vec<String>> {
    if rel == "src/lib.rs" || rel == "src/main.rs" || rel.ends_with("/mod.rs") {
        return None;
    }
    if !has_root_glob_use(&child_file.items, &[], true) {
        return None;
    }
    let (parent_dir, file_name) = rel.rsplit_once('/')?;
    if parent_dir == "src" {
        return None;
    }
    let child_mod = crate::keywords::escape_path_seg(file_name.strip_suffix(".rs")?);
    let mod_rs = format!("{parent_dir}/mod.rs");
    let parent_rel = if files.iter().any(|(r, _, p, _)| r == &mod_rs && p.is_some()) {
        mod_rs
    } else {
        format!("{parent_dir}.rs")
    };
    let (_, _, Some(parent_file), _) = files.iter().find(|(r, _, _, _)| r == &parent_rel)? else {
        return None;
    };
    let parent_plan = submod_by_rel.get(&parent_rel).copied();
    let parent_prefix_owned = parent_plan
        .map(|(p, _)| p.to_owned())
        .unwrap_or_else(|| module_dot_path_for_rel(&parent_rel));
    let parent_prefix = parent_prefix_owned.as_str();
    let mut child_tokens = BTreeSet::new();
    for item in &child_file.items {
        child_tokens.extend(collect_item_ident_tokens(item));
    }
    let has_local_dep = parent_file.items.iter().enumerate().any(|(idx, it)| {
        !parent_plan.is_some_and(|(_, p)| p.skip_lib_items.contains(&idx))
            && item_decl_raw_name(it).is_some_and(|n| child_tokens.contains(&n))
    });
    if has_local_dep {
        return None;
    }
    let escaped_tokens: BTreeSet<String> = child_tokens
        .iter()
        .map(|t| crate::keywords::escape_ident(t))
        .collect();
    let child_has_pub_glob = child_file.items.iter().any(|it| match it {
        syn::Item::Use(iu) if !matches!(iu.vis, syn::Visibility::Inherited) => {
            let mut leaves = Vec::new();
            collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
            leaves.iter().any(|l| l == "super.*")
        }
        _ => false,
    });
    let mut child_own_uses = BTreeSet::new();
    for it in &child_file.items {
        if let syn::Item::Use(iu) = it {
            if matches!(iu.vis, syn::Visibility::Inherited) {
                let mut leaves = Vec::new();
                collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                child_own_uses.extend(leaves);
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if parent_plan.is_some_and(|(_, p)| p.extracted_module.is_some()) {
        let line = format!("crate.{parent_prefix}._crate_root.*");
        if seen.insert(line.clone()) {
            out.push(line);
        }
    }
    for item in &parent_file.items {
        let syn::Item::Use(iu) = item else {
            continue;
        };
        let mut raw_lines = Vec::new();
        collect_use_leaves(&iu.tree, Vec::new(), &mut raw_lines);
        for line in raw_lines {
            let line = line.strip_prefix("self.").unwrap_or(&line).to_owned();
            if line == "self"
                || line.ends_with(" as _")
                || line == "_"
                || crate::emit_item::is_omitted_rust_std_import(&line)
            {
                continue;
            }
            if line == format!("{child_mod}.*") || line.starts_with(&format!("{child_mod}.")) {
                continue;
            }
            if !child_has_pub_glob && !line.ends_with(".*") {
                let (raw_path, local_name) = line.split_once(" as ").map_or_else(
                    || (line.as_str(), line.rsplit('.').next().unwrap_or(line.as_str())),
                    |(p, a)| (p.trim(), a.trim()),
                );
                if child_own_uses.contains(&line) {
                    continue;
                }
                if !child_tokens.contains(local_name)
                    && !escaped_tokens.contains(local_name)
                    && is_known_non_trait_sibling_item(raw_path, parent_dir, files)
                {
                    continue;
                }
            }
            let mapped = if let Some(sib) = line.strip_suffix(".*") {
                let sib_rs = format!("{parent_dir}/{sib}.rs");
                let sib_mod = format!("{parent_dir}/{sib}/mod.rs");
                if let Some((_, _, Some(sib_file), _)) =
                    files.iter().find(|(r, _, _, _)| r == &sib_rs || r == &sib_mod)
                {
                    let mut reexported_names = BTreeMap::new();
                    let mut has_pub_glob = false;
                    for it in &sib_file.items {
                        if let syn::Item::Use(iu) = it {
                            if matches!(iu.vis, syn::Visibility::Public(_)) {
                                collect_reexport_targets(
                                    &iu.tree,
                                    Vec::new(),
                                    &mut reexported_names,
                                );
                                if use_tree_has_glob(&iu.tree) {
                                    has_pub_glob = true;
                                }
                            }
                        }
                    }
                    let uses_sib = has_pub_glob
                        || reexported_names.keys().any(|n| child_tokens.contains(n))
                        || sib_file.items.iter().any(|it| {
                            item_decl_raw_name(it).is_some_and(|n| child_tokens.contains(&n))
                        });
                    if !uses_sib {
                        continue;
                    }
                    format!("crate.{parent_prefix}.{sib}.*")
                } else {
                    rewrite_sibling_prefix(parent_dir, parent_prefix, &line, files)
                }
            } else if let Some(rest) = line.strip_prefix("super.") {
                format!("super.super.{rest}")
            } else {
                rewrite_sibling_prefix(parent_dir, parent_prefix, &line, files)
            };
            if seen.insert(mapped.clone()) {
                out.push(mapped);
            }
        }
    }
    Some(out)
}

fn is_known_non_trait_sibling_item(
    path: &str,
    parent_dir: &str,
    files: &[(String, String, Option<syn::File>, usize)],
) -> bool {
    let Some((sib, item_name)) = path.split_once('.') else {
        return false;
    };
    if item_name.contains('.') || matches!(sib, "crate" | "super" | "self" | "std" | "core" | "alloc") {
        return false;
    }
    let sib_rs = format!("{parent_dir}/{sib}.rs");
    let sib_mod = format!("{parent_dir}/{sib}/mod.rs");
    let Some((_, _, Some(sib_file), _)) =
        files.iter().find(|(r, _, _, _)| r == &sib_rs || r == &sib_mod)
    else {
        return false;
    };
    sib_file.items.iter().any(|it| {
        matches!(
            it,
            syn::Item::Fn(_)
                | syn::Item::Struct(_)
                | syn::Item::Enum(_)
                | syn::Item::Type(_)
                | syn::Item::Const(_)
                | syn::Item::Static(_)
        ) && item_decl_raw_name(it)
            .is_some_and(|raw| crate::keywords::escape_ident(&raw) == item_name)
    })
}

fn use_tree_has_glob(tree: &syn::UseTree) -> bool {
    match tree {
        syn::UseTree::Glob(_) => true,
        syn::UseTree::Path(p) => use_tree_has_glob(&p.tree),
        syn::UseTree::Group(g) => g.items.iter().any(use_tree_has_glob),
        syn::UseTree::Name(_) | syn::UseTree::Rename(_) => false,
    }
}

fn rewrite_sibling_prefix(
    parent_dir: &str,
    parent_prefix: &str,
    line: &str,
    files: &[(String, String, Option<syn::File>, usize)],
) -> String {
    let first = line.split(['.', ' ']).next().unwrap_or(line);
    if matches!(first, "crate" | "super" | "self") {
        return line.to_owned();
    }
    let sib_rs = format!("{parent_dir}/{first}.rs");
    let sib_mod = format!("{parent_dir}/{first}/mod.rs");
    if files.iter().any(|(r, _, _, _)| r == &sib_rs || r == &sib_mod) {
        format!("crate.{parent_prefix}.{line}")
    } else {
        line.to_owned()
    }
}

fn collect_dep_paths_in_file(
    file: &syn::File,
    dep_names: &BTreeSet<String>,
    super_glob_lines: &[String],
    out: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if dep_names.is_empty() {
        return;
    }
    let mut covered_exact = BTreeSet::new();
    let mut covered_glob_roots = BTreeSet::new();
    for line in super_glob_lines {
        if let Some(root) = line.strip_suffix(".*") {
            covered_glob_roots.insert(root.to_owned());
        } else if let Some((pfx, inner)) = line.split_once(".{") {
            if let Some(g) = inner.strip_suffix('}') {
                for item in g.split(',') {
                    let sym = item.trim().split(" as ").next().unwrap_or("").trim();
                    if !sym.is_empty() {
                        covered_exact.insert(format!("{pfx}.{sym}"));
                    }
                }
            }
        } else {
            let clean = line.split(" as ").next().unwrap_or(line).trim();
            covered_exact.insert(clean.to_owned());
        }
    }
    use syn::visit::Visit;
    struct DepVisitor<'a> {
        dep_names: &'a BTreeSet<String>,
        covered_exact: &'a BTreeSet<String>,
        covered_glob_roots: &'a BTreeSet<String>,
        out: &'a mut BTreeMap<String, BTreeSet<String>>,
    }
    impl<'a> Visit<'a> for DepVisitor<'a> {
        fn visit_item_use(&mut self, _iu: &'a syn::ItemUse) {}
        fn visit_path(&mut self, path: &'a syn::Path) {
            if path.segments.len() >= 2 {
                let first = path.segments[0].ident.to_string();
                if self.dep_names.contains(&first) {
                    let dotted: String = path
                        .segments
                        .iter()
                        .map(|s| crate::keywords::escape_path_seg(&s.ident.to_string()))
                        .collect::<Vec<_>>()
                        .join(".");
                    let prefix = dotted
                        .rsplit_once('.')
                        .map_or(first.as_str(), |(p, _)| p);
                    if !self.covered_exact.contains(&dotted)
                        && !self.covered_glob_roots.contains(&first)
                        && !self.covered_glob_roots.contains(prefix)
                    {
                        self.out.entry(first).or_default().insert(dotted);
                    }
                }
            }
            syn::visit::visit_path(self, path);
        }
    }
    DepVisitor {
        dep_names,
        covered_exact: &covered_exact,
        covered_glob_roots: &covered_glob_roots,
        out,
    }
    .visit_file(file);
}

fn has_root_glob_use(items: &[syn::Item], prefix_segs: &[String], include_super: bool) -> bool {
    fn tree_matches_glob(tree: &syn::UseTree, root_kw: &str, prefix_segs: &[String]) -> bool {
        let syn::UseTree::Path(p) = tree else {
            return false;
        };
        if p.ident != root_kw {
            return false;
        }
        let mut cur = p.tree.as_ref();
        for seg in prefix_segs {
            match cur {
                syn::UseTree::Path(next)
                    if crate::keywords::escape_path_seg(&next.ident.to_string()) == *seg =>
                {
                    cur = next.tree.as_ref();
                }
                _ => return false,
            }
        }
        matches!(cur, syn::UseTree::Glob(_))
            || matches!(cur, syn::UseTree::Group(g) if g.items.iter().any(|it| matches!(it, syn::UseTree::Glob(_))))
    }
    items.iter().any(|item| match item {
        syn::Item::Use(iu) => {
            tree_matches_glob(&iu.tree, "crate", prefix_segs)
                || (include_super && tree_matches_glob(&iu.tree, "super", &[]))
        }
        _ => false,
    })
}

fn plan_sibling_cycle_breaks(
    files: &[(String, String, Option<syn::File>, usize)],
    crate_index: &CrateIndex,
    pkg_name: &str,
    cycle_plan: &CyclePlan,
    submod_plans: &mut [(String, String, CyclePlan)],
    known_modules: &mut BTreeSet<String>,
) -> SiblingCycleResult {
    let mut res = SiblingCycleResult {
        extracted_files: Vec::new(),
        extra_sibling_mods: BTreeMap::new(),
        extra_pub_mods: BTreeMap::new(),
        extra_header_uses: BTreeMap::new(),
        extra_skip_items: BTreeMap::new(),
        rewrites_by_rel: BTreeMap::new(),
    };

    let mut file_by_mod: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, (rel, _, parsed, _)) in files.iter().enumerate() {
        if parsed.is_none() || rel.starts_with("tests/") {
            continue;
        }
        file_by_mod.insert(module_dot_path_for_rel(rel), idx);
    }
    let plan_idx_by_mod: BTreeMap<String, usize> = submod_plans
        .iter()
        .enumerate()
        .map(|(i, (_, prefix_dot, _))| (prefix_dot.clone(), i))
        .collect();

    let active_rewrites_for = |rel: &str,
                               submod_plans: &[(String, String, CyclePlan)],
                               rewrites_by_rel: &BTreeMap<String, BTreeMap<String, String>>|
     -> BTreeMap<String, String> {
        let mut active_rw = cycle_plan.rewrites.clone();
        for (mod_rel, _, sp) in submod_plans.iter() {
            let dir_pfx = format!(
                "{}/",
                mod_rel
                    .strip_suffix("/mod.rs")
                    .or_else(|| mod_rel.strip_suffix(".rs"))
                    .unwrap_or("src")
            );
            if rel != mod_rel && rel.starts_with(&dir_pfx) {
                for (k, v) in &sp.rewrites {
                    active_rw.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(rw) = rewrites_by_rel.get(rel) {
            for (k, v) in rw {
                active_rw.insert(k.clone(), v.clone());
            }
        }
        active_rw
    };

    forward::plan(files, &mut res);
    parent_imports::plan(files, &mut res);
    let mut blocked_cycles: BTreeSet<Vec<String>> = BTreeSet::new();
    for _round in 0..64 {
        // Build current module import graph after applying active rewrites.
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut imports_by_mod: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (mod_dot, &fidx) in &file_by_mod {
            let (rel, _, Some(pf), _) = &files[fidx] else {
                continue;
            };
            let active_rw = active_rewrites_for(rel, submod_plans, &res.rewrites_by_rel);
            let skip = res.extra_skip_items.get(rel);
            let mut mod_edges = BTreeSet::new();
            let mut mod_imps = Vec::new();
            for (idx, item) in pf.items.iter().enumerate() {
                if skip.is_some_and(|s| s.contains(&idx)) {
                    continue;
                }
                if let syn::Item::Use(iu) = item {
                    let mut leaves = Vec::new();
                    collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                    for leaf in leaves {
                        let Some((target_mod, item_nm)) =
                            resolve_use_target_mod(&leaf, mod_dot, known_modules, &active_rw)
                        else {
                            continue;
                        };
                        if target_mod == *mod_dot {
                            continue;
                        }
                        if target_mod == "_crate_root"
                            || target_mod.ends_with("._crate_root")
                        {
                            continue;
                        }
                        // Root `lib.rs` re-exports extracted items from `_crate_root`.
                        mod_edges.insert(target_mod.clone());
                        mod_imps.push((target_mod, item_nm));
                    }
                }
            }
            edges.insert(mod_dot.clone(), mod_edges);
            imports_by_mod.insert(mod_dot.clone(), mod_imps);
        }

        let Some(cycle) = find_shortest_mod_cycle(&edges, &blocked_cycles) else {
            break;
        };
        let cycle_set: BTreeSet<String> = cycle.iter().cloned().collect();
        let mut progressed = false;

        // Case 1: Promote an existing `mod.rs` `_crate_root` when all extracted items are public.
        for i in 0..cycle.len() {
            let imp_mod = &cycle[i];
            let tgt_mod = &cycle[(i + 1) % cycle.len()];
            let Some(&pi) = plan_idx_by_mod.get(tgt_mod) else {
                continue;
            };
            let sp = &mut submod_plans[pi].2;
            if sp.extracted_module.is_none()
                || !sp.extracted_priv_names.is_empty()
                || sp.extracted_mod_names.iter().any(|(p, _)| !*p)
            {
                continue;
            }
            let needed: BTreeSet<String> = imports_by_mod
                .get(imp_mod)
                .into_iter()
                .flatten()
                .filter(|(t, it)| t == tgt_mod && it != "*")
                .map(|(_, it)| it.clone())
                .collect();
            let all_from_tgt: Vec<String> = imports_by_mod
                .get(imp_mod)
                .into_iter()
                .flatten()
                .filter(|(t, _)| t == tgt_mod)
                .map(|(_, it)| it.clone())
                .collect();
            if !needed.is_empty()
                && all_from_tgt.iter().all(|it| it != "*" && sp.extracted_names.contains(it))
            {
                sp.extra_root_mod_pub = true;
                let imp_rel = &files[file_by_mod[imp_mod]].0;
                let rw = res.rewrites_by_rel.entry(imp_rel.clone()).or_default();
                for nm in needed {
                    rw.insert(
                        format!("{tgt_mod}.{nm}"),
                        format!("crate.{tgt_mod}._crate_root.{nm}"),
                    );
                }
                progressed = true;
                break;
            }
        }
        if progressed {
            continue;
        }

        // Case 2: Forward pure `pub use other::Item` re-exports out of the cycle.
        for i in 0..cycle.len() {
            let imp_mod = &cycle[i];
            let tgt_mod = &cycle[(i + 1) % cycle.len()];
            let Some(&tgt_fidx) = file_by_mod.get(tgt_mod) else {
                continue;
            };
            let (_, _, Some(tgt_file), _) = &files[tgt_fidx] else {
                continue;
            };
            let mut reexports = BTreeMap::new();
            let mut pub_globs = Vec::new();
            for item in &tgt_file.items {
                if let syn::Item::Use(iu) = item {
                    if matches!(iu.vis, syn::Visibility::Public(_)) {
                        collect_reexport_targets(&iu.tree, Vec::new(), &mut reexports);
                        let mut leaves = Vec::new();
                        collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                        for l in leaves {
                            if let Some(base) = l.strip_suffix(".*") {
                                pub_globs.push(base.to_owned());
                            }
                        }
                    }
                }
            }
            let from_tgt: Vec<String> = imports_by_mod
                .get(imp_mod)
                .into_iter()
                .flatten()
                .filter(|(t, _)| t == tgt_mod)
                .map(|(_, it)| it.clone())
                .collect();
            if from_tgt.is_empty() || from_tgt.iter().any(|it| it == "*") {
                continue;
            }
            let mut forward_pairs = Vec::new();
            for it in &from_tgt {
                let dest = if let Some(dest) = reexports.get(it) {
                    format!("crate.{dest}")
                } else if let Some(owner) = resolve_glob_reexport_owner(
                    it,
                    tgt_mod,
                    imp_mod,
                    &pub_globs,
                    &file_by_mod,
                    files,
                    known_modules,
                    4,
                ) {
                    owner
                } else {
                    forward_pairs.clear();
                    break;
                };
                let dest_path = dest.strip_prefix("crate.").unwrap_or(&dest);
                if let Some((dest_mod, _)) = resolve_use_target_mod(
                    &format!("crate.{dest_path}"),
                    tgt_mod,
                    known_modules,
                    &BTreeMap::new(),
                ) {
                    if !cycle_set.contains(&dest_mod) && !dest_mod.contains("_crate_root") {
                        forward_pairs.push((it.clone(), dest));
                    } else {
                        forward_pairs.clear();
                        break;
                    }
                } else {
                    forward_pairs.clear();
                    break;
                }
            }
            if !forward_pairs.is_empty() {
                let imp_rel = &files[file_by_mod[imp_mod]].0;
                let rw = res.rewrites_by_rel.entry(imp_rel.clone()).or_default();
                for (it, dest) in forward_pairs {
                    rw.insert(format!("{tgt_mod}.{it}"), dest);
                }
                progressed = true;
                break;
            }
        }
        if progressed {
            continue;
        }

        // Case 3: Extract disjoint declarations from a leaf file in the cycle into `_<slug>_shared.slime`.
        for i in 0..cycle.len() {
            let imp_mod = &cycle[i];
            let tgt_mod = &cycle[(i + 1) % cycle.len()];
            if tgt_mod.is_empty() {
                continue;
            }
            let Some(&tgt_fidx) = file_by_mod.get(tgt_mod) else {
                continue;
            };
            let (tgt_rel, tgt_src, Some(tgt_file), _) = &files[tgt_fidx] else {
                continue;
            };
            if tgt_rel == "src/lib.rs" || tgt_rel == "src/main.rs" {
                continue;
            }
            let needed_items: BTreeSet<String> = imports_by_mod
                .get(imp_mod)
                .into_iter()
                .flatten()
                .filter(|(t, _)| t == tgt_mod)
                .map(|(_, it)| it.clone())
                .collect();
            if needed_items.is_empty() || needed_items.contains("*") {
                continue;
            }
            let rel_no_mod = tgt_rel.strip_suffix("/mod.rs").unwrap_or(tgt_rel);
            let Some((parent_dir, file_stem)) = rel_no_mod.rsplit_once('/') else {
                continue;
            };
            let parent_rel = if parent_dir == "src" {
                "src/lib.rs".to_owned()
            } else {
                let mod_rs = format!("{parent_dir}/mod.rs");
                if files.iter().any(|(r, _, p, _)| r == &mod_rs && p.is_some()) {
                    mod_rs
                } else {
                    format!("{parent_dir}.rs")
                }
            };
            if !files.iter().any(|(r, _, p, _)| r == &parent_rel && p.is_some()) {
                continue;
            }
            let mut already_skip: BTreeSet<usize> = res
                .extra_skip_items
                .get(tgt_rel)
                .cloned()
                .unwrap_or_default();
            if let Some((_, _, sp)) = submod_plans.iter().find(|(r, _, _)| r == tgt_rel) {
                already_skip.extend(sp.skip_lib_items.iter().copied());
            }
            let decls: Vec<(usize, String, String, bool)> = tgt_file
                .items
                .iter()
                .enumerate()
                .filter(|(idx, _)| !already_skip.contains(idx))
                .filter_map(|(idx, item)| {
                    if matches!(item, syn::Item::Mod(_)) {
                        return None;
                    }
                    let raw = item_decl_raw_name(item)?;
                    let esc = crate::keywords::escape_ident(&raw);
                    Some((idx, raw, esc, item_is_public(item)))
                })
                .collect();
            let tgt_active_rw = active_rewrites_for(tgt_rel, submod_plans, &res.rewrites_by_rel);
            let try_extract = |seeds: &BTreeSet<String>| -> Option<(
                BTreeSet<usize>,
                BTreeSet<String>,
                Vec<String>,
            )> {
                let mut selected = BTreeSet::new();
                let mut extracted_raw = BTreeSet::new();
                let mut extracted_esc = BTreeSet::new();
                for nm in seeds {
                    if let Some((idx, raw, esc, _)) = decls.iter().find(|(_, _, e, _)| e == nm) {
                        selected.insert(*idx);
                        extracted_raw.insert(raw.clone());
                        extracted_esc.insert(esc.clone());
                    }
                }
                if extracted_esc.len() != seeds.len() || selected.is_empty() {
                    return None;
                }
                // Pull in impls and transitive local deps inside `tgt_file`.
                let mut changed = true;
                while changed {
                    changed = false;
                    for (idx, item) in tgt_file.items.iter().enumerate() {
                        if already_skip.contains(&idx) {
                            continue;
                        }
                        let is_sel = selected.contains(&idx)
                            || matches!(item, syn::Item::Impl(imp) if matches!(imp.self_ty.as_ref(), syn::Type::Path(tp) if tp.qself.is_none() && tp.path.segments.len() == 1 && extracted_raw.contains(&tp.path.segments[0].ident.to_string())));
                        if is_sel && matches!(item, syn::Item::Mod(_)) {
                            return None;
                        }
                        if is_sel && selected.insert(idx) {
                            changed = true;
                        }
                        if !is_sel {
                            continue;
                        }
                        let refs = collect_item_ident_tokens(item);
                        for (dep_idx, dep_raw, dep_esc, _) in &decls {
                            if !selected.contains(dep_idx) && refs.contains(dep_raw) {
                                selected.insert(*dep_idx);
                                extracted_raw.insert(dep_raw.clone());
                                extracted_esc.insert(dep_esc.clone());
                                changed = true;
                            }
                        }
                    }
                }
                let mut all_refs = BTreeSet::new();
                for &idx in &selected {
                    all_refs.extend(collect_item_ident_tokens(&tgt_file.items[idx]));
                }
                let mut needed_use_lines = Vec::new();
                if let Some(extra_uses) = res.extra_header_uses.get(tgt_rel) {
                    for line in extra_uses {
                        let trimmed = line.trim();
                        if let Some(path) = trimmed
                            .strip_prefix("pub ")
                            .unwrap_or(trimmed)
                            .strip_prefix("use ")
                        {
                            let base = path.split_once(" as ").map_or(path, |(_, a)| a.trim());
                            let nm = base.rsplit('.').next().unwrap_or(base);
                            let hits_cycle =
                                resolve_use_target_mod(path, tgt_mod, known_modules, &tgt_active_rw)
                                    .is_some_and(|(m, _)| cycle_set.contains(&m));
                            if nm == "*" || all_refs.contains(nm) {
                                if hits_cycle {
                                    return None;
                                }
                                needed_use_lines.push(trimmed.to_owned());
                            }
                        }
                    }
                }
                for (item_idx, item) in tgt_file.items.iter().enumerate() {
                    if already_skip.contains(&item_idx) {
                        continue;
                    }
                    if let syn::Item::Use(iu) = item {
                        let mut leaves = Vec::new();
                        collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                        let ref_leaves: Vec<&String> = leaves
                            .iter()
                            .filter(|l| {
                                let base = l.split_once(" as ").map_or(l.as_str(), |(_, a)| a.trim());
                                let nm = base.rsplit('.').next().unwrap_or(base);
                                nm == "*" || all_refs.contains(nm)
                            })
                            .collect();
                        if ref_leaves.is_empty() {
                            continue;
                        }
                        if ref_leaves.iter().any(|l| {
                            resolve_use_target_mod(l, tgt_mod, known_modules, &tgt_active_rw)
                                .is_some_and(|(m, _)| cycle_set.contains(&m))
                        }) {
                            return None;
                        }
                        let any_unreferenced_hits_cycle = leaves.len() != ref_leaves.len()
                            && leaves.iter().any(|l| {
                                resolve_use_target_mod(l, tgt_mod, known_modules, &tgt_active_rw)
                                    .is_some_and(|(m, _)| cycle_set.contains(&m))
                            });
                        if any_unreferenced_hits_cycle {
                            let vis_pfx = if matches!(iu.vis, syn::Visibility::Public(_)) {
                                "pub "
                            } else {
                                ""
                            };
                            for l in ref_leaves {
                                let (raw_path, alias) = l
                                    .split_once(" as ")
                                    .map_or((l.as_str(), None), |(p, a)| (p.trim(), Some(a.trim())));
                                let target = resolve_use_target_mod(
                                    l,
                                    tgt_mod,
                                    known_modules,
                                    &tgt_active_rw,
                                )
                                .map_or_else(
                                    || raw_path.to_owned(),
                                    |(m, it)| format!("crate.{m}.{it}"),
                                );
                                match alias {
                                    Some(a) => needed_use_lines.push(format!("{vis_pfx}use {target} as {a}")),
                                    None => needed_use_lines.push(format!("{vis_pfx}use {target}")),
                                }
                            }
                        } else {
                            let mut uem = Emitter::new("", false);
                            uem.known_modules = known_modules.clone();
                            uem.module_path = format!("{pkg_name}::{}", tgt_mod.replace('.', "::"));
                            uem.crate_use_rewrites = tgt_active_rw.clone();
                            uem.emit_item(&syn::Item::Use(iu.clone()));
                            for line in uem.out.lines() {
                                let t = line.trim();
                                if !t.is_empty() && !t.starts_with("//") {
                                    needed_use_lines.push(t.to_owned());
                                }
                            }
                        }
                    }
                }
                Some((selected, extracted_esc, needed_use_lines))
            };
            let (extracted_needed, selected, extracted_esc, needed_use_lines) =
                if let Some((sel, esc, uses)) = try_extract(&needed_items) {
                    (needed_items.clone(), sel, esc, uses)
                } else {
                    let mut subset = BTreeSet::new();
                    for nm in &needed_items {
                        let single = BTreeSet::from([nm.clone()]);
                        if try_extract(&single).is_some() {
                            subset.insert(nm.clone());
                        }
                    }
                    let Some((sel, esc, uses)) = try_extract(&subset) else {
                        continue;
                    };
                    (subset, sel, esc, uses)
                };
            let all_pub = selected
                .iter()
                .all(|idx| {
                    let it = &tgt_file.items[*idx];
                    matches!(it, syn::Item::Impl(_)) || item_is_public(it)
                });
            let parent_dot = if parent_dir == "src" {
                String::new()
            } else {
                module_dot_path_for_rel(&parent_rel)
            };
            let imp_outside_parent = !parent_dot.is_empty()
                && !imp_mod.starts_with(&format!("{parent_dot}."))
                && imp_mod != &parent_dot;
            if !all_pub && imp_outside_parent {
                continue;
            }
            let stem = file_stem.strip_suffix(".rs").unwrap_or(file_stem);
            let mut shared_name = format!("_{}_shared", crate::keywords::escape_path_seg(stem));
            let mut seq = 2usize;
            let make_dot = |nm: &str| {
                if parent_dot.is_empty() {
                    nm.to_owned()
                } else {
                    format!("{parent_dot}.{nm}")
                }
            };
            while known_modules.contains(&make_dot(&shared_name)) {
                shared_name = format!("_{}_shared_{seq}", crate::keywords::escape_path_seg(stem));
                seq += 1;
            }
            let shared_dot = make_dot(&shared_name);
            let shared_rel = format!("{parent_dir}/{shared_name}.slime");
            let mut em = Emitter::new(tgt_src, false);
            em.index = crate_index.clone();
            em.known_modules = known_modules.clone();
            em.crate_use_rewrites = tgt_active_rw;
            em.module_path = format!("{pkg_name}::{}", shared_dot.replace('.', "::"));
            em.only_items = Some(selected.clone());
            em.extra_header_uses = needed_use_lines;
            em.out.push_str("//! Items extracted to break a sibling module import cycle.\n\n");
            em.emit_file(tgt_file);
            let emitted_comments = em.comments.emitted();

            known_modules.insert(shared_dot.clone());
            res.extra_sibling_mods
                .entry(parent_rel)
                .or_default()
                .push((all_pub && imp_outside_parent, shared_name));
            let mut pub_names = Vec::new();
            let mut priv_names = Vec::new();
            for nm in &extracted_esc {
                let is_pub = decls.iter().any(|(_, _, e, p)| e == nm && *p);
                if is_pub {
                    pub_names.push(nm.clone());
                } else {
                    priv_names.push(nm.clone());
                }
            }
            let tgt_headers = res.extra_header_uses.entry(tgt_rel.clone()).or_default();
            if !pub_names.is_empty() {
                tgt_headers.push(format!("pub use crate.{shared_dot}.{{{}}}", pub_names.join(", ")));
            }
            if !priv_names.is_empty() {
                tgt_headers.push(format!("use crate.{shared_dot}.{{{}}}", priv_names.join(", ")));
            }
            res.extra_skip_items
                .entry(tgt_rel.clone())
                .or_default()
                .extend(selected);
            let imp_rel = &files[file_by_mod[imp_mod]].0;
            let rw = res.rewrites_by_rel.entry(imp_rel.clone()).or_default();
            for nm in &extracted_needed {
                rw.insert(format!("{tgt_mod}.{nm}"), format!("crate.{shared_dot}.{nm}"));
            }
            // Rewrite every other crate module when `shared_dot` lives at the crate root
            // (`src/_<mod>_shared` — e.g. `base64::engine -> decode -> _decode_shared`) so
            // sibling/facade cycles don't linger through `tgt_mod`'s re-export.
            if !pub_names.is_empty() && parent_dir == "src" {
                for (frel, _, pf_opt, _) in files.iter() {
                    if pf_opt.is_none()
                        || !frel.starts_with("src/")
                        || frel == tgt_rel
                        || frel == &shared_rel
                        || frel == imp_rel
                    {
                        continue;
                    }
                    let frw = res.rewrites_by_rel.entry(frel.clone()).or_default();
                    for nm in &pub_names {
                        frw.entry(format!("{tgt_mod}.{nm}"))
                            .or_insert_with(|| format!("crate.{shared_dot}.{nm}"));
                    }
                }
                for (ex_rel, ex_root) in res.extracted_files.iter_mut() {
                    if ex_rel.starts_with("src/") && ex_rel != &shared_rel {
                        ex_root.slime_source = rewrite_extracted_use_imports(
                            &ex_root.slime_source,
                            tgt_mod,
                            &pub_names,
                            &shared_dot,
                        );
                    }
                }
            }
            res.extracted_files.push((
                shared_rel,
                ExtractedRoot {
                    slime_source: em.out,
                    functions: em.fn_records,
                    diagnostics: em.diagnostics,
                    comments_emitted: emitted_comments,
                    uses_trusted: em.uses_trusted,
                    obligations: em.obligations,
                },
            ));
            progressed = true;
            break;
        }
        if !progressed {
            blocked_cycles.insert(cycle);
        }
    }

    res
}

fn rewrite_extracted_use_imports(
    src: &str,
    tgt_mod: &str,
    pub_names: &[String],
    shared_dot: &str,
) -> String {
    let mod_pfx = format!("crate.{tgt_mod}.");
    let new_pfx = format!("crate.{shared_dot}.");
    let name_set: BTreeSet<&str> = pub_names.iter().map(String::as_str).collect();
    let mut out = String::with_capacity(src.len());
    for chunk in src.split_inclusive('\n') {
        let (line, nl) = match chunk.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (chunk, ""),
        };
        let (vis_pfx, rest) = if let Some(r) = line.strip_prefix("pub use ") {
            ("pub use ", r)
        } else if let Some(r) = line.strip_prefix("use ") {
            ("use ", r)
        } else {
            out.push_str(chunk);
            continue;
        };
        let Some(tail) = rest.strip_prefix(&mod_pfx) else {
            out.push_str(chunk);
            continue;
        };
        if let Some(inner) = tail.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
            let mut kept = Vec::new();
            let mut moved = Vec::new();
            for raw in split_top_level_commas(inner) {
                let item = raw.trim();
                if item.is_empty() {
                    continue;
                }
                let path = item.split_once(" as ").map_or(item, |(p, _)| p.trim());
                let first = path.split('.').next().unwrap_or(path);
                if name_set.contains(first) {
                    moved.push(item);
                } else {
                    kept.push(item);
                }
            }
            if moved.is_empty() {
                out.push_str(chunk);
                continue;
            }
            if !kept.is_empty() {
                let joined = if kept.len() == 1 {
                    kept[0].to_owned()
                } else {
                    format!("{{{}}}", kept.join(", "))
                };
                out.push_str(vis_pfx);
                out.push_str(&mod_pfx);
                out.push_str(&joined);
                out.push('\n');
            }
            for (idx, item) in moved.iter().enumerate() {
                out.push_str(vis_pfx);
                out.push_str(&new_pfx);
                out.push_str(item);
                out.push_str(if idx + 1 < moved.len() { "\n" } else { nl });
            }
        } else {
            let path = tail.split_once(" as ").map_or(tail.trim(), |(p, _)| p.trim());
            let first = path.split('.').next().unwrap_or(path);
            if name_set.contains(first) {
                out.push_str(vis_pfx);
                out.push_str(&new_pfx);
                out.push_str(tail);
                out.push_str(nl);
            } else {
                out.push_str(chunk);
            }
        }
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn extract_reexported_inline_mods(
    files: &mut Vec<(String, String, Option<syn::File>, usize)>,
    known_modules: &mut BTreeSet<String>,
) {
    let mut reexported_targets = BTreeSet::new();
    for (rel, _, parsed, _) in files.iter() {
        if !rel.starts_with("src/") {
            continue;
        }
        let Some(pf) = parsed.as_ref() else { continue };
        let mod_dot = module_dot_path_for_rel(rel);
        for item in &pf.items {
            if let syn::Item::Use(iu) = item {
                if !matches!(iu.vis, syn::Visibility::Inherited) {
                    let mut leaves = Vec::new();
                    collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                    for leaf in leaves {
                        let raw = leaf.split_once(" as ").map_or(leaf.as_str(), |(p, _)| p.trim());
                        let rel_candidate = if raw.starts_with("crate.")
                            || raw.starts_with("super.")
                            || raw.starts_with("self.")
                        {
                            raw.to_owned()
                        } else {
                            format!("self.{raw}")
                        };
                        if let Some((tgt_mod, tgt_item)) = resolve_use_target_mod(
                            raw,
                            &mod_dot,
                            known_modules,
                            &BTreeMap::new(),
                        )
                        .or_else(|| {
                            resolve_use_target_mod(
                                &rel_candidate,
                                &mod_dot,
                                known_modules,
                                &BTreeMap::new(),
                            )
                        }) {
                            let full = if tgt_item == "*" || tgt_mod.is_empty() {
                                if tgt_item == "*" { tgt_mod } else { tgt_item }
                            } else {
                                format!("{tgt_mod}.{tgt_item}")
                            };
                            reexported_targets.insert(full);
                        }
                    }
                }
            }
        }
    }
    let mut extracted: Vec<(String, String, Option<syn::File>, usize)> = Vec::new();
    for (rel, _, parsed, _) in files.iter_mut() {
        if !rel.starts_with("src/") || rel == "src/lib.rs" || rel == "src/main.rs" {
            continue;
        }
        let Some(pf) = parsed.as_mut() else { continue };
        let mod_dot = module_dot_path_for_rel(rel);
        let dir = rel
            .strip_suffix("/mod.rs")
            .or_else(|| rel.strip_suffix(".rs"))
            .unwrap_or("src");
        for item in &mut pf.items {
            let syn::Item::Mod(im) = item else { continue };
            if im.content.is_none()
                || !emit_item_is_exported_vis(&im.vis)
                || im.attrs.iter().any(|a| a.path().is_ident("cfg"))
            {
                continue;
            }
            let seg = crate::keywords::escape_path_seg(&im.ident.to_string());
            let full = if mod_dot.is_empty() {
                seg.clone()
            } else {
                format!("{mod_dot}.{seg}")
            };
            if !reexported_targets.contains(&full) {
                continue;
            }
            let Some((_, sub_items)) = im.content.as_ref() else { continue };
            let txt = quote::quote!(#(#sub_items)*).to_string();
            if txt.contains("super ::") || txt.contains("super::") {
                continue;
            }
            if let Some((_, sub_items)) = im.content.take() {
                let new_rel = format!("{dir}/{seg}.rs");
                known_modules.insert(full);
                extracted.push((
                    new_rel,
                    String::new(),
                    Some(syn::File {
                        shebang: None,
                        attrs: Vec::new(),
                        items: sub_items,
                    }),
                    0,
                ));
            }
        }
    }
    files.extend(extracted);
}

fn collect_private_mod_dots(files: &[(String, String, Option<syn::File>, usize)]) -> BTreeSet<String> {
    let mut priv_mods = BTreeSet::new();
    for (rel, _, parsed, _) in files {
        if !rel.starts_with("src/") {
            continue;
        }
        let Some(pf) = parsed.as_ref() else { continue };
        let mod_dot = module_dot_path_for_rel(rel);
        for item in &pf.items {
            if let syn::Item::Mod(im) = item {
                if im.content.is_none() && matches!(im.vis, syn::Visibility::Inherited) {
                    let seg = crate::keywords::escape_path_seg(&im.ident.to_string());
                    let full = if mod_dot.is_empty() { seg } else { format!("{mod_dot}.{seg}") };
                    priv_mods.insert(full);
                }
            }
        }
    }
    priv_mods
}

fn collect_inline_child_super_uses(pf: &syn::File) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in &pf.items {
        let syn::Item::Mod(im) = item else { continue };
        let Some((_, sub_items)) = &im.content else { continue };
        for sub in sub_items {
            if let syn::Item::Use(iu) = sub {
                let mut leaves = Vec::new();
                collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                for leaf in leaves {
                    let raw = leaf.split_once(" as ").map_or(leaf.as_str(), |(p, _)| p.trim());
                    if let Some(name) = raw.strip_prefix("super.") {
                        if !name.contains('.') && name != "*" {
                            out.insert(name.to_owned());
                        }
                    }
                }
            }
        }
    }
    out
}

fn promote_descendant_mod_imports(
    files: &[(String, String, Option<syn::File>, usize)],
    glob_imports: &BTreeMap<String, Vec<String>>,
    res: &mut SiblingCycleResult,
) {
    let mut file_rel_by_mod = BTreeMap::new();
    let mut file_parsed_by_mod = BTreeMap::new();
    for (rel, _, parsed, _) in files {
        if rel.starts_with("src/") {
            if let Some(pf) = parsed.as_ref() {
                let md = module_dot_path_for_rel(rel);
                file_rel_by_mod.insert(md.clone(), rel.clone());
                file_parsed_by_mod.insert(md, pf);
            }
        }
    }
    let mut record = |mod_dot: &str, raw: &str| {
        if !raw.starts_with("super.super.") {
            return;
        }
        let mut rem = raw;
        let mut cur = mod_dot;
        while let Some(next) = rem.strip_prefix("super.") {
            let Some((parent, _)) = cur.rsplit_once('.') else {
                return;
            };
            cur = parent;
            rem = next;
        }
        let seg = rem.split('.').next().unwrap_or(rem);
        let target_mod = format!("{cur}.{seg}");
        if let (Some(anc_rel), Some(child_file)) = (
            file_rel_by_mod.get(cur),
            file_parsed_by_mod.get(&target_mod),
        ) {
            let is_pure_facade = child_file.items.iter().all(|it| match it {
                syn::Item::Use(iu) => matches!(iu.vis, syn::Visibility::Public(_)),
                syn::Item::Impl(_) => true,
                syn::Item::Macro(m) => {
                    m.mac.path.is_ident("macro_rules")
                        && !m.attrs.iter().any(|a| a.path().is_ident("macro_export"))
                }
                _ => item_is_public(it),
            });
            if is_pure_facade {
                res.extra_pub_mods
                    .entry(anc_rel.clone())
                    .or_default()
                    .insert(seg.to_owned());
            }
        }
    };
    for (rel, _, parsed, _) in files {
        if !rel.starts_with("src/") {
            continue;
        }
        let Some(pf) = parsed.as_ref() else { continue };
        let mod_dot = module_dot_path_for_rel(rel);
        for item in &pf.items {
            let syn::Item::Use(iu) = item else { continue };
            let mut leaves = Vec::new();
            collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
            for leaf in leaves {
                let raw = leaf.split_once(" as ").map_or(leaf.as_str(), |(p, _)| p.trim());
                record(&mod_dot, raw);
            }
        }
        if let Some(lines) = glob_imports.get(rel) {
            for leaf in lines {
                let raw = leaf.split_once(" as ").map_or(leaf.as_str(), |(p, _)| p.trim());
                record(&mod_dot, raw);
            }
        }
    }
}

fn propagate_empty_parent_globs(
    files: &[(String, String, Option<syn::File>, usize)],
    glob_imports: &mut BTreeMap<String, Vec<String>>,
) {
    let mut by_rel = BTreeMap::new();
    for (rel, _, parsed, _) in files {
        if let Some(pf) = parsed.as_ref() {
            by_rel.insert(rel.as_str(), pf);
        }
    }
    for _ in 0..4 {
        let mut updates = Vec::new();
        for (rel, pf) in &by_rel {
            if !rel.starts_with("src/")
                || *rel == "src/lib.rs"
                || *rel == "src/main.rs"
                || rel.ends_with("/mod.rs")
                || !has_root_glob_use(&pf.items, &[], true)
            {
                continue;
            }
            let Some((parent_dir, _)) = rel.rsplit_once('/') else { continue };
            let mod_rs = format!("{parent_dir}/mod.rs");
            let parent_rel = if by_rel.contains_key(mod_rs.as_str()) {
                mod_rs
            } else {
                format!("{parent_dir}.rs")
            };
            let Some(parent_pf) = by_rel.get(parent_rel.as_str()) else { continue };
            let parent_has_pub = parent_pf.items.iter().any(|it| {
                !matches!(it, syn::Item::Use(_)) && emit_item_is_exported_vis_item(it)
            });
            if parent_has_pub {
                continue;
            }
            let Some(parent_lines) = glob_imports.get(&parent_rel) else { continue };
            match glob_imports.get(*rel) {
                None => {
                    updates.push(((*rel).to_owned(), parent_lines.clone()));
                }
                Some(cur) if cur.iter().any(|l| l == "super.*") => {
                    let mut merged = Vec::new();
                    let mut seen = BTreeSet::new();
                    for l in cur {
                        if l == "super.*" {
                            for pl in parent_lines {
                                if seen.insert(pl.clone()) {
                                    merged.push(pl.clone());
                                }
                            }
                        } else if seen.insert(l.clone()) {
                            merged.push(l.clone());
                        }
                    }
                    updates.push(((*rel).to_owned(), merged));
                }
                _ => {}
            }
        }
        if updates.is_empty() {
            break;
        }
        for (rel, lines) in updates {
            glob_imports.insert(rel, lines);
        }
    }
}

type ModExportTable = (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<(String, String), bool>,
    BTreeMap<(String, String), bool>,
);

fn collect_mod_exported_names(
    files: &[(String, String, Option<syn::File>, usize)],
    known_modules: &BTreeSet<String>,
) -> ModExportTable {
    let mut out = BTreeMap::new();
    let mut raw_kind: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut all_kind: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut reexports: Vec<(String, String, String, String)> = Vec::new();
    let mut priv_imports: Vec<(String, String, String, String)> = Vec::new();
    for (rel, _, parsed, _) in files {
        if !rel.starts_with("src/") {
            continue;
        }
        let Some(pf) = parsed.as_ref() else {
            continue;
        };
        let mod_dot = module_dot_path_for_rel(rel);
        let mut names = BTreeSet::new();
        for item in &pf.items {
            if let syn::Item::Use(iu) = item {
                let is_exported = !matches!(iu.vis, syn::Visibility::Inherited);
                let mut leaves = Vec::new();
                collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                for leaf in leaves {
                    if let Some(base) = leaf.strip_suffix(".*") {
                        if is_exported {
                            if let Some((target_mod, _)) = resolve_use_target_mod(
                                &format!("{base}.*"),
                                &mod_dot,
                                known_modules,
                                &BTreeMap::new(),
                            ) {
                                names.insert(format!("glob:{target_mod}"));
                            } else {
                                names.insert("*".to_owned());
                            }
                        }
                    } else {
                        let (raw_path, local) = leaf.split_once(" as ").map_or_else(
                            || (leaf.as_str(), leaf.rsplit('.').next().unwrap_or(&leaf)),
                            |(p, a)| (p.trim(), a.trim()),
                        );
                        if local != "_" {
                            if is_exported {
                                names.insert(local.to_owned());
                            }
                            if let Some((tgt_mod, tgt_item)) = resolve_use_target_mod(
                                raw_path,
                                &mod_dot,
                                known_modules,
                                &BTreeMap::new(),
                            ) {
                                if is_exported {
                                    reexports.push((
                                        mod_dot.clone(),
                                        local.to_owned(),
                                        tgt_mod,
                                        tgt_item,
                                    ));
                                } else {
                                    priv_imports.push((
                                        mod_dot.clone(),
                                        local.to_owned(),
                                        tgt_mod,
                                        tgt_item,
                                    ));
                                }
                            }
                        }
                    }
                }
            } else if let Some(raw) = item_decl_raw_name(item) {
                let esc = crate::keywords::escape_ident(&raw);
                let is_non_trait = !matches!(item, syn::Item::Trait(_));
                all_kind.insert((mod_dot.clone(), esc.clone()), is_non_trait);
                if emit_item_is_exported_vis_item(item) {
                    names.insert(esc.clone());
                    raw_kind.insert((mod_dot.clone(), esc), is_non_trait);
                }
            }
        }
        out.insert(mod_dot, names);
    }
    // Resolve re-export item kinds up to a fixed point so `pub use sub::Struct` is known non-trait.
    for _ in 0..16 {
        let mut changed = false;
        for (mod_dot, local, tgt_mod, tgt_item) in &reexports {
            let dst_key = (mod_dot.clone(), local.clone());
            if raw_kind.contains_key(&dst_key) {
                continue;
            }
            if let Some(&kind) = raw_kind
                .get(&(tgt_mod.clone(), tgt_item.clone()))
                .or_else(|| all_kind.get(&(tgt_mod.clone(), tgt_item.clone())))
            {
                raw_kind.insert(dst_key.clone(), kind);
                all_kind.entry(dst_key).or_insert(kind);
                changed = true;
            }
        }
        for (mod_dot, local, tgt_mod, tgt_item) in &priv_imports {
            let dst_key = (mod_dot.clone(), local.clone());
            if all_kind.contains_key(&dst_key) {
                continue;
            }
            if let Some(&kind) = raw_kind
                .get(&(tgt_mod.clone(), tgt_item.clone()))
                .or_else(|| all_kind.get(&(tgt_mod.clone(), tgt_item.clone())))
            {
                all_kind.insert(dst_key, kind);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (out, raw_kind, all_kind)
}

fn emit_item_is_exported_vis_item(item: &syn::Item) -> bool {
    match item {
        syn::Item::Struct(s) => emit_item_is_exported_vis(&s.vis),
        syn::Item::Enum(e) => emit_item_is_exported_vis(&e.vis),
        syn::Item::Type(t) => emit_item_is_exported_vis(&t.vis),
        syn::Item::Const(c) => emit_item_is_exported_vis(&c.vis),
        syn::Item::Static(s) => emit_item_is_exported_vis(&s.vis),
        syn::Item::Fn(f) => emit_item_is_exported_vis(&f.vis),
        syn::Item::Trait(t) => emit_item_is_exported_vis(&t.vis),
        syn::Item::Mod(m) => emit_item_is_exported_vis(&m.vis),
        _ => false,
    }
}

/// Breaks cross-directory cycles where an importer pulls explicit items through
/// one or more `pub use <mod>::*` facade modules whose defining submodule lies
/// outside the cycle (and is either already `pub mod` or safe to promote because
/// it exposes only exported items / is a `glob_cycles` facade).
fn plan_facade_cycle_breaks(
    files: &[(String, String, Option<syn::File>, usize)],
    cycle_plan: &CyclePlan,
    submod_plans: &[(String, String, CyclePlan)],
    res: &mut SiblingCycleResult,
    recursive: &BTreeMap<String, glob_cycles::Member>,
    glob_imports: &mut BTreeMap<String, Vec<String>>,
    known_modules: &BTreeSet<String>,
) {
    let mut file_by_mod: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, (rel, _, parsed, _)) in files.iter().enumerate() {
        if parsed.is_none() || rel.starts_with("tests/") {
            continue;
        }
        file_by_mod.insert(module_dot_path_for_rel(rel), idx);
    }
    let mut shared_members: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rel, member) in recursive {
        let mod_dot = module_dot_path_for_rel(rel);
        let shared_mod = match mod_dot.rsplit_once('.') {
            Some((parent, _)) => format!("{parent}.{}", member.shared),
            None => member.shared.clone(),
        };
        shared_members.entry(shared_mod).or_default().push(rel.clone());
    }
    let active_rewrites_for = |rel: &str,
                               rewrites_by_rel: &BTreeMap<String, BTreeMap<String, String>>|
     -> BTreeMap<String, String> {
        let mut active_rw = cycle_plan.rewrites.clone();
        for (mod_rel, _, sp) in submod_plans {
            let dir_pfx = format!(
                "{}/",
                mod_rel
                    .strip_suffix("/mod.rs")
                    .or_else(|| mod_rel.strip_suffix(".rs"))
                    .unwrap_or("src")
            );
            if rel != mod_rel && rel.starts_with(&dir_pfx) {
                for (k, v) in &sp.rewrites {
                    active_rw.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(rw) = rewrites_by_rel.get(rel) {
            for (k, v) in rw {
                active_rw.insert(k.clone(), v.clone());
            }
        }
        active_rw
    };

    let mut blocked_cycles: BTreeSet<Vec<String>> = BTreeSet::new();
    for _round in 0..128 {
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut imports_by_mod: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (mod_dot, &fidx) in &file_by_mod {
            let (rel, _, Some(pf), _) = &files[fidx] else {
                continue;
            };
            // Recursive-group facades only re-export from `super.<shared>`.
            if let Some(member) = recursive.get(rel) {
                let shared_mod = match mod_dot.rsplit_once('.') {
                    Some((parent, _)) => format!("{parent}.{}", member.shared),
                    None => member.shared.clone(),
                };
                edges.insert(mod_dot.clone(), BTreeSet::from([shared_mod]));
                imports_by_mod.insert(mod_dot.clone(), Vec::new());
                continue;
            }
            let active_rw = active_rewrites_for(rel, &res.rewrites_by_rel);
            let skip = res.extra_skip_items.get(rel);
            let mut mod_edges = BTreeSet::new();
            let mut mod_imps = Vec::new();
            for (idx, item) in pf.items.iter().enumerate() {
                if skip.is_some_and(|s| s.contains(&idx)) {
                    continue;
                }
                if let syn::Item::Use(iu) = item {
                    let mut leaves = Vec::new();
                    collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                    for leaf in leaves {
                        let Some((target_mod, item_nm)) =
                            resolve_use_target_mod(&leaf, mod_dot, known_modules, &active_rw)
                        else {
                            continue;
                        };
                        if target_mod == *mod_dot
                            || target_mod == "_crate_root"
                            || target_mod.ends_with("._crate_root")
                        {
                            continue;
                        }
                        mod_edges.insert(target_mod.clone());
                        mod_imps.push((target_mod, item_nm));
                    }
                }
            }
            edges.insert(mod_dot.clone(), mod_edges);
            imports_by_mod.insert(mod_dot.clone(), mod_imps);
        }
        // Synthetic nodes for `glob_cycles` merged recursive modules carry the union of
        // their members' expanded `super.*` lines and direct `use` imports.
        for (shared_mod, member_rels) in &shared_members {
            let mut mod_edges = BTreeSet::new();
            let mut mod_imps = Vec::new();
            for mrel in member_rels {
                let mdot = module_dot_path_for_rel(mrel);
                let active_rw = active_rewrites_for(mrel, &res.rewrites_by_rel);
                if let Some(lines) = glob_imports.get(mrel) {
                    for line in lines {
                        if let Some((target_mod, item_nm)) =
                            resolve_use_target_mod(line, &mdot, known_modules, &active_rw)
                        {
                            if target_mod != *shared_mod
                                && target_mod != "_crate_root"
                                && !target_mod.ends_with("._crate_root")
                            {
                                mod_edges.insert(target_mod.clone());
                                mod_imps.push((target_mod, item_nm));
                            }
                        }
                    }
                }
                if let Some((_, _, Some(pf), _)) = files.iter().find(|(r, _, _, _)| r == mrel) {
                    for item in &pf.items {
                        if let syn::Item::Use(iu) = item {
                            let mut leaves = Vec::new();
                            collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                            for leaf in leaves {
                                if leaf == "super.*" {
                                    continue;
                                }
                                if let Some((target_mod, item_nm)) =
                                    resolve_use_target_mod(&leaf, &mdot, known_modules, &active_rw)
                                {
                                    if target_mod != *shared_mod
                                        && target_mod != "_crate_root"
                                        && !target_mod.ends_with("._crate_root")
                                    {
                                        mod_edges.insert(target_mod.clone());
                                        mod_imps.push((target_mod, item_nm));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            edges.insert(shared_mod.clone(), mod_edges);
            imports_by_mod.insert(shared_mod.clone(), mod_imps);
        }

        let Some(cycle) = find_shortest_mod_cycle(&edges, &blocked_cycles) else {
            break;
        };
        let cycle_set: BTreeSet<String> = cycle.iter().cloned().collect();
        let mut progressed = false;

        for i in 0..cycle.len() {
            let imp_mod = &cycle[i];
            let tgt_mod = &cycle[(i + 1) % cycle.len()];
            let from_tgt: BTreeSet<String> = imports_by_mod
                .get(imp_mod)
                .into_iter()
                .flatten()
                .filter(|(t, _)| t == tgt_mod)
                .map(|(_, it)| it.clone())
                .collect();
            if from_tgt.is_empty() || from_tgt.contains("*") {
                continue;
            }
            let mut resolved_pairs: Vec<(String, String)> = Vec::new();
            let mut promotions: Vec<(String, String)> = Vec::new();
            let mut all_ok = true;
            for item_name in &from_tgt {
                let mut visited = BTreeSet::new();
                let Some((owner_mod, owner_item)) = resolve_facade_owner(
                    item_name,
                    tgt_mod,
                    &cycle_set,
                    &file_by_mod,
                    files,
                    recursive,
                    known_modules,
                    &mut visited,
                    6,
                ) else {
                    all_ok = false;
                    break;
                };
                if let Some(prom) = check_module_promotable_for_importer(
                    &owner_mod,
                    imp_mod,
                    &file_by_mod,
                    files,
                    recursive,
                ) {
                    promotions.extend(prom);
                    resolved_pairs.push((item_name.clone(), format!("crate.{owner_mod}.{owner_item}")));
                } else {
                    all_ok = false;
                    break;
                }
            }
            if all_ok && !resolved_pairs.is_empty() {
                for (parent_rel, child_seg) in promotions {
                    res.extra_pub_mods
                        .entry(parent_rel)
                        .or_default()
                        .insert(child_seg);
                }
                if let Some(member_rels) = shared_members.get(imp_mod) {
                    for mrel in member_rels {
                        let rw = res.rewrites_by_rel.entry(mrel.clone()).or_default();
                        for (item_name, dest) in &resolved_pairs {
                            rw.insert(format!("{tgt_mod}.{item_name}"), dest.clone());
                        }
                        if let Some(lines) = glob_imports.get_mut(mrel) {
                            for line in lines.iter_mut() {
                                for (item_name, dest) in &resolved_pairs {
                                    let old = format!("crate.{tgt_mod}.{item_name}");
                                    if line == &old {
                                        *line = dest.clone();
                                    } else if let Some(alias) = line.strip_prefix(&format!("{old} as ")) {
                                        *line = format!("{dest} as {alias}");
                                    }
                                }
                            }
                        }
                    }
                } else {
                    let imp_rel = &files[file_by_mod[imp_mod]].0;
                    let rw = res.rewrites_by_rel.entry(imp_rel.clone()).or_default();
                    for (item_name, dest) in resolved_pairs {
                        rw.insert(format!("{tgt_mod}.{item_name}"), dest);
                    }
                }
                progressed = true;
                break;
            }
        }
        if !progressed {
            blocked_cycles.insert(cycle);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_facade_owner(
    item_name: &str,
    cur_mod: &str,
    cycle_set: &BTreeSet<String>,
    file_by_mod: &BTreeMap<String, usize>,
    files: &[(String, String, Option<syn::File>, usize)],
    recursive: &BTreeMap<String, glob_cycles::Member>,
    known_modules: &BTreeSet<String>,
    visited: &mut BTreeSet<String>,
    depth: usize,
) -> Option<(String, String)> {
    if depth == 0 || cur_mod.contains("_crate_root") || !visited.insert(cur_mod.to_owned()) {
        return None;
    }
    let &fidx = file_by_mod.get(cur_mod)?;
    let (rel, _, Some(nf), _) = &files[fidx] else {
        return None;
    };
    if !cycle_set.contains(cur_mod) {
        if let Some(member) = recursive.get(rel) {
            if member.exports.iter().any(|e| e == item_name) {
                return Some((cur_mod.to_owned(), item_name.to_owned()));
            }
            return None;
        }
        let defines = nf.items.iter().any(|it| {
            item_is_public(it)
                && item_decl_raw_name(it)
                    .is_some_and(|raw| crate::keywords::escape_ident(&raw) == item_name)
        });
        if defines {
            return Some((cur_mod.to_owned(), item_name.to_owned()));
        }
    }
    let mut reexports = BTreeMap::new();
    let mut pub_globs = Vec::new();
    for it in &nf.items {
        if let syn::Item::Use(iu) = it {
            if matches!(iu.vis, syn::Visibility::Public(_)) {
                collect_reexport_targets(&iu.tree, Vec::new(), &mut reexports);
                let mut leaves = Vec::new();
                collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                for l in leaves {
                    if let Some(base) = l.strip_suffix(".*") {
                        pub_globs.push(base.to_owned());
                    }
                }
            }
        }
    }
    if let Some(dest) = reexports.get(item_name) {
        if let Some((next_mod, next_item)) =
            resolve_use_target_mod(&format!("crate.{dest}"), cur_mod, known_modules, &BTreeMap::new())
        {
            if let Some(found) = resolve_facade_owner(
                &next_item,
                &next_mod,
                cycle_set,
                file_by_mod,
                files,
                recursive,
                known_modules,
                visited,
                depth - 1,
            ) {
                return Some(found);
            }
        }
    }
    let mut found: Option<(String, String)> = None;
    for glob_base in pub_globs {
        let Some((next_mod, _)) =
            resolve_use_target_mod(&format!("{glob_base}.*"), cur_mod, known_modules, &BTreeMap::new())
        else {
            continue;
        };
        if next_mod == cur_mod {
            continue;
        }
        let mut branch_visited = visited.clone();
        if let Some(cand) = resolve_facade_owner(
            item_name,
            &next_mod,
            cycle_set,
            file_by_mod,
            files,
            recursive,
            known_modules,
            &mut branch_visited,
            depth - 1,
        ) {
            if found.as_ref().is_some_and(|prev| prev != &cand) {
                return None;
            }
            found = Some(cand);
        }
    }
    found
}

fn check_module_promotable_for_importer(
    owner_mod: &str,
    imp_mod: &str,
    file_by_mod: &BTreeMap<String, usize>,
    files: &[(String, String, Option<syn::File>, usize)],
    recursive: &BTreeMap<String, glob_cycles::Member>,
) -> Option<Vec<(String, String)>> {
    let owner_segs: Vec<&str> = owner_mod.split('.').filter(|s| !s.is_empty()).collect();
    let imp_segs: Vec<&str> = imp_mod.split('.').filter(|s| !s.is_empty()).collect();
    let common = owner_segs
        .iter()
        .zip(imp_segs.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut promos = Vec::new();
    for depth in common..owner_segs.len() {
        let parent_mod = owner_segs[..depth].join(".");
        let child_seg = owner_segs[depth];
        let child_mod = owner_segs[..=depth].join(".");
        let &parent_idx = file_by_mod.get(&parent_mod)?;
        let (parent_rel, _, Some(parent_file), _) = &files[parent_idx] else {
            return None;
        };
        let mod_decl = parent_file.items.iter().find_map(|it| match it {
            syn::Item::Mod(m)
                if m.content.is_none()
                    && crate::keywords::escape_path_seg(&m.ident.to_string()) == child_seg =>
            {
                Some(m)
            }
            _ => None,
        })?;
        if matches!(mod_decl.vis, syn::Visibility::Public(_)) {
            continue;
        }
        // Only promote a private module declaration when the child exposes solely public items
        // (either a `glob_cycles` facade or a file with zero private non-reexported declarations).
        let &child_idx = file_by_mod.get(&child_mod)?;
        let (child_rel, _, Some(child_file), _) = &files[child_idx] else {
            return None;
        };
        let is_pure_facade = recursive.contains_key(child_rel)
            || child_file.items.iter().all(|it| match it {
                syn::Item::Use(iu) => matches!(iu.vis, syn::Visibility::Public(_)),
                syn::Item::Impl(_) => true,
                syn::Item::Macro(m) => {
                    m.mac.path.is_ident("macro_rules")
                        && !m.attrs.iter().any(|a| a.path().is_ident("macro_export"))
                }
                _ => item_is_public(it),
            });
        if !is_pure_facade {
            return None;
        }
        promos.push((parent_rel.clone(), child_seg.to_owned()));
    }
    Some(promos)
}

#[allow(clippy::too_many_arguments)]
fn resolve_glob_reexport_owner(
    item_name: &str,
    cur_mod: &str,
    imp_mod: &str,
    pub_globs: &[String],
    file_by_mod: &BTreeMap<String, usize>,
    files: &[(String, String, Option<syn::File>, usize)],
    known_modules: &BTreeSet<String>,
    depth: usize,
) -> Option<String> {
    if depth == 0 {
        return None;
    }
    let imp_parent = imp_mod.rsplit_once('.').map(|(p, _)| p);
    let mut found: Option<String> = None;
    for glob_base in pub_globs {
        let Some((next_mod, _)) =
            resolve_use_target_mod(&format!("{glob_base}.*"), cur_mod, known_modules, &BTreeMap::new())
        else {
            continue;
        };
        if next_mod == cur_mod {
            continue;
        }
        let Some(&fidx) = file_by_mod.get(&next_mod) else {
            continue;
        };
        let Some(nf) = files[fidx].2.as_ref() else {
            continue;
        };
        let defines = nf.items.iter().any(|it| {
            item_is_public(it)
                && item_decl_raw_name(it)
                    .is_some_and(|raw| crate::keywords::escape_ident(&raw) == item_name)
        });
        let next_parent = next_mod.rsplit_once('.').map(|(p, _)| p);
        let cand = if defines && (imp_parent == next_parent || next_parent.is_none()) {
            Some(format!("crate.{next_mod}.{item_name}"))
        } else {
            let mut next_globs = Vec::new();
            for it in &nf.items {
                if let syn::Item::Use(iu) = it {
                    if matches!(iu.vis, syn::Visibility::Public(_)) {
                        let mut leaves = Vec::new();
                        collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                        for l in leaves {
                            if let Some(base) = l.strip_suffix(".*") {
                                next_globs.push(base.to_owned());
                            }
                        }
                    }
                }
            }
            resolve_glob_reexport_owner(
                item_name,
                &next_mod,
                imp_mod,
                &next_globs,
                file_by_mod,
                files,
                known_modules,
                depth - 1,
            )
        };
        if let Some(c) = cand {
            if found.as_ref().is_some_and(|prev| prev != &c) {
                return None;
            }
            found = Some(c);
        }
    }
    found
}

fn collect_use_leaves(tree: &syn::UseTree, mut prefix: Vec<String>, out: &mut Vec<String>) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(crate::keywords::escape_path_seg(&p.ident.to_string()));
            collect_use_leaves(&p.tree, prefix, out);
        }
        syn::UseTree::Name(n) => {
            let name = crate::keywords::escape_path_seg(&n.ident.to_string());
            if name == "self" {
                if !prefix.is_empty() {
                    out.push(prefix.join("."));
                }
            } else {
                prefix.push(name);
                out.push(prefix.join("."));
            }
        }
        syn::UseTree::Rename(r) => {
            prefix.push(crate::keywords::escape_path_seg(&r.ident.to_string()));
            out.push(format!("{} as {}", prefix.join("."), crate::keywords::escape_ident(&r.rename.to_string())));
        }
        syn::UseTree::Glob(_) => {
            prefix.push("*".to_owned());
            out.push(prefix.join("."));
        }
        syn::UseTree::Group(g) => {
            for item in &g.items {
                collect_use_leaves(item, prefix.clone(), out);
            }
        }
    }
}

pub(crate) fn emit_item_is_exported_vis(v: &syn::Visibility) -> bool {
    match v {
        syn::Visibility::Public(_) => true,
        syn::Visibility::Restricted(r) => !r.path.is_ident("self"),
        syn::Visibility::Inherited => false,
    }
}

pub(crate) fn lookup_crate_use_rewrite<'a>(
    lookup_path: &str,
    rewrites: &'a BTreeMap<String, String>,
) -> Option<(&'a str, &'a str)> {
    let mut best_match: Option<(&str, &str)> = None;
    for (k, v) in rewrites {
        let exact = lookup_path == k.as_str();
        // Do not prefix-match a same-named submodule item re-export (e.g. `fma -> crate.fma.fma`)
        // against paths inside that module (`fma.fma`, `fma.soft_fma`).
        let self_submod_reexport = v
            .strip_prefix("crate.")
            .unwrap_or(v.as_str())
            .strip_prefix(k.as_str())
            .is_some_and(|t| t.starts_with('.'));
        let prefix = !self_submod_reexport
            && lookup_path
                .strip_prefix(k.as_str())
                .is_some_and(|t| t.starts_with('.'));
        if (exact || prefix) && !matches!(best_match, Some((bk, _)) if k.len() <= bk.len()) {
            best_match = Some((k.as_str(), v.as_str()));
        }
    }
    best_match
}

fn extract_path_attr(attrs: &[syn::Attribute]) -> Option<String> {
    for attr in attrs {
        if attr.path().is_ident("path") {
            if let syn::Meta::NameValue(nv) = &attr.meta {
                if let syn::Expr::Lit(el) = &nv.value {
                    if let syn::Lit::Str(ls) = &el.lit {
                        return Some(ls.value());
                    }
                }
            }
        }
    }
    None
}

fn normalize_rel_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Relocates files referenced by `#[path = "..."] mod name;` into Slime's canonical
/// `<owner>/<name>.rs` layout when unambiguous and conflict-free, avoiding duplication.
fn relocate_path_mod_files(cached: &mut [(String, String, Result<syn::File, String>)]) {
    let existing: BTreeSet<String> = cached.iter().map(|(r, _, _)| r.clone()).collect();
    let mut target_owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut dest_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (owner_rel, _, parsed) in cached.iter() {
        let Ok(pf) = parsed else { continue };
        if !owner_rel.starts_with("src/") {
            continue;
        }
        let owner_parent = owner_rel.rsplit_once('/').map_or("src", |(d, _)| d);
        let owner_mod_dir = if owner_rel == "src/lib.rs" || owner_rel == "src/main.rs" {
            "src"
        } else {
            owner_rel
                .strip_suffix("/mod.rs")
                .or_else(|| owner_rel.strip_suffix(".rs"))
                .unwrap_or("src")
        };
        for item in &pf.items {
            let syn::Item::Mod(im) = item else { continue };
            if im.content.is_some() {
                continue;
            }
            let Some(path_val) = extract_path_attr(&im.attrs) else {
                continue;
            };
            let actual_rel = normalize_rel_path(&format!("{owner_parent}/{path_val}"));
            let expected_rel = format!("{owner_mod_dir}/{}.rs", im.ident);
            if actual_rel == expected_rel
                || actual_rel == "src/lib.rs"
                || actual_rel == "src/main.rs"
                || actual_rel.ends_with("/mod.rs")
                || !existing.contains(&actual_rel)
                || existing.contains(&expected_rel)
            {
                continue;
            }
            let actual_dir_pfx = format!("{}/", actual_rel.strip_suffix(".rs").unwrap_or(&actual_rel));
            if existing.iter().any(|r| r.starts_with(&actual_dir_pfx)) {
                continue;
            }
            *dest_counts.entry(expected_rel.clone()).or_insert(0) += 1;
            target_owners.entry(actual_rel).or_default().push(expected_rel);
        }
    }
    let remaps: BTreeMap<String, String> = target_owners
        .into_iter()
        .filter_map(|(src, mut dsts)| {
            if dsts.len() != 1 {
                return None;
            }
            let dst = dsts.pop()?;
            (dest_counts.get(&dst).copied() == Some(1)).then_some((src, dst))
        })
        .collect();
    if remaps.is_empty() {
        return;
    }
    for (rel, _, _) in cached.iter_mut() {
        if let Some(dst) = remaps.get(rel.as_str()) {
            *rel = dst.clone();
        }
    }
}

fn resolve_use_target_mod(
    raw_leaf: &str,
    cur_mod: &str,
    known_modules: &BTreeSet<String>,
    rewrites: &BTreeMap<String, String>,
) -> Option<(String, String)> {
    let leaf = raw_leaf.split_once(" as ").map_or(raw_leaf, |(p, _)| p).trim();
    if matches!(leaf, "std" | "core" | "alloc")
        || leaf.starts_with("std.")
        || leaf.starts_with("core.")
        || leaf.starts_with("alloc.")
    {
        return None;
    }
    let is_rooted = leaf.starts_with("crate.") || leaf.starts_with("super.");
    let resolved_path = if let Some(rest) = leaf.strip_prefix("crate.") {
        rest.to_owned()
    } else if let Some(mut rem) = leaf.strip_prefix("super.") {
        let mut segs: Vec<&str> = if cur_mod.is_empty() {
            Vec::new()
        } else {
            cur_mod.split('.').collect()
        };
        segs.pop()?;
        while let Some(next) = rem.strip_prefix("super.") {
            segs.pop()?;
            rem = next;
        }
        if segs.is_empty() {
            rem.to_owned()
        } else {
            format!("{}.{rem}", segs.join("."))
        }
    } else if let Some(rest) = leaf.strip_prefix("self.") {
        if cur_mod.is_empty() {
            rest.to_owned()
        } else {
            format!("{cur_mod}.{rest}")
        }
    } else if cur_mod.is_empty() {
        leaf.to_owned()
    } else {
        format!("{cur_mod}.{leaf}")
    };
    let best_rw = lookup_crate_use_rewrite(&resolved_path, rewrites);
    let final_path = if let Some((k, v)) = best_rw {
        let base = v.strip_prefix("crate.").unwrap_or(v);
        match resolved_path.strip_prefix(k).and_then(|t| t.strip_prefix('.')) {
            Some(tail) => format!("{base}.{tail}"),
            None => base.to_owned(),
        }
    } else {
        resolved_path
    };
    let segs: Vec<&str> = final_path.split('.').collect();
    if segs.is_empty() {
        return None;
    }
    // Find longest prefix matching a known module.
    for len in (1..=segs.len()).rev() {
        let cand = segs[..len].join(".");
        if known_modules.contains(&cand) {
            if len == segs.len() {
                return Some((cand, "*".to_owned()));
            }
            return Some((cand, segs[len].to_owned()));
        }
    }
    if !is_rooted || segs[0] == "*" || (segs.len() == 2 && segs[1] == "*") {
        return None;
    }
    Some((String::new(), segs[0].to_owned()))
}

fn find_shortest_mod_cycle(
    edges: &BTreeMap<String, BTreeSet<String>>,
    blocked: &BTreeSet<Vec<String>>,
) -> Option<Vec<String>> {
    use std::collections::VecDeque;
    let mut best: Option<Vec<String>> = None;
    for start in edges.keys() {
        let mut q = VecDeque::new();
        let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
        if let Some(nbrs) = edges.get(start) {
            for n in nbrs {
                if n == start {
                    let path = vec![start.clone()];
                    if !blocked.contains(&path) {
                        return Some(path);
                    }
                    continue;
                }
                if !parent.contains_key(n.as_str()) {
                    parent.insert(n.as_str(), start.as_str());
                    q.push_back(n.as_str());
                }
            }
        }
        while let Some(cur) = q.pop_front() {
            let Some(nbrs) = edges.get(cur) else {
                continue;
            };
            for n in nbrs {
                if n == start {
                    let mut path = vec![cur.to_owned()];
                    let mut p = cur;
                    while let Some(&prev) = parent.get(p) {
                        if prev == start {
                            break;
                        }
                        path.push(prev.to_owned());
                        p = prev;
                    }
                    path.push(start.clone());
                    path.reverse();
                    if blocked.contains(&path) {
                        continue;
                    }
                    if !best.as_ref().is_some_and(|b| path.len() >= b.len()) {
                        best = Some(path);
                    }
                    q.clear();
                    break;
                }
                if !parent.contains_key(n.as_str()) {
                    parent.insert(n.as_str(), cur);
                    q.push_back(n.as_str());
                }
            }
        }
    }
    best
}
