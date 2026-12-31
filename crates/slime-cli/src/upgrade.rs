//! Package upgrade checks:
//! - Two-path contract diff: `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`
//! - Single-path v0.4 readiness audit: `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]`

mod history;
mod journal;
mod proposal;
mod replay;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_diagnostics::{FileId, Severity, SourceMap};
use slime_interop::diff_size_reports;
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, BuildProfile};
use slime_pkg::{
    compare_upgrade_with_checks, compile_package_with_sources, CompilePkgOptions, Manifest,
    TargetKind, UpgradeReport,
};
use slime_syntax::ast::{
    Block, ElseBranch, Expr, ExprKind, GenericArg, Item, ItemKind, Stmt, StmtKind, TypeExpr,
    TypeKind, Visibility,
};
use slime_syntax::{parse_with_edition, Edition};

use crate::cartridge::load_size_report_any;
use crate::commands::json_escape;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub(crate) enum UpgradeArgs {
    Restore {
        path: PathBuf,
        id: String,
        json: bool,
    },
    Diff {
        old: PathBuf,
        new: PathBuf,
        consumers: Vec<PathBuf>,
        history: Option<PathBuf>,
        action: proposal::Action,
        repin: bool,
        json: bool,
    },
    Audit {
        path: PathBuf,
        baseline: Option<PathBuf>,
        json: bool,
    },
}

struct AuditFinding {
    severity: &'static str,
    kind: &'static str,
    location: String,
    message: String,
    suggestion: String,
}

struct AuditDiag {
    code: String,
    location: String,
    message: String,
}

struct SizeDelta {
    baseline_path: String,
    before_raw: u64,
    after_raw: u64,
    delta_raw: i64,
    before_gzip: Option<u64>,
    after_gzip: Option<u64>,
    delta_gzip: Option<i64>,
}

struct AuditReport {
    path: String,
    kind: &'static str,
    compatible: bool,
    diagnostics: Vec<AuditDiag>,
    findings: Vec<AuditFinding>,
    size_delta: Option<SizeDelta>,
}

impl UpgradeArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter();
        let mut paths = Vec::new();
        let mut consumers = Vec::new();
        let mut baseline = None;
        let mut history = None;
        let mut action = proposal::Action::default();
        let mut restore = None;
        let mut repin = false;
        let mut json = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--repin" => repin = true,
                "--plan" => action.plan = true,
                "--apply" => action.apply = true,
                "--edition" if !action.migrate => {
                    if args.next().map(String::as_str) != Some("0.5") {
                        return Err("expected --edition 0.5".into());
                    }
                    action.migrate = true;
                }
                "--restore" if restore.is_none() => {
                    restore = Some(args.next().ok_or("expected a restore digest")?.clone());
                }
                "--history" if history.is_none() => {
                    history = Some(PathBuf::from(
                        args.next()
                            .filter(|s| !s.starts_with('-'))
                            .ok_or("expected JSONL path after --history")?,
                    ));
                }
                "--json" => json = true,
                "--consumer" => {
                    let path = args
                        .next()
                        .filter(|path| !path.starts_with('-'))
                        .ok_or("expected a package directory after --consumer")?;
                    consumers.push(PathBuf::from(path));
                }
                "--baseline" => {
                    let path = args
                        .next()
                        .filter(|path| !path.starts_with('-'))
                        .ok_or("expected a baseline .wasm path after --baseline")?;
                    baseline = Some(PathBuf::from(path));
                }
                option if option.starts_with('-') => {
                    return Err(format!("unknown upgrade-diff option `{option}`"))
                }
                path => paths.push(PathBuf::from(path)),
            }
        }
        if let Some(id) = restore {
            if paths.len() != 1
                || action.requested()
                || history.is_some()
                || baseline.is_some()
                || repin
                || !consumers.is_empty()
            {
                return Err("expected upgrade-diff CONSUMER --restore DIGEST [--json]".into());
            }
            return Ok(Self::Restore {
                path: paths.remove(0),
                id,
                json,
            });
        }
        if action.requested()
            && (paths.len() != 2 || consumers.len() != 1 || repin || (action.apply && action.plan))
        {
            return Err("preview or apply one direct path upgrade with OLD NEW --consumer DIR [--plan | --apply] [--edition 0.5]".into());
        }
        match paths.len() {
            1 => {
                if history.is_some() || repin || !consumers.is_empty() {
                    return Err(
                        "consumer replay requires two paths: upgrade-diff OLD NEW"
                            .to_owned(),
                    );
                }
                Ok(Self::Audit {
                    path: paths.remove(0),
                    baseline,
                    json,
                })
            }
            2 => {
                if baseline.is_some() {
                    return Err(
                        "`--baseline` applies to single-path audits: upgrade-diff <path> --baseline OLD.wasm"
                            .to_owned(),
                    );
                }
                let [old, new] = paths.try_into().expect("checked len == 2");
                Ok(Self::Diff {
                    old,
                    new,
                    consumers,
                    history,
                    action,
                    repin,
                    json,
                })
            }
            _ => Err(
                "expected `upgrade-diff <path> [--baseline OLD.wasm] [--json]` or `upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`"
                    .to_owned(),
            ),
        }
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        match self {
            Self::Restore { path, id, json } => journal::restore(&path, &id, json),
            Self::Diff {
                old,
                new,
                consumers,
                history,
                action,
                repin,
                json,
            } => run_contract_diff(
                &old,
                &new,
                &consumers,
                history.as_deref(),
                action,
                repin,
                json,
            ),
            Self::Audit {
                path,
                baseline,
                json,
            } => run_single_audit(&path, baseline.as_deref(), json),
        }
    }
}

