//! Entry-contract checks shared by `check`, `run`, `test`, and `build`.
//!
//! Executables need a valid entry (`main` or an app adapter export), while
//! libraries and tests do not require `main`. The checks parse the entry module
//! before the command runs so a missing executable entry never falls through to
//! a synthesized empty native binary.

use std::fs;
use std::path::PathBuf;

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_pkg::{EntryKind, Manifest};
use slime_syntax::ast::{ExprKind, Item, ItemKind, Literal};
use slime_syntax::{parse_with_edition, Edition};

use crate::args::{BuildTarget, Command};

struct EntryInfo {
    display: String,
    pkg_dir: Option<PathBuf>,
    pkg_name: Option<String>,
    kind: EntryKind,
    explicit_bin: bool,
    source: String,
    parse_errors: bool,
    has_main: bool,
    has_tests: bool,
    has_app_exports: bool,
}

fn scan_module(module: &slime_syntax::ast::Module) -> (bool, bool, bool) {
    let mut has_main = false;
    let mut has_tests = false;
    let mut init = false;
    let mut step = false;
    for item in &module.items {
        match &item.kind {
            ItemKind::Fn(f) => {
                if f.name.name == "main" {
                    has_main = true;
                }
                check_app_exports(item, f, &mut init, &mut step);
            }
            ItemKind::Test(_) => has_tests = true,
            _ => {}
        }
    }
    (has_main, has_tests, init && step)
}

fn check_app_exports(item: &Item, f: &slime_syntax::ast::FnItem, init: &mut bool, step: &mut bool) {
    for attr in &item.attrs {
        if attr.name.name != "export" {
            continue;
        }
        let explicit = attr.args.first().and_then(|arg| match &arg.value.kind {
            ExprKind::Literal(Literal::String(s)) => Some(s.as_str()),
            ExprKind::Literal(Literal::RawString { value, .. }) => Some(value.as_str()),
            _ => None,
        });
        let symbol = explicit.unwrap_or(f.name.name.as_str());
        if symbol == "slime_app_init" {
            *init = true;
        } else if symbol == "slime_app_step" {
            *step = true;
        }
    }
}

fn resolve_entry(file: &str) -> Option<EntryInfo> {
    if let Some(pkg_dir) = crate::commands::resolve_package_dir(file) {
        let manifest = Manifest::load(&pkg_dir.join("slime.toml")).ok()?;
        let path = manifest.primary_entry(&pkg_dir)?;
        let kind = manifest.entry_kind(&path);
        let source = fs::read_to_string(&path).ok()?;
        let edition = Manifest::source_edition(&path).ok()?;
        let parsed = parse_with_edition(FileId(0), &source, edition);
        let (has_main, has_tests, has_app_exports) = scan_module(&parsed.module);
        let display = path
            .strip_prefix(&pkg_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        return Some(EntryInfo {
            display,
            pkg_dir: Some(pkg_dir),
            pkg_name: manifest.package.as_ref().map(|pkg| pkg.name.clone()),
            kind,
            explicit_bin: !manifest.bins.is_empty(),
            source,
            parse_errors: parsed.diagnostics.has_errors(),
            has_main,
            has_tests,
            has_app_exports,
        });
    }
    let path = PathBuf::from(file);
    let source = fs::read_to_string(&path).ok()?;
    let edition = Manifest::source_edition(&path).unwrap_or(Edition::V05);
    let parsed = parse_with_edition(FileId(0), &source, edition);
    let (has_main, has_tests, has_app_exports) = scan_module(&parsed.module);
    Some(EntryInfo {
        display: file.to_owned(),
        pkg_dir: None,
        pkg_name: None,
        kind: EntryKind::Executable,
        explicit_bin: true,
        source,
        parse_errors: parsed.diagnostics.has_errors(),
        has_main,
        has_tests,
        has_app_exports,
    })
}

fn missing_main_detail(info: &EntryInfo) -> String {
    match &info.pkg_name {
        Some(name) => format!(
            "missing `main` in executable entry `{}` for package `{name}`",
            info.display
        ),
        None => format!("missing `main` in executable `{}`", info.display),
    }
}

fn missing_main_help() -> &'static str {
    "add `fn main() -> i32 { 0 }`, export an app with `@export(\"slime_app_init\")` and `@export(\"slime_app_step\")`, or declare a library and build with `--lib`"
}

