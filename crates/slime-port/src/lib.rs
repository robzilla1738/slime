//! Blood, C, Go, and TypeScript readers targeting Slime.
//!
//! Shares Z01's (`slime-migrate`) checking, verification, obligation, keyword, and JSON layers
//! so all five source languages feed a single qualification workflow.

pub mod blood;
pub mod c;
pub mod common;
pub mod go;
pub mod ts;

pub use common::{FnPortRecord, SourceComment};
pub use slime_migrate::keywords::MigrateDiag;
pub use slime_migrate::safety::SafetyObligation;
pub use slime_migrate::verify::{
    check_with_slime, compare_executables, ParityReport, SlimeCheckOutcome,
};

use common::render_slime_toml;
use slime_migrate::json;
use slime_migrate::keywords::sanitize_pkg_name;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Supported source languages for `slime-port`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceLang {
    /// Blood (`.blood`).
    Blood,
    /// C (`.c`, `.h`).
    C,
    /// Go (`.go`).
    Go,
    /// TypeScript (`.ts`, `.mts`, `.cts`, `.tsx`).
    TypeScript,
}

impl SourceLang {
    /// Parses a CLI language identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "blood" => Some(Self::Blood),
            "c" => Some(Self::C),
            "go" | "golang" => Some(Self::Go),
            "ts" | "typescript" => Some(Self::TypeScript),
            _ => None,
        }
    }

    /// Infers the source language from a file extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "blood" => Some(Self::Blood),
            "c" | "h" => Some(Self::C),
            "go" => Some(Self::Go),
            "ts" | "mts" | "cts" | "tsx" => Some(Self::TypeScript),
            _ => None,
        }
    }

    /// Stable lowercase name used in reports and CLI flags.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blood => "blood",
            Self::C => "c",
            Self::Go => "go",
            Self::TypeScript => "typescript",
        }
    }

    /// Returns true if `path` is a source file belonging to this language.
    pub fn matches_source(self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            return false;
        };
        let ext = ext.to_ascii_lowercase();
        match self {
            Self::Blood => {
                ext == "blood"
                    && path.file_name().and_then(|s| s.to_str()) != Some("package.blood")
            }
            Self::C => ext == "c",
            Self::Go => ext == "go",
            Self::TypeScript => matches!(ext.as_str(), "ts" | "mts" | "cts" | "tsx")
                && !path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.ends_with(".d.ts")),
        }
    }

    /// Returns true if `path` looks like a test file in this language.
    pub fn is_test_file(self, path: &Path) -> bool {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let in_tests_dir = path
            .components()
            .any(|c| matches!(c.as_os_str().to_str(), Some("tests" | "test" | "__tests__")));
        match self {
            Self::Blood => in_tests_dir || name.ends_with("_test.blood"),
            Self::C => in_tests_dir || name.starts_with("test_") || name.ends_with("_test.c"),
            Self::Go => name.ends_with("_test.go"),
            Self::TypeScript => {
                in_tests_dir
                    || name.ends_with(".test.ts")
                    || name.ends_with(".spec.ts")
                    || name.ends_with("_test.ts")
            }
        }
    }
}

/// Errors returned while reading, parsing, translating, or writing ported packages.
#[derive(Debug)]
pub enum PortError {
    /// Filesystem I/O failure.
    Io(std::io::Error),
    /// Lexing or syntax parsing error reported by a language reader.
    Parse {
        /// Language that failed to parse.
        lang: SourceLang,
        /// Source path or label.
        file: String,
        /// 1-based line number of the error (0 if unknown).
        line: usize,
        /// Diagnostic description.
        message: String,
    },
    /// Invalid CLI flag, unsupported file extension, or empty input directory.
    InvalidInput(String),
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse {
                lang,
                file,
                line,
                message,
            } => write!(f, "[{}] {file}:{line}: {message}", lang.as_str()),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
        }
    }
}

impl std::error::Error for PortError {}