fn run_contract_diff(
    old: &Path,
    new: &Path,
    consumers: &[PathBuf],
    history: Option<&Path>,
    action: proposal::Action,
    repin: bool,
    json: bool,
) -> Result<i32, String> {
    let dependency = Manifest::load(&old.join("slime.toml"))?
        .package
        .ok_or("expected package")?
        .name;
    let mut checks = replay::Checks::new(history)?;
    let mut plan = proposal::Proposal::default();
    let report = compare_upgrade_with_checks(old, new, consumers, repin, |a, b| {
        if action.requested() && a.graph.root_name != dependency {
            let proposed = plan.preview(a, b, &dependency, action.migrate)?;
            checks.check(a, &proposed, &dependency, true)
        } else {
            checks.check(a, b, &dependency, false)
        }
    })?;
    let proof = checks.finish()?.to_compact();
    let proposal = plan
        .finish(action.apply && !report.breaking())?
        .to_compact();
    if json {
        println!("{}", as_json(&report, &proof, &proposal));
    } else {
        println!("{} {} → {}", report.name, report.from, report.to);
        println!("  replay {proof}");
        if action.requested() {
            println!("  upgrade {proposal}");
        }
        let source_delta = report.source_bytes_after as i64 - report.source_bytes_before as i64;
        println!(
            "  size (source bytes): {} → {} ({source_delta:+} B)",
            report.source_bytes_before, report.source_bytes_after
        );
        if report.native_bytes_before > 0 || report.native_bytes_after > 0 {
            let native_delta = report.native_bytes_after as i64 - report.native_bytes_before as i64;
            println!(
                "  size (native bytes): {} → {} ({native_delta:+} B)",
                report.native_bytes_before, report.native_bytes_after
            );
        }
        if report.license_before != report.license_after {
            println!(
                "  license: {} → {}",
                report.license_before.as_deref().unwrap_or("none"),
                report.license_after.as_deref().unwrap_or("none")
            );
        }
        if report.host_tools_before != report.host_tools_after {
            println!(
                "  host_tools: [{}] → [{}]",
                report.host_tools_before.join(", "),
                report.host_tools_after.join(", ")
            );
        }
        if report.links_before != report.links_after {
            println!(
                "  links: [{}] → [{}]",
                report.links_before.join(", "),
                report.links_after.join(", ")
            );
        }
        if report.changes.is_empty() {
            println!("No public contract changes.");
        }
        for change in &report.changes {
            println!(
                "  [{}] {} {} {}  {} → {}",
                change.target.as_str(),
                if change.breaking {
                    "breaking"
                } else {
                    "compatible"
                },
                change.item,
                change.aspect,
                change.before.as_deref().unwrap_or("absent"),
                change.after.as_deref().unwrap_or("absent")
            );
        }
        for consumer in &report.consumers {
            println!(
                "  [{}] consumer {} {}",
                consumer.target.as_str(),
                consumer.name,
                if consumer.errors.is_empty() {
                    "builds"
                } else {
                    "failed"
                }
            );
            for error in &consumer.errors {
                println!("    {error}");
            }
        }
    }
    Ok(if report.breaking() { 3 } else { 0 })
}

struct AuditInputs {
    kind: &'static str,
    entry_file: PathBuf,
    pkg_dir: Option<PathBuf>,
    source_files: Vec<PathBuf>,
}