fn emit_check_error(info: &EntryInfo, detail: String, help: &str, json: bool) -> Result<i32, String> {
    let mut sources = SourceMap::new();
    sources.add_file(info.display.clone(), info.source.clone());
    let diag = Diagnostic::error(detail)
        .with_code("E0201")
        .with_help(help.to_owned());
    let report = crate::commands::render_mapped_diags(&sources, &[diag], json);
    if json {
        println!("{report}");
    } else {
        eprint!("{report}");
    }
    Ok(1)
}

fn check_precheck(file: &str, json: bool) -> Option<Result<i32, String>> {
    let info = resolve_entry(file)?;
    if info.pkg_dir.is_none() || info.parse_errors || info.kind != EntryKind::Executable {
        return None;
    }
    if info.has_main || info.has_app_exports {
        return None;
    }
    if !info.explicit_bin && info.has_tests {
        return None;
    }
    Some(emit_check_error(
        &info,
        missing_main_detail(&info),
        missing_main_help(),
        json,
    ))
}

fn run_precheck(file: &str, func: Option<&str>) -> Option<Result<i32, String>> {
    if func.is_some() {
        return None;
    }
    let info = resolve_entry(file)?;
    if info.pkg_dir.is_none() || info.parse_errors || info.has_main {
        return None;
    }
    let detail = if info.kind == EntryKind::Executable {
        format!("{}; pass `--fn <name>` to run a specific function", missing_main_detail(&info))
    } else {
        format!(
            "package `{}` is a library/test target with no `main`; pass `--fn <name>` to run a function",
            info.pkg_name.as_deref().unwrap_or(&info.display)
        )
    };
    Some(Err(detail))
}

fn test_precheck(file: &str) -> Option<Result<i32, String>> {
    let info = resolve_entry(file)?;
    if info.pkg_dir.is_none() || info.parse_errors || info.kind != EntryKind::Executable {
        return None;
    }
    if info.has_main || info.has_app_exports {
        return None;
    }
    if !info.explicit_bin && info.has_tests {
        return None;
    }
    Some(Err(format!(
        "{}; add `fn main() -> i32` or declare the tests under `[lib]` or `[[test]]`",
        missing_main_detail(&info)
    )))
}

fn build_precheck(file: &str, target: BuildTarget, lib: bool, window: bool) -> Option<Result<i32, String>> {
    let native_executable =
        matches!(target, BuildTarget::Native | BuildTarget::WindowsX86_64Msvc) && !lib && !window;
    if !native_executable {
        return None;
    }
    let info = resolve_entry(file)?;
    if info.parse_errors || info.has_main {
        return None;
    }
    if info
        .pkg_dir
        .as_ref()
        .is_some_and(|dir| dir.join("src/cli_main.c").is_file())
    {
        return None;
    }
    let message = match info.kind {
        EntryKind::Library => format!(
            "{}; package `{}` is a library target, build it with `--lib`",
            missing_main_detail(&info),
            info.pkg_name.as_deref().unwrap_or(&info.display)
        ),
        EntryKind::Test => format!(
            "{}; package `{}` is a test target, run `slime test` or add `fn main() -> i32`",
            missing_main_detail(&info),
            info.pkg_name.as_deref().unwrap_or(&info.display)
        ),
        EntryKind::Executable => format!(
            "{}; add `fn main() -> i32 {{ 0 }}`, build a library with `--lib`, or link a native window app with `--window`",
            missing_main_detail(&info)
        ),
    };
    Some(Err(message))
}

/// Return an early outcome when an entry contract is violated; `None` lets the
/// command run normally.
pub(crate) fn precheck(cmd: &Command) -> Option<Result<i32, String>> {
    match cmd {
        Command::Check {
            watch: false,
            file,
            json,
            ..
        } => check_precheck(file, *json),
        Command::Run { file, func, .. } => run_precheck(file, func.as_deref()),
        Command::Test {
            file, watch: false, ..
        } => test_precheck(file),
        Command::Build {
            file,
            target,
            lib,
            window,
            ..
        } => build_precheck(file, *target, *lib, *window),
        _ => None,
    }
}