impl From<std::io::Error> for PortError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Options controlling single-file or package translation.
#[derive(Clone, Debug)]
pub struct PortOptions {
    /// Include test files and test functions in the translated Slime package.
    pub translate_tests: bool,
    /// Emit `slime.toml` when porting a package directory.
    pub emit_slime_toml: bool,
    /// Override package name (otherwise inferred from manifest or directory name).
    pub package_name: Option<String>,
    /// Optional `slime` binary used to run Z01's shared `check_with_slime`.
    pub verify_with_slime: Option<PathBuf>,
    /// When `verify_with_slime` is set, also invoke `slime test`.
    pub run_slime_tests: bool,
}

impl Default for PortOptions {
    fn default() -> Self {
        Self {
            translate_tests: true,
            emit_slime_toml: true,
            package_name: None,
            verify_with_slime: None,
            run_slime_tests: true,
        }
    }
}

/// Translation result for one source file.
#[derive(Clone, Debug)]
pub struct PortModule {
    /// Source language.
    pub lang: SourceLang,
    /// Relative source file path.
    pub source_path: String,
    /// Emitted Slime source code.
    pub slime_source: String,
    /// Total comments scanned in the original source.
    pub comments_total: usize,
    /// Total comments emitted into `slime_source`.
    pub comments_emitted: usize,
    /// True when any `trusted` obligation was recorded.
    pub uses_trusted: bool,
    /// Capabilities collected from the module (e.g. Blood `needs`).
    pub capabilities: BTreeSet<String>,
    /// Number of functions lowered to `Result<T, E>` (Blood `fails`, Go error, TS throw).
    pub result_conversions: usize,
    /// Per-function translation records.
    pub functions: Vec<FnPortRecord>,
    /// Structured manual-review diagnostics.
    pub diagnostics: Vec<MigrateDiag>,
    /// Safety obligations emitted for `slime verify`.
    pub obligations: Vec<SafetyObligation>,
}

impl PortModule {
    /// Total non-test functions translated in this module.
    pub fn prod_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| !f.is_test).count()
    }

    /// Non-test functions translated with zero manual-review diagnostics.
    pub fn clean_prod_fn_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| !f.is_test && f.clean)
            .count()
    }

    /// Total test functions translated in this module.
    pub fn test_fn_count(&self) -> usize {
        self.functions.iter().filter(|f| f.is_test).count()
    }

    /// Test functions translated with zero manual-review diagnostics.
    pub fn clean_test_fn_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| f.is_test && f.clean)
            .count()
    }
}

/// Package-level migration report sharing Z01's checking outcome schema.
#[derive(Clone, Debug, Default)]
pub struct PortPackageReport {
    /// Source language.
    pub lang: String,
    /// Package name written to `slime.toml`.
    pub package: String,
    /// Source package version when present in a manifest, else `"unknown"`.
    pub version: String,
    /// SPDX license expression when present in a manifest, else `"unknown"`.
    pub license: String,
    /// Number of source files translated.
    pub files_total: usize,
    /// Number of files that failed to parse.
    pub parse_errors: usize,
    /// Non-test functions translated across all files.
    pub prod_fns_total: usize,
    /// Non-test functions translated with zero manual-review diagnostics.
    pub prod_fns_clean: usize,
    /// Test functions translated across all files.
    pub test_fns_total: usize,
    /// Test functions translated with zero manual-review diagnostics.
    pub test_fns_clean: usize,
    /// Total comments captured across source files.
    pub comments_total: usize,
    /// Total comments emitted into Slime output.
    pub comments_emitted: usize,
    /// Number of functions lowered to `Result`.
    pub result_conversions: usize,
    /// True if any module requires `trusted = true`.
    pub uses_trusted: bool,
    /// Total `@slime-obligation` annotations emitted.
    pub obligations_count: usize,
    /// Capabilities referenced in `slime.toml`.
    pub capabilities: BTreeSet<String>,
    /// Aggregated diagnostic occurrence counts.
    pub diag_counts: BTreeMap<String, usize>,
    /// Unique dirty production functions triggering each diagnostic code.
    pub dirty_prod_by_diag: BTreeMap<String, usize>,
    /// Shared Z01 `slime check` / `slime test` / `slime verify` outcome.
    pub slime_check: Option<SlimeCheckOutcome>,
}

impl PortPackageReport {
    /// Percentage of production functions translated cleanly (`0.0` if parse failed with 0 fns).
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