fn run_single_audit(path: &Path, baseline: Option<&Path>, json: bool) -> Result<i32, String> {
    if !path.exists() {
        return Err(format!("path `{}` does not exist", path.display()));
    }

    let inputs = resolve_audit_inputs(path)?;
    let (diagnostics, mir_opt) =
        check_compatibility(&inputs.entry_file, inputs.pkg_dir.as_deref())?;
    let compatible = diagnostics.is_empty();

    let mut findings = Vec::new();
    for file in &inputs.source_files {
        let source = fs::read_to_string(file)
            .map_err(|e| format!("failed to read `{}`: {e}", file.display()))?;
        let label = file.to_string_lossy().replace('\\', "/");
        audit_source_ast(
            &label,
            &source,
            Manifest::source_edition(file)?,
            &mut findings,
        );
    }

    let size_delta = match (baseline, mir_opt.as_ref()) {
        (Some(base_path), Some(mir)) => Some(compute_wasm_delta(mir, base_path)?),
        _ => None,
    };

    let report = AuditReport {
        path: path.to_string_lossy().replace('\\', "/"),
        kind: inputs.kind,
        compatible,
        diagnostics,
        findings,
        size_delta,
    };

    if json {
        println!("{}", audit_as_json(&report));
    } else {
        print!("{}", audit_as_human(&report));
    }
    Ok(if report.compatible { 0 } else { 3 })
}

fn resolve_audit_inputs(path: &Path) -> Result<AuditInputs, String> {
    if path.is_dir() && path.join("slime.toml").is_file() {
        let manifest = Manifest::load(&path.join("slime.toml"))?;
        let entry_file = manifest
            .primary_entry(path)
            .ok_or_else(|| format!("package `{}` has no entry file", path.display()))?;
        let mut source_files = Vec::new();
        collect_pkg_slime_files(path, &mut source_files);
        source_files.sort();
        return Ok(AuditInputs {
            kind: "package",
            entry_file,
            pkg_dir: Some(path.to_path_buf()),
            source_files,
        });
    }
    if path.file_name().and_then(|n| n.to_str()) == Some("slime.toml") && path.is_file() {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        return resolve_audit_inputs(dir);
    }
    if path.is_file() {
        return Ok(AuditInputs {
            kind: "file",
            entry_file: path.to_path_buf(),
            pkg_dir: None,
            source_files: vec![path.to_path_buf()],
        });
    }
    Err(format!(
        "expected a `.slime` file or package directory containing `slime.toml`: `{}`",
        path.display()
    ))
}

fn collect_pkg_slime_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| matches!(n, "target" | ".git" | "node_modules" | "dist"))
            {
                continue;
            }
            collect_pkg_slime_files(&path, out);
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("slime") {
            out.push(path);
        }
    }
}

fn check_compatibility(
    entry_file: &Path,
    pkg_dir: Option<&Path>,
) -> Result<(Vec<AuditDiag>, Option<slime_mir::Module>), String> {
    if let Some(dir) = pkg_dir {
        let opts = CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Dev,
            locked: false,
            offline: true,
            ..Default::default()
        };
        let mut sources = SourceMap::new();
        return match compile_package_with_sources(dir, &opts, &mut sources) {
            Ok(pkg) => Ok((Vec::new(), Some(pkg.mir))),
            Err(diags) => Ok((collect_error_diags(&sources, &diags), None)),
        };
    }

    let source = fs::read_to_string(entry_file)
        .map_err(|e| format!("failed to read `{}`: {e}", entry_file.display()))?;
    let label = entry_file.to_string_lossy().to_string();
    let stem = entry_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module")
        .replace('-', "_");
    let mut sources = SourceMap::new();
    sources.add_file(&label, &source);
    match compile_to_mir_for_target_with_edition(
        &stem,
        &source,
        BuildProfile::Dev,
        TargetKind::Native.pointer_width(),
        Manifest::source_edition(entry_file)?,
    ) {
        Ok(mut mir) => match slime_lower::verify_mir(&mut mir) {
            Ok(()) => Ok((Vec::new(), Some(mir))),
            Err(diags) => Ok((collect_error_diags(&sources, &diags), None)),
        },
        Err(diags) => Ok((collect_error_diags(&sources, &diags), None)),
    }
}

