//! Entry-contract checks for commands that need a stricter contract than the
//! shared compile check (`run` requires `main`; native `build` rejects an
//! implicit test-only entry) and for `slime package` before it stages an
//! output directory.
//!
//! One-shot and watch `check`/`test` compile paths enforce the shared
//! `EntryContract::CheckOrTest` contract directly from the lowered package
//! graph inside `slime-pkg::compile_package_with_sources` and
//! `compile_package_tracking_calls`. This module reuses the same lowered
//! `EntryFacts` so all commands agree on `main`, app-adapter exports,
//! inline/file-module tests, and `src/cli_main.c` entries.

use std::fs;
use std::path::PathBuf;

use slime_lower::BuildProfile;
use slime_pkg::{CompilePkgOptions, EntryContract, EntryFacts, EntryKind, Manifest, TargetKind};
use slime_syntax::ast::{ExprKind, Item, ItemKind, Literal};
use slime_syntax::{parse_with_edition, Edition};
use slime_diagnostics::{FileId, SourceMap};

use crate::args::{BuildTarget, Command};

#[derive(Clone, Debug)]
struct Info {
    display: String,
    pkg_name: Option<String>,
    pkg_dir: Option<PathBuf>,
    parse_errors: bool,
    facts: EntryFacts,
}

fn scan_items(
    items: &[Item],
    top_level: bool,
    facts: &mut EntryFacts,
    app_init: &mut bool,
    app_step: &mut bool,
) {
    for item in items {
        match &item.kind {
            ItemKind::Fn(f) => {
                if top_level && f.name.name == "main" {
                    facts.has_main = true;
                }
                check_app_exports(item, f, facts, app_init, app_step);
            }
            ItemKind::Test(_) => facts.has_tests = true,
            ItemKind::Mod(module) => {
                if let Some(body) = &module.body {
                    scan_items(body, false, facts, app_init, app_step);
                }
            }
            _ => {}
        }
    }
}

fn check_app_exports(
    item: &Item,
    f: &slime_syntax::ast::FnItem,
    facts: &mut EntryFacts,
    app_init: &mut bool,
    app_step: &mut bool,
) {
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
            *app_init = true;
        } else if symbol == "slime_app_step" {
            *app_step = true;
        }
        if !symbol.starts_with("slime_app_") {
            facts.has_native_exports = true;
        }
    }
}