    /// Formats a concise one-line human summary.
    pub fn to_human(&self) -> String {
        let check = match &self.slime_check {
            Some(sc) => format!(
                " slime_check={} diags={} tests={}/{}",
                sc.check_ok,
                sc.diag_count,
                sc.tests_passed,
                sc.tests_passed + sc.tests_failed
            ),
            None => String::new(),
        };
        format!(
            "[{}] {} ({}): files={} parse_err={} prod_clean={}/{} ({:.2}%) test_clean={}/{} result_conv={} trusted={} obs={}{check}",
            self.lang,
            self.package,
            self.license,
            self.files_total,
            self.parse_errors,
            self.prod_fns_clean,
            self.prod_fns_total,
            self.clean_prod_pct(),
            self.test_fns_clean,
            self.test_fns_total,
            self.result_conversions,
            self.uses_trusted,
            self.obligations_count
        )
    }

    /// Serializes the report as JSON using Z01's shared JSON writer.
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
        field!("lang", json::quote(&self.lang));
        field!("package", json::quote(&self.package));
        field!("version", json::quote(&self.version));
        field!("license", json::quote(&self.license));
        field!("files_total", self.files_total.to_string());
        field!("parse_errors", self.parse_errors.to_string());
        field!("prod_fns_total", self.prod_fns_total.to_string());
        field!("prod_fns_clean", self.prod_fns_clean.to_string());
        field!("clean_prod_pct", format!("{:.2}", self.clean_prod_pct()));
        field!("test_fns_total", self.test_fns_total.to_string());
        field!("test_fns_clean", self.test_fns_clean.to_string());
        field!("comments_total", self.comments_total.to_string());
        field!("comments_emitted", self.comments_emitted.to_string());
        field!("result_conversions", self.result_conversions.to_string());
        field!("uses_trusted", self.uses_trusted.to_string());
        field!("obligations_count", self.obligations_count.to_string());
        let caps_vec: Vec<String> = self.capabilities.iter().cloned().collect();
        let mut caps_json = String::new();
        json::write_str_array(&mut caps_json, &caps_vec);
        field!("capabilities", caps_json);
        field!("diag_counts", format_count_map(&self.diag_counts));
        field!(
            "dirty_prod_by_diag",
            format_count_map(&self.dirty_prod_by_diag)
        );
        if let Some(sc) = &self.slime_check {
            field!(
                "slime_check",
                format!(
                    "{{\n    \"check_ok\": {},\n    \"diag_count\": {},\n    \"check_ms\": {:.2},\n    \"tests_passed\": {},\n    \"tests_failed\": {},\n    \"test_ms\": {:.2},\n    \"verify_ok\": {},\n    \"summary\": {}\n  }}",
                    sc.check_ok,
                    sc.diag_count,
                    sc.check_ms,
                    sc.tests_passed,
                    sc.tests_failed,
                    sc.test_ms,
                    sc.verify_ok,
                    json::quote(&sc.summary)
                )
            );
        }
        out.push_str("\n}\n");
        out
    }
}

/// Formats a `BTreeMap<String, usize>` as a compact JSON object.
pub fn format_count_map(map: &BTreeMap<String, usize>) -> String {
    let mut out = String::from("{");
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push(' ');
        json::write_str(&mut out, k);
        out.push_str(&format!(": {v}"));
    }
    if !map.is_empty() {
        out.push(' ');
    }
    out.push('}');
    out
}

/// Translates a single source string from `lang` into Slime source text.
pub fn port_source(
    lang: SourceLang,
    src: &str,
    path_label: &str,
    is_test_file: bool,
) -> Result<PortModule, PortError> {
    match lang {
        SourceLang::Blood => blood::translate(src, path_label, is_test_file),
        SourceLang::C => c::translate(src, path_label, is_test_file),
        SourceLang::Go => go::translate(src, path_label, is_test_file),
        SourceLang::TypeScript => ts::translate(src, path_label, is_test_file),
    }
}