fn collect_error_diags(
    sources: &SourceMap,
    diags: &[slime_diagnostics::Diagnostic],
) -> Vec<AuditDiag> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| {
            let location = d
                .primary_span()
                .and_then(|sp| sources.locate(sp))
                .map(|(f, start, _)| format!("{}:{}:{}", f.name(), start.line, start.column))
                .unwrap_or_else(|| "-".to_owned());
            AuditDiag {
                code: d
                    .code
                    .map(|c| c.as_str().to_owned())
                    .unwrap_or_else(|| "ERROR".to_owned()),
                location,
                message: d.message.clone(),
            }
        })
        .collect()
}

#[derive(Default)]
struct AstAuditState {
    uses_id_handle: bool,
    table_elems: BTreeSet<String>,
    has_export: bool,
    has_no_alloc_export: bool,
    has_host_io_needs: bool,
    private_exports: Vec<String>,
}

fn audit_source_ast(
    file_label: &str,
    source: &str,
    edition: Edition,
    findings: &mut Vec<AuditFinding>,
) {
    let parsed = parse_with_edition(FileId(0), source, edition);
    let mut state = AstAuditState::default();
    let mut unknown_attrs = Vec::new();
    for attr in &parsed.module.attrs {
        let name = attr.name.name.as_str();
        if !KNOWN_ATTRS.contains(&name) {
            unknown_attrs.push(format!("!{name}"));
        }
    }
    for item in &parsed.module.items {
        visit_item(item, &mut state, &mut unknown_attrs);
    }

    for (code, msg) in parsed
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.code.is_some_and(|c| c.as_str() == "E0008"))
        .map(|d| ("E0008", d.message.clone()))
    {
        findings.push(AuditFinding {
            severity: "warning",
            kind: "legacy-syntax",
            location: file_label.to_owned(),
            message: format!("{code}: {msg}"),
            suggestion:
                "Replace `::` with `.` for module paths, associated functions, and enum variants."
                    .to_owned(),
        });
    }

    for attr in unknown_attrs {
        findings.push(AuditFinding {
            severity: "warning",
            kind: "unknown-attr",
            location: file_label.to_owned(),
            message: format!("unrecognized attribute `@{attr}`"),
            suggestion: "Remove or update deprecated attributes (see `slime explain E0209`)."
                .to_owned(),
        });
    }

    if !state.table_elems.is_empty() && !state.uses_id_handle {
        let elems = state.table_elems.into_iter().collect::<Vec<_>>().join(", ");
        findings.push(AuditFinding {
            severity: "suggestion",
            kind: "columns-candidate",
            location: file_label.to_owned(),
            message: format!("`table<{elems}>` is used without referencing `Id<...>` handles in this file."),
            suggestion: "Consider v0.4 handle-free `columns<T>` (with `.project(...)` views) to drop slot-map/generation arrays and enable bitmask-compacted `retain_mut`.".to_owned(),
        });
    }

    for name in state.private_exports {
        findings.push(AuditFinding {
            severity: "suggestion",
            kind: "export-visibility",
            location: file_label.to_owned(),
            message: format!("`@export` function `{name}` is not marked `pub`."),
            suggestion: "Mark exported cartridge entry points `pub fn` for explicit contract visibility across multi-host targets.".to_owned(),
        });
    }

    if state.has_export {
        findings.push(AuditFinding {
            severity: "suggestion",
            kind: "cartridge-targets",
            location: file_label.to_owned(),
            message: "Exports detected: eligible for v0.4 multi-host engine cartridges.".to_owned(),
            suggestion:
                "Build with `slime build --lib --target web|c|swift|rust|windows-x86_64-msvc`."
                    .to_owned(),
        });
    }
    if state.has_no_alloc_export && !state.has_host_io_needs {
        findings.push(AuditFinding {
            severity: "suggestion",
            kind: "audio-cartridge-targets",
            location: file_label.to_owned(),
            message: "Pure `@no_alloc` `@export` entry point detected.".to_owned(),
            suggestion: "Eligible for real-time audio targets: `slime build --lib --target web-worklet` and `--target clap`.".to_owned(),
        });
    }
}

const KNOWN_ATTRS: &[&str] = &[
    "copy",
    "world",
    "step",
    "render",
    "params",
    "no_alloc",
    "binding",
    "uniform",
    "gpu",
    "export",
    "location",
    "builtin",
    "storage",
    "workgroup_size",
    "budget",
    "derive",
];