fn resolve_entry(file: &str) -> Option<Info> {
    if let Some(pkg_dir) = crate::commands::resolve_package_dir(file) {
        let manifest = Manifest::load(&pkg_dir.join("slime.toml")).ok()?;
        let path = manifest.primary_entry(&pkg_dir)?;
        let kind = manifest.entry_kind(&path);
        let source = fs::read_to_string(&path).ok()?;
        let edition = Manifest::source_edition(&path).ok()?;
        let parsed = parse_with_edition(FileId(0), &source, edition);
        let mut facts = EntryFacts {
            kind,
            explicit_bin: !manifest.bins.is_empty(),
            has_main: false,
            has_tests: false,
            has_app_exports: false,
            has_native_exports: false,
            has_cli_main: pkg_dir.join("src/cli_main.c").is_file(),
        };
        let (mut app_init, mut app_step) = (false, false);
        scan_items(
            &parsed.module.items,
            true,
            &mut facts,
            &mut app_init,
            &mut app_step,
        );
        facts.has_app_exports = app_init && app_step;
        return Some(Info {
            display: path
                .strip_prefix(&pkg_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/"),
            pkg_name: manifest.package.as_ref().map(|pkg| pkg.name.clone()),
            pkg_dir: Some(pkg_dir),
            parse_errors: parsed.diagnostics.has_errors(),
            facts,
        });
    }
    let path = PathBuf::from(file);
    let source = fs::read_to_string(&path).ok()?;
    let edition = Manifest::source_edition(&path).unwrap_or(Edition::V05);
    let parsed = parse_with_edition(FileId(0), &source, edition);
    let mut facts = EntryFacts {
        kind: EntryKind::Executable,
        explicit_bin: true,
        has_main: false,
        has_tests: false,
        has_app_exports: false,
        has_native_exports: false,
        has_cli_main: false,
    };
    let (mut app_init, mut app_step) = (false, false);
    scan_items(
        &parsed.module.items,
        true,
        &mut facts,
        &mut app_init,
        &mut app_step,
    );
    facts.has_app_exports = app_init && app_step;
    Some(Info {
        display: file.to_owned(),
        pkg_name: None,
        pkg_dir: None,
        parse_errors: parsed.diagnostics.has_errors(),
        facts,
    })
}

fn lowered_info(info: &Info, locked: bool, offline: bool) -> Option<Info> {
    let pkg_dir = info.pkg_dir.as_ref()?;
    let mut sources = SourceMap::new();
    // Release compilation does not enforce the dev check contract inside
    // compile_package_with_sources, so this inspects the lowered graph
    // without changing the command's own diagnostics.
    let opts = CompilePkgOptions {
        target: TargetKind::Native,
        profile: BuildProfile::Release,
        locked,
        offline,
        ..Default::default()
    };
    let pkg = slime_pkg::compile_package_with_sources(pkg_dir, &opts, &mut sources).ok()?;
    let root_dir = pkg
        .graph
        .packages
        .get(&pkg.graph.root_name)
        .map(|root| root.root.clone());
    Some(Info {
        display: pkg.root_entry_label(),
        pkg_name: Some(pkg.root_package_name()),
        pkg_dir: root_dir,
        parse_errors: false,
        facts: pkg.entry_facts(),
    })
}

fn invalid_facts(
    info: Info,
    contract: EntryContract,
    locked: bool,
    offline: bool,
) -> Option<Info> {
    if info.parse_errors || info.facts.satisfies(contract) {
        return None;
    }
    if info.pkg_dir.is_some() {
        let lowered = lowered_info(&info, locked, offline)?;
        if lowered.facts.satisfies(contract) {
            return None;
        }
        return Some(lowered);
    }
    Some(info)
}

fn missing_message(info: &Info, contract: EntryContract) -> String {
    info.facts
        .missing_message(info.pkg_name.as_deref(), &info.display, contract)
}

fn run_precheck(file: &str, func: Option<&str>) -> Option<Result<i32, String>> {
    if func.is_some() {
        return None;
    }
    let info = resolve_entry(file)?;
    info.pkg_dir.as_ref()?;
    let facts = invalid_facts(info, EntryContract::Run, false, false)?;
    Some(Err(missing_message(&facts, EntryContract::Run)))
}

fn build_precheck(
    file: &str,
    target: BuildTarget,
    lib: bool,
    window: bool,
    locked: bool,
    offline: bool,
) -> Option<Result<i32, String>> {
    if !matches!(target, BuildTarget::Native | BuildTarget::WindowsX86_64Msvc) || lib {
        return None;
    }
    let contract = if window {
        EntryContract::ExecutableOrApp
    } else {
        EntryContract::Executable
    };
    let info = resolve_entry(file)?;
    let facts = invalid_facts(info, contract, locked, offline)?;
    Some(Err(missing_message(&facts, contract)))
}

/// Validate `slime package` before it creates an output directory or builds a binary.
pub(crate) fn validate_package_args(args: &crate::package::PackageArgs) -> Result<(), String> {
    if args.binary.is_some() {
        return Ok(());
    }
    let contract = if args.no_window {
        EntryContract::Executable
    } else {
        EntryContract::ExecutableOrApp
    };
    let Some(info) = resolve_entry(&args.target) else {
        return Ok(());
    };
    let Some(facts) = invalid_facts(info, contract, false, false) else {
        return Ok(());
    };
    Err(missing_message(&facts, contract))
}

/// Return an early outcome when an entry contract is violated; `None` lets the
/// command run normally.
pub(crate) fn precheck(cmd: &Command) -> Option<Result<i32, String>> {
    match cmd {
        Command::Run { file, func, .. } => run_precheck(file, func.as_deref()),
        Command::Build {
            file,
            target,
            lib,
            window,
            locked,
            offline,
            ..
        } => build_precheck(file, *target, *lib, *window, *locked, *offline),
        _ => None,
    }
}
