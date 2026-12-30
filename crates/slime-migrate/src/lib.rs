//! Checked Rust-to-Slime module translator, obligation annotator, and differential verifier.

pub mod comments;
mod emit;
pub mod emit_expr;
mod emit_item;
pub mod json;
pub mod keywords;
pub mod lifetimes;
pub mod macros;
pub mod safety;
pub mod types;
pub mod verify;

use crate::emit::{Emitter, FnRecord};
use crate::keywords::{sanitize_pkg_name, MigrateDiag};
use crate::macros::MacroTable;
use crate::safety::SafetyObligation;
use crate::verify::{check_with_slime, SlimeCheckOutcome};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    /// Histogram of `M_*` diagnostic codes across the crate.
    pub diag_counts: BTreeMap<String, usize>,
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
        if self.diag_counts.is_empty() {
            out.push_str("{}");
        } else {
            out.push('{');
            let mut df = true;
            for (k, v) in &self.diag_counts {
                if !df {
                    out.push(',');
                }
                df = false;
                out.push(' ');
                json::write_str(&mut out, k);
                out.push_str(&format!(": {v}"));
            }
            out.push_str(" }");
        }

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
    translate_source_with_macros(source, source_path, opts, &mut macros, false)
}

fn translate_source_with_macros(
    source: &str,
    source_path: &str,
    opts: &MigrateOptions,
    macros: &mut MacroTable,
    in_test_file: bool,
) -> Result<TranslatedModule, MigrateError> {
    let mut file = syn::parse_file(source).map_err(|e| MigrateError::Parse {
        file: source_path.to_owned(),
        message: e.to_string(),
    })?;

    let mut macros_expanded = 0usize;
    let file_macros = if opts.expand_macros {
        let scoped = macros.for_file(&file);
        macros_expanded = scoped.expand_file_items(&mut file);
        let _ = scoped;
        macros_expanded
    } else {
        0
    };
    let _ = file_macros;

    let mut emitter = Emitter::new(source, in_test_file);
    emitter.macros_expanded = macros_expanded;
    emitter.emit_file(&file);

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
    let manifest_path = crate_dir.join("Cargo.toml");
    if !manifest_path.is_file() {
        return Err(MigrateError::InvalidInput(format!(
            "missing Cargo.toml in {}",
            crate_dir.display()
        )));
    }
    let manifest = fs::read_to_string(&manifest_path)?;
    let (pkg_name, version, license) = parse_cargo_metadata(&manifest, crate_dir);
    let final_name = opts
        .package_name
        .clone()
        .unwrap_or_else(|| sanitize_pkg_name(&pkg_name));

    let rust_check_ok = if opts.check_rust {
        let ok = Command::new("cargo")
            .args(["check", "--offline", "--manifest-path"])
            .arg(&manifest_path)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            return Err(MigrateError::RustCheckFailed(crate_dir.display().to_string()));
        }
        Some(true)
    } else {
        None
    };

    let mut rs_files = Vec::new();
    collect_rs_files(&crate_dir.join("src"), &mut rs_files);
    if opts.translate_tests {
        collect_rs_files(&crate_dir.join("tests"), &mut rs_files);
    }
    rs_files.sort();

    // Pass 1: collect only `#[macro_export] macro_rules!` across files so private same-name
    // macros in sibling modules never overwrite each other.
    let mut macros = MacroTable::default();
    let mut cached_sources = Vec::with_capacity(rs_files.len());
    for path in &rs_files {
        let rel = path
            .strip_prefix(crate_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let src = fs::read_to_string(path)?;
        if opts.expand_macros {
            if let Ok(parsed) = syn::parse_file(&src) {
                macros.collect_exported_from_file(&parsed);
            }
        }
        cached_sources.push((rel, src));
    }

    fs::create_dir_all(out_dir)?;
    let mut report = CrateReport {
        name: pkg_name,
        version,
        license,
        files_total: cached_sources.len(),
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
        diag_counts: BTreeMap::new(),
        slime_check: None,
        rust_check_ok,
    };

    for (rel, src) in &cached_sources {
        report.rust_loc += src.lines().count();
        let is_test_file = rel.starts_with("tests/");
        match translate_source_with_macros(src, rel, opts, &mut macros, is_test_file) {
            Ok(module) => {
                report.slime_loc += module.slime_source.lines().count();
                report.macros_expanded += module.macros_expanded;
                report.comments_emitted += module.comments_emitted;
                report.comments_total += module.comments_total;
                report.uses_trusted |= module.uses_trusted;
                report.obligations_count += module.obligations.len();
                for f in &module.functions {
                    if f.is_test {
                        report.test_fns_total += 1;
                        if f.clean {
                            report.test_fns_clean += 1;
                        }
                    } else {
                        report.prod_fns_total += 1;
                        if f.clean {
                            report.prod_fns_clean += 1;
                        }
                    }
                }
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
                fs::write(&out_path, &module.slime_source)?;
            }
            Err(_) => {
                report.parse_errors += 1;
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
        let toml = format!(
            "[package]\nname = \"{final_name}\"\nversion = \"{}\"\nedition = \"0.5\"\n{trusted_line}\n{target_section}",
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