fn visit_item(item: &Item, state: &mut AstAuditState, unknown_attrs: &mut Vec<String>) {
    let mut is_export = false;
    let mut is_no_alloc = false;
    for attr in &item.attrs {
        let name = attr.name.name.as_str();
        if !KNOWN_ATTRS.contains(&name) {
            unknown_attrs.push(name.to_owned());
        }
        if name == "export" {
            is_export = true;
        }
        if name == "no_alloc" {
            is_no_alloc = true;
        }
    }
    match &item.kind {
        ItemKind::Fn(f) => {
            if is_export {
                state.has_export = true;
                if matches!(item.vis, Visibility::Private) {
                    state.private_exports.push(f.name.name.clone());
                }
                if is_no_alloc {
                    state.has_no_alloc_export = true;
                }
            }
            if let Some(needs) = &f.needs {
                for cap in &needs.capabilities {
                    let cap_name = cap
                        .segments
                        .last()
                        .map(|s| s.ident.name.as_str())
                        .unwrap_or("");
                    if matches!(cap_name, "Gpu" | "Fs" | "Net" | "Window" | "Input") {
                        state.has_host_io_needs = true;
                    }
                }
            }
            for p in &f.params {
                if let Some(ty) = &p.ty {
                    visit_type(ty, state);
                }
                if let Some(def) = &p.default {
                    visit_expr(def, state);
                }
            }
            if let Some(ret) = &f.ret {
                visit_type(ret, state);
            }
            if let Some(body) = &f.body {
                visit_block(body, state, unknown_attrs);
            }
        }
        ItemKind::Struct(s) => match &s.body {
            slime_syntax::ast::StructBody::Named(fields) => {
                for field in fields {
                    visit_type(&field.ty, state);
                    if let Some(def) = &field.default {
                        visit_expr(def, state);
                    }
                }
            }
            slime_syntax::ast::StructBody::Tuple(fields) => {
                for field in fields {
                    visit_type(&field.ty, state);
                }
            }
            slime_syntax::ast::StructBody::Unit => {}
        },
        ItemKind::Enum(e) => {
            for v in &e.variants {
                match &v.kind {
                    slime_syntax::ast::EnumVariantKind::Tuple(fields) => {
                        for f in fields {
                            visit_type(&f.ty, state);
                        }
                    }
                    slime_syntax::ast::EnumVariantKind::Struct(fields) => {
                        for f in fields {
                            visit_type(&f.ty, state);
                        }
                    }
                    slime_syntax::ast::EnumVariantKind::Unit => {}
                }
            }
        }
        ItemKind::TypeAlias(t) => {
            if let Some(ty) = &t.ty {
                visit_type(ty, state);
            }
        }
        ItemKind::Const(c) => {
            visit_type(&c.ty, state);
            if let Some(val) = &c.value {
                visit_expr(val, state);
            }
        }
        ItemKind::Impl(im) => {
            visit_type(&im.target, state);
            for child in &im.items {
                visit_item(child, state, unknown_attrs);
            }
        }
        ItemKind::Trait(t) => {
            for child in &t.items {
                visit_item(child, state, unknown_attrs);
            }
        }
        ItemKind::Capability(c) => {
            for child in &c.items {
                visit_item(child, state, unknown_attrs);
            }
        }
        ItemKind::Extern(e) => {
            for child in &e.items {
                visit_item(child, state, unknown_attrs);
            }
        }
        ItemKind::Mod(m) => {
            if let Some(body) = &m.body {
                for child in body {
                    visit_item(child, state, unknown_attrs);
                }
            }
        }
        ItemKind::Test(t) => visit_block(&t.body, state, unknown_attrs),
        ItemKind::Use(_) | ItemKind::Error(_) => {}
    }
}

fn visit_type(ty: &TypeExpr, state: &mut AstAuditState) {
    match &ty.kind {
        TypeKind::Path(path) => {
            for seg in &path.segments {
                match seg.ident.name.as_str() {
                    "Id" => state.uses_id_handle = true,
                    "table" => {
                        let elem = seg
                            .generics
                            .first()
                            .and_then(|g| match g {
                                GenericArg::Type(t) => type_label(t),
                                GenericArg::Const(_) => None,
                            })
                            .unwrap_or_else(|| "T".to_owned());
                        state.table_elems.insert(elem);
                    }
                    _ => {}
                }
                for g in &seg.generics {
                    if let GenericArg::Type(inner) = g {
                        visit_type(inner, state);
                    }
                }
            }
        }
        TypeKind::Tuple(elems) => {
            for e in elems {
                visit_type(e, state);
            }
        }
        TypeKind::Array { elem, .. } | TypeKind::Slice(elem) => visit_type(elem, state),
        TypeKind::Fn { params, ret, .. } => {
            for p in params {
                visit_type(&p.ty, state);
            }
            if let Some(r) = ret {
                visit_type(r, state);
            }
        }
        TypeKind::Refined { base, .. } => visit_type(base, state),
        TypeKind::Attributed { inner, .. } => visit_type(inner, state),
        TypeKind::Infer | TypeKind::Error => {}
    }
}