/// Translates a directory of source files for `lang`, emits `slime.toml`, and optionally runs
/// Z01's shared `check_with_slime` checker/verifier/test runner.
pub fn port_package(
    lang: SourceLang,
    src_dir: &Path,
    out_dir: &Path,
    opts: &PortOptions,
) -> Result<PortPackageReport, PortError> {
    if !src_dir.is_dir() {
        return Err(PortError::InvalidInput(format!(
            "not a directory: {}",
            src_dir.display()
        )));
    }
    let (pkg_name, version, license) = read_package_metadata(lang, src_dir);
    let final_name = sanitize_pkg_name(opts.package_name.as_deref().unwrap_or(&pkg_name));

    let mut files = Vec::new();
    collect_source_files(lang, src_dir, src_dir, opts.translate_tests, &mut files)?;
    files.sort();

    let mut report = PortPackageReport {
        lang: lang.as_str().to_owned(),
        package: final_name.clone(),
        version,
        license,
        ..PortPackageReport::default()
    };

    fs::create_dir_all(out_dir.join("src"))?;
    let mut emitted_paths: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut has_main = false;

    for rel in &files {
        let abs = src_dir.join(rel);
        let Ok(text) = fs::read_to_string(&abs) else {
            report.parse_errors += 1;
            continue;
        };
        let label = rel.to_string_lossy().replace('\\', "/");
        let is_test = lang.is_test_file(rel);
        report.files_total += 1;

        match port_source(lang, &text, &label, is_test) {
            Ok(module) => {
                report.prod_fns_total += module.prod_fn_count();
                report.prod_fns_clean += module.clean_prod_fn_count();
                report.test_fns_total += module.test_fn_count();
                report.test_fns_clean += module.clean_test_fn_count();
                report.comments_total += module.comments_total;
                report.comments_emitted += module.comments_emitted;
                report.result_conversions += module.result_conversions;
                report.uses_trusted |= module.uses_trusted;
                report.obligations_count += module.obligations.len();
                for cap in &module.capabilities {
                    report.capabilities.insert(cap.clone());
                }
                for d in &module.diagnostics {
                    *report.diag_counts.entry(d.code.clone()).or_insert(0) += 1;
                }
                for f in &module.functions {
                    if !f.is_test {
                        for code in &f.diag_codes {
                            *report.dirty_prod_by_diag.entry(code.clone()).or_insert(0) += 1;
                        }
                    }
                }
                let mod_has_main = module.functions.iter().any(|f| f.name == "main");
                let dest_rel = target_slime_rel_path(rel, mod_has_main && files.len() == 1, mod_has_main);
                if dest_rel == Path::new("src/main.slime") {
                    has_main = true;
                }
                let dest_abs = out_dir.join(&dest_rel);
                if let Some(parent) = dest_abs.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dest_abs, &module.slime_source)?;
                emitted_paths.push((dest_rel, label, is_test));
            }
            Err(_) => {
                report.parse_errors += 1;
            }
        }
    }

    if !has_main && !out_dir.join("src/lib.slime").exists() {
        let mut root_src = String::new();
        let mut mod_names = BTreeSet::new();
        for (dest_rel, _, _) in &emitted_paths {
            let Ok(under_src) = dest_rel.strip_prefix("src") else {
                continue;
            };
            let parts: Vec<String> = under_src
                .with_extension("")
                .components()
                .map(|c| sanitize_pkg_name(&c.as_os_str().to_string_lossy()))
                .collect();
            if parts.len() == 1 && parts[0] != "lib" && parts[0] != "main" {
                mod_names.insert(parts[0].clone());
            }
        }
        for name in mod_names {
            root_src.push_str(&format!("pub mod {name}\n"));
        }
        fs::write(out_dir.join("src/lib.slime"), root_src)?;
    }

    if opts.emit_slime_toml {
        let toml = render_slime_toml(
            &final_name,
            &report.version,
            has_main,
            report.uses_trusted,
            &report.capabilities,
        );
        fs::write(out_dir.join("slime.toml"), toml)?;
    }

    if let Some(slime_bin) = &opts.verify_with_slime {
        report.slime_check = Some(check_with_slime(
            slime_bin,
            out_dir,
            opts.run_slime_tests,
            report.uses_trusted,
        ));
    }

    Ok(report)
}