fn type_label(ty: &TypeExpr) -> Option<String> {
    if let TypeKind::Path(p) = &ty.kind {
        return p.segments.last().map(|s| s.ident.name.clone());
    }
    None
}

fn visit_block(block: &Block, state: &mut AstAuditState, unknown_attrs: &mut Vec<String>) {
    for stmt in &block.stmts {
        visit_stmt(stmt, state, unknown_attrs);
    }
    if let Some(tail) = &block.tail {
        visit_expr(tail, state);
    }
}

fn visit_stmt(stmt: &Stmt, state: &mut AstAuditState, unknown_attrs: &mut Vec<String>) {
    match &stmt.kind {
        StmtKind::Let {
            ty,
            init,
            else_branch,
            ..
        } => {
            if let Some(t) = ty {
                visit_type(t, state);
            }
            visit_expr(init, state);
            if let Some(eb) = else_branch {
                visit_block(eb, state, unknown_attrs);
            }
        }
        StmtKind::Assign { target, value, .. } => {
            visit_expr(target, state);
            visit_expr(value, state);
        }
        StmtKind::WorkgroupVar { ty, .. } => visit_type(ty, state),
        StmtKind::Expr { expr, .. } => visit_expr(expr, state),
        StmtKind::Defer { body } | StmtKind::ErrDefer { body } => visit_expr(body, state),
        StmtKind::Item(item) => visit_item(item, state, unknown_attrs),
        StmtKind::Empty => {}
    }
}

fn visit_expr(expr: &Expr, state: &mut AstAuditState) {
    match &expr.kind {
        ExprKind::Path(p) => {
            if p.segments.iter().any(|s| s.ident.name == "Id") {
                state.uses_id_handle = true;
            }
        }
        ExprKind::TypeApply { expr: base, args } => {
            if matches!(&base.kind, ExprKind::Path(p) if p.segments.last().is_some_and(|s| s.ident.name == "table"))
            {
                let elem = args
                    .first()
                    .and_then(|g| match g {
                        GenericArg::Type(t) => type_label(t),
                        GenericArg::Const(_) => None,
                    })
                    .unwrap_or_else(|| "T".to_owned());
                state.table_elems.insert(elem);
            }
            visit_expr(base, state);
            for a in args {
                if let GenericArg::Type(t) = a {
                    visit_type(t, state);
                }
            }
        }
        ExprKind::MethodCall {
            base, method, args, ..
        } => {
            if matches!(
                method.name.as_str(),
                "try_insert" | "pair_mut" | "for_each_pair_id_mut" | "retain_id_mut"
            ) {
                // Generational handle APIs signal identity-tracked table usage.
                state.uses_id_handle = true;
            }
            visit_expr(base, state);
            for a in args {
                visit_expr(&a.value, state);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            visit_expr(callee, state);
            for a in args {
                visit_expr(&a.value, state);
            }
        }
        ExprKind::EnumShorthand {
            args: Some(args), ..
        } => {
            for a in args {
                visit_expr(&a.value, state);
            }
        }
        ExprKind::Tuple(xs) | ExprKind::Array(xs) => {
            for x in xs {
                visit_expr(x, state);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            visit_expr(value, state);
            visit_expr(count, state);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                visit_expr(&e.key, state);
                visit_expr(&e.value, state);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    visit_expr(v, state);
                }
            }
            if let Some(r) = rest {
                visit_expr(r, state);
            }
        }
        ExprKind::Unary { expr: inner, .. } | ExprKind::Try { expr: inner } => {
            visit_expr(inner, state);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            visit_expr(lhs, state);
            visit_expr(rhs, state);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                visit_expr(s, state);
            }
            if let Some(e) = end {
                visit_expr(e, state);
            }
        }
        ExprKind::Field { base, .. } => visit_expr(base, state),
        ExprKind::Index { base, index } => {
            visit_expr(base, state);
            visit_expr(index, state);
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => {
            let mut ignored = Vec::new();
            visit_block(b, state, &mut ignored);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            visit_expr(cond, state);
            let mut ignored = Vec::new();
            visit_block(then_branch, state, &mut ignored);
            match else_branch {
                Some(ElseBranch::Block(b)) => visit_block(b, state, &mut ignored),
                Some(ElseBranch::If(e)) => visit_expr(e, state),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            visit_expr(scrutinee, state);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    visit_expr(g, state);
                }
                visit_expr(&arm.body, state);
            }
        }
        ExprKind::For { iter, body, .. } => {
            visit_expr(iter, state);
            let mut ignored = Vec::new();
            visit_block(body, state, &mut ignored);
        }
        ExprKind::While { cond, body, .. } => {
            visit_expr(cond, state);
            let mut ignored = Vec::new();
            visit_block(body, state, &mut ignored);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                visit_expr(v, state);
            }
        }
        ExprKind::Yield { value } => visit_expr(value, state),
        ExprKind::Assert { cond, message } => {
            visit_expr(cond, state);
            if let Some(m) = message {
                visit_expr(m, state);
            }
        }
        ExprKind::Closure { body, .. } => visit_expr(body, state),
        ExprKind::Provide { providers, body } => {
            for p in providers {
                visit_expr(p, state);
            }
            let mut ignored = Vec::new();
            visit_block(body, state, &mut ignored);
        }
        ExprKind::FieldProject { base, .. } => visit_expr(base, state),
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_syntax::ast::FormatPart::Expr { expr, .. } = part {
                    visit_expr(expr, state);
                }
            }
        }
        ExprKind::ComptimeFor { body, .. } => {
            let mut ignored = Vec::new();
            visit_block(body, state, &mut ignored);
        }
        ExprKind::When {
            then_branch,
            else_branch,
            ..
        } => {
            let mut ignored = Vec::new();
            visit_block(then_branch, state, &mut ignored);
            if let Some(other) = else_branch {
                visit_expr(other, state);
            }
        }
        ExprKind::Literal(_)
        | ExprKind::EnumShorthand { args: None, .. }
        | ExprKind::Continue { .. }
        | ExprKind::Error => {}
    }
}

fn compute_wasm_delta(mir: &slime_mir::Module, baseline_path: &Path) -> Result<SizeDelta, String> {
    let base_rep = load_size_report_any(baseline_path)?;
    let wasm_exports: Vec<String> = mir
        .functions
        .iter()
        .filter(|f| f.gpu_stage.is_none() && f.needs.is_empty() && !f.name.starts_with("__test_"))
        .map(|f| f.name.clone())
        .collect();
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        strip_wasm: true,
        profile: slime_mir::BuildProfile::Release,
        wasm_exports,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).map_err(|e| e.to_string())?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_wasm = std::env::temp_dir().join(format!(
        "slime_upgrade_diff_{}_{nanos}_{seq}.wasm",
        std::process::id()
    ));
    let res = slime_llvm::driver::compile_wasm_with_symbols(
        &emitted.llvm_ir,
        &tmp_wasm,
        &opts,
        false,
        None,
    )
    .map_err(|e| e.to_string())
    .and_then(|_| load_size_report_any(&tmp_wasm));
    let _ = fs::remove_file(&tmp_wasm);
    let cur_rep = res?;
    let diff = diff_size_reports(&base_rep, &cur_rep);
    Ok(SizeDelta {
        baseline_path: baseline_path.to_string_lossy().replace('\\', "/"),
        before_raw: diff.old_raw_bytes,
        after_raw: diff.new_raw_bytes,
        delta_raw: diff.raw_delta_bytes,
        before_gzip: diff.old_gzip_bytes,
        after_gzip: diff.new_gzip_bytes,
        delta_gzip: diff.gzip_delta_bytes,
    })
}

fn audit_as_human(report: &AuditReport) -> String {
    let status = if report.compatible {
        "compatible"
    } else {
        "incompatible"
    };
    let mut out = format!(
        "Audit {} ({}): {status} ({} error(s), {} finding(s))\n",
        report.path,
        report.kind,
        report.diagnostics.len(),
        report.findings.len()
    );
    for d in &report.diagnostics {
        out.push_str(&format!(
            "  [error] {} ({}) {}\n",
            d.code, d.location, d.message
        ));
    }
    for f in &report.findings {
        out.push_str(&format!(
            "  [{}] {} ({}) {}\n    -> {}\n",
            f.severity, f.kind, f.location, f.message, f.suggestion
        ));
    }
    if let Some(sd) = &report.size_delta {
        let gzip = match (sd.before_gzip, sd.after_gzip, sd.delta_gzip) {
            (Some(b), Some(a), Some(d)) => format!(", gzip {b} B -> {a} B ({d:+} B)"),
            _ => String::new(),
        };
        out.push_str(&format!(
            "  [size] baseline {}: raw {} B -> {} B ({:+} B){gzip}\n",
            sd.baseline_path, sd.before_raw, sd.after_raw, sd.delta_raw
        ));
    }
    out
}