fn target_slime_rel_path(rel: &Path, single_main: bool, has_main: bool) -> PathBuf {
    if single_main {
        return PathBuf::from("src/main.slime");
    }
    let stem = rel
        .with_extension("")
        .components()
        .map(|c| sanitize_pkg_name(&c.as_os_str().to_string_lossy()))
        .collect::<Vec<_>>();
    if stem.len() == 1 && matches!(stem[0].as_str(), "main" | "lib" | "mod" | "index") {
        let leaf = if has_main && stem[0] == "main" { "main" } else { "lib" };
        return PathBuf::from(format!("src/{leaf}.slime"));
    }
    let mut path = PathBuf::from("src");
    for seg in stem {
        path.push(seg);
    }
    path.set_extension("slime");
    path
}

fn collect_source_files(
    lang: SourceLang,
    root: &Path,
    dir: &Path,
    include_tests: bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), PortError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if matches!(
            name.as_ref(),
            ".git" | "node_modules" | "target" | "dist" | "build" | "vendor" | "testdata"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_source_files(lang, root, &path, include_tests, out)?;
        } else if lang.matches_source(&path) {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            if !include_tests && lang.is_test_file(rel) {
                continue;
            }
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

fn read_package_metadata(lang: SourceLang, dir: &Path) -> (String, String, String) {
    let default_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("ported_pkg")
        .to_owned();
    let license = detect_license_file(dir).unwrap_or_else(|| "unknown".to_owned());
    match lang {
        SourceLang::Blood => {
            if let Ok(txt) = fs::read_to_string(dir.join("package.blood")) {
                let name = extract_quoted_field(&txt, "name:").unwrap_or(default_name);
                return (name, "0.1.0".to_owned(), license);
            }
            (default_name, "unknown".to_owned(), license)
        }
        SourceLang::TypeScript => {
            if let Ok(txt) = fs::read_to_string(dir.join("package.json")) {
                let name = extract_json_str(&txt, "name").unwrap_or(default_name);
                let version = extract_json_str(&txt, "version").unwrap_or_else(|| "unknown".to_owned());
                let lic = extract_json_str(&txt, "license").unwrap_or(license);
                return (name, version, lic);
            }
            (default_name, "unknown".to_owned(), license)
        }
        SourceLang::Go => {
            if let Ok(txt) = fs::read_to_string(dir.join("go.mod")) {
                let name = txt
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("module "))
                    .map(|m| m.trim().rsplit('/').next().unwrap_or(m).to_owned())
                    .unwrap_or(default_name);
                return (name, "unknown".to_owned(), license);
            }
            (default_name, "unknown".to_owned(), license)
        }
        SourceLang::C => (default_name, "unknown".to_owned(), license),
    }
}

fn extract_quoted_field(text: &str, key: &str) -> Option<String> {
    let idx = text.find(key)?;
    let rest = text[idx + key.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn extract_json_str(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = text.find(&needle)?;
    let rest = text[idx + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn detect_license_file(dir: &Path) -> Option<String> {
    for candidate in ["LICENSE", "LICENSE.md", "LICENSE.txt", "COPYING"] {
        let Ok(text) = fs::read_to_string(dir.join(candidate)) else {
            continue;
        };
        let lower = text.to_ascii_lowercase();
        if lower.contains("mit license") || lower.contains("permission is hereby granted, free of charge") {
            return Some("MIT".to_owned());
        }
        if lower.contains("apache license") && lower.contains("version 2.0") {
            return Some("Apache-2.0".to_owned());
        }
        if lower.contains("redistribution and use in source and binary forms") {
            if lower.contains("neither the name") {
                return Some("BSD-3-Clause".to_owned());
            }
            return Some("BSD-2-Clause".to_owned());
        }
        if lower.contains("isc license") || lower.contains("permission to use, copy, modify, and/or distribute") {
            return Some("ISC".to_owned());
        }
        if lower.contains("zlib") && lower.contains("altered source versions") {
            return Some("Zlib".to_owned());
        }
        if lower.contains("unlicense") || lower.contains("public domain") {
            return Some("Unlicense".to_owned());
        }
    }
    None
}