fn audit_as_json(report: &AuditReport) -> String {
    let diags = report
        .diagnostics
        .iter()
        .map(|d| {
            format!(
                r#"{{"code":{},"location":{},"message":{}}}"#,
                quote(&d.code),
                quote(&d.location),
                quote(&d.message)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let findings = report
        .findings
        .iter()
        .map(|f| {
            format!(
                r#"{{"severity":{},"kind":{},"location":{},"message":{},"suggestion":{}}}"#,
                quote(f.severity),
                quote(f.kind),
                quote(&f.location),
                quote(&f.message),
                quote(&f.suggestion)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let size_json = match &report.size_delta {
        Some(sd) => {
            let opt_u64 =
                |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_else(|| "null".into());
            let opt_i64 =
                |v: Option<i64>| v.map(|n| n.to_string()).unwrap_or_else(|| "null".into());
            format!(
                r#"{{"baseline":{},"before_raw_bytes":{},"after_raw_bytes":{},"delta_raw_bytes":{},"before_gzip_bytes":{},"after_gzip_bytes":{},"delta_gzip_bytes":{}}}"#,
                quote(&sd.baseline_path),
                sd.before_raw,
                sd.after_raw,
                sd.delta_raw,
                opt_u64(sd.before_gzip),
                opt_u64(sd.after_gzip),
                opt_i64(sd.delta_gzip)
            )
        }
        None => "null".into(),
    };
    format!(
        r#"{{"schema_version":1,"mode":"audit","path":{},"kind":{},"compatible":{},"diagnostics":[{diags}],"findings":[{findings}],"size_delta":{size_json}}}"#,
        quote(&report.path),
        quote(report.kind),
        report.compatible
    )
}

fn quote(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

fn as_json(report: &UpgradeReport, proof: &str, proposal: &str) -> String {
    let optional = |s: &Option<String>| s.as_deref().map(quote).unwrap_or_else(|| "null".into());
    let changes = report
        .changes
        .iter()
        .map(|c| {
            format!(
                r#"{{"target":"{}","item":{},"aspect":{},"before":{},"after":{},"breaking":{}}}"#,
                c.target.as_str(),
                quote(&c.item),
                quote(c.aspect),
                optional(&c.before),
                optional(&c.after),
                c.breaking
            )
        })
        .collect::<Vec<_>>();
    let consumers = report
        .consumers
        .iter()
        .map(|c| {
            let errors = c
                .errors
                .iter()
                .map(|error| quote(error))
                .collect::<Vec<_>>();
            format!(
                r#"{{"target":"{}","name":{},"errors":[{}]}}"#,
                c.target.as_str(),
                quote(&c.name),
                errors.join(",")
            )
        })
        .collect::<Vec<_>>();
    let list_json = |items: &[String]| items.iter().map(|s| quote(s)).collect::<Vec<_>>().join(",");
    let source_delta = report.source_bytes_after as i64 - report.source_bytes_before as i64;
    let native_delta = report.native_bytes_after as i64 - report.native_bytes_before as i64;
    format!(
        r#"{{"schema_version":1,"name":{},"from":{},"to":{},"breaking":{},"size_delta":{{"source_bytes_before":{},"source_bytes_after":{},"source_bytes_delta":{source_delta},"native_bytes_before":{},"native_bytes_after":{},"native_bytes_delta":{native_delta}}},"license_before":{},"license_after":{},"host_tools_before":[{}],"host_tools_after":[{}],"links_before":[{}],"links_after":[{}],"changes":[{}],"consumers":[{}],"replay":{proof},"proposal":{proposal}}}"#,
        quote(&report.name),
        quote(&report.from),
        quote(&report.to),
        report.breaking(),
        report.source_bytes_before,
        report.source_bytes_after,
        report.native_bytes_before,
        report.native_bytes_after,
        optional(&report.license_before),
        optional(&report.license_after),
        list_json(&report.host_tools_before),
        list_json(&report.host_tools_after),
        list_json(&report.links_before),
        list_json(&report.links_after),
        changes.join(","),
        consumers.join(",")
    )
}
