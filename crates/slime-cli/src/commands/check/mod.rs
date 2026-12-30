//! `slime check` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"check"##,
    about: r##"Parse, resolve, and type-check source or package"##,
    help: &[
        HelpBlock { order: 21, text: r##"  check <file|pkg> [--locked] [--offline] [--watch [--stdin]] [--json]
      --watch --json --stdin emits startup, then one report per check line. EOF exits.
                                                 Parse, resolve, and type-check source or package"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--locked"##], value: None, help: r##"Enforce slime.lock verification"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Forbid network/non-local fetches"## },
        OptionSpec { flags: &[r##"--watch"##], value: None, help: r##"Follow edits and publish diagnostics"## },
        OptionSpec { flags: &[r##"--stdin"##], value: None, help: r##"Check on explicit stdin requests"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit RFC 8259 JSON diagnostics"## },
        OptionSpec { flags: &[r##"--grouped"##], value: None, help: r##"Group JSON diagnostics by shared cause"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"native|web|vm|jit"##), help: r##"Check target backend operation support"## },
        OptionSpec { flags: &[r##"--release"##], value: None, help: r##"Enforce release-profile restrictions"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "[] | diagnostics array | {ok,package,packages,diagnostics}" },
    agent: Some(AgentToolSpec {
    name: r##"slime_check"##,
    description: r##"Parse, resolve, type-check, and verify a Slime file or package."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: false,
    order: 10,
    handler: crate::mcp::tool_check,
}),
    run,
};

/// `slime check <file|pkg> [--locked] [--offline] [--json]`
/// Keep structured labels and suggestions until publication. A resident
/// check may have relocated the source since the last complete analysis.
pub(crate) struct PackageCheck {
    name: String,
    count: usize,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl PackageCheck {
    pub(crate) fn new(pkg: &slime_pkg::CompiledPackage) -> Self {
        let mut diagnostics = pkg.graph.warnings.clone();
        diagnostics.extend_from_slice(pkg.hir.diagnostics.as_slice());
        diagnostics.extend_from_slice(pkg.check.diagnostics.as_slice());
        Self {
            name: pkg.graph.root_name.clone(),
            count: pkg.graph.packages.len(),
            diagnostics,
        }
    }

    pub(crate) fn render(&self, sources: &SourceMap, json: bool) -> String {
        // Preserve the one-shot success shape used by existing clients.
        // Watch events always include a diagnostics array to clear old warnings.
        if json && self.diagnostics.is_empty() {
            return format!(
                r#"{{"ok":true,"package":"{}","packages":{}}}"#,
                json_escape(&self.name), self.count
            );
        }
        self.watch_report(sources, json)
    }

    pub(crate) fn watch_report(&self, sources: &SourceMap, json: bool) -> String {
        let diagnostics = render_mapped_diags(sources, &self.diagnostics, json);
        if !json {
            return diagnostics;
        }
        format!(
            r#"{{"ok":true,"package":"{}","packages":{},"diagnostics":{diagnostics}}}"#,
            json_escape(&self.name),
            self.count
        )
    }
}

fn stale_lockfile_warning(
    pkg_dir: &Path,
    actual: &slime_pkg::Lockfile,
    target: TargetKind,
) -> Option<Diagnostic> {
    let lock_path = pkg_dir.join("slime.lock");
    if !lock_path.is_file() {
        return None;
    }
    let expected = match slime_pkg::Lockfile::load(&lock_path) {
        Ok(lock) => lock,
        Err(err) => {
            return Some(Diagnostic::warning(format!(
                "slime.lock is invalid or unreadable ({err}); run `slime build` to refresh it"
            )));
        }
    };
    let errs = slime_pkg::verify_lockfile_for_target(actual, &expected, target).err()?;
    Some(Diagnostic::warning(format!(
        "slime.lock is out of date: {} (run `slime build` to update or `slime check --locked` to enforce)",
        errs.join("; ")
    )))
}

pub(crate) fn lockfile_update_note(lock_path: &Path, next: &slime_pkg::Lockfile) -> Option<String> {
    let next_toml = next.to_toml();
    match fs::read_to_string(lock_path) {
        Ok(prev) if prev == next_toml => None,
        Ok(_) => Some(format!("note: updated stale {}", lock_path.display())),
        Err(_) => Some(format!("note: wrote {}", lock_path.display())),
    }
}

fn pkg_snapshot_digest(pkg_dir: &Path) -> Option<String> {
    let mut db = SlimeDb::new();
    let _ = db.load_workspace(pkg_dir, TargetKind::Native).ok()?;
    let ws = db.workspace()?;
    let canon_dir = pkg_dir.canonicalize().unwrap_or_else(|_| pkg_dir.to_path_buf());
    let (_, pkg) = ws
        .packages
        .iter()
        .find(|(_, p)| p.root == canon_dir)
        .or_else(|| ws.packages.iter().next())?;
    let fid = db.file_id(&pkg.entry_file.to_string_lossy())?;
    db.snapshot_digest(fid)
}

fn resolve_check_backend(target: Option<&str>) -> Result<(TargetKind, slime_mir::BackendKind), String> {
    match target {
        None | Some("native") => Ok((TargetKind::Native, slime_mir::BackendKind::LlvmNative)),
        Some("web" | "wasm" | "wasm32") => Ok((TargetKind::Web, slime_mir::BackendKind::LlvmWasm32)),
        Some("vm") => Ok((TargetKind::Native, slime_mir::BackendKind::Vm)),
        Some("jit") => Ok((TargetKind::Native, slime_mir::BackendKind::Cranelift)),
        Some(other) => Err(format!("unknown target `{other}` (expected native|web|vm|jit)")),
    }
}

fn mir_diags_to_diagnostics(diags: Vec<slime_mir::MirDiagnostic>) -> Vec<Diagnostic> {
    diags
        .into_iter()
        .map(|d| {
            let mut diag = Diagnostic::error(d.message).with_code(d.code);
            if !d.span.is_synthetic() {
                diag = diag.with_primary(
                    slime_diagnostics::Span::new(
                        FileId(d.span.file),
                        d.span.start,
                        d.span.end,
                    ),
                    "unsupported on selected target",
                );
            }
            for note in d.notes {
                diag = diag.with_note(note);
            }
            diag
        })
        .collect()
}

fn check_single_file_backend(
    file: &str,
    source: &str,
    edition: slime_pkg::Edition,
    backend: slime_mir::BackendKind,
    profile: BuildProfile,
) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    sources.add_file(file, source.to_owned());
    let (hir, check) = match slime_lower::compile_source_with_edition(source, edition) {
        Ok(pair) => pair,
        Err(diags) => return diags,
    };
    let stem = module_stem(file);
    let mir = match slime_lower::lower_to_mir_with_profile(&stem, &hir, &check, profile) {
        Ok(m) => m,
        Err(diags) => return diags,
    };
    let mir_profile = match profile {
        BuildProfile::Dev => slime_mir::BuildProfile::Dev,
        BuildProfile::Release => slime_mir::BuildProfile::Release,
    };
    if let Err(diags) = slime_mir::ops::check_backend_support(&mir, backend, mir_profile) {
        return mir_diags_to_diagnostics(diags);
    }
    let abi_name = interop_module_name(&stem);
    let abi_res = match backend {
        slime_mir::BackendKind::LlvmWasm32 => slime_lower::lower_to_interop(&abi_name, &hir, &check),
        slime_mir::BackendKind::LlvmNative
        | slime_mir::BackendKind::Vm
        | slime_mir::BackendKind::Cranelift => slime_lower::lower_exports_to_interop(&abi_name, &hir, &check),
    };
    abi_res.err().unwrap_or_default()
}

fn cmd_check_with_mode(
    file: &str,
    locked: bool,
    offline: bool,
    json: bool,
    grouped: bool,
    target: Option<&str>,
    release: bool,
) -> Result<i32, String> {
    let (target_kind, backend_kind) = resolve_check_backend(target)?;
    let profile = if release { BuildProfile::Release } else { BuildProfile::Dev };
    let check_backend = target.is_some() || release;
    if let Some(pkg_dir) = resolve_package_dir(file) {
        let abi_exports = if target_kind == TargetKind::Web {
            AbiExports::PublicFallback
        } else {
            AbiExports::ExplicitOnly
        };
        let opts = CompilePkgOptions {
            target: target_kind,
            profile,
            locked,
            offline,
            abi_exports,
        };
        let mut sources = SourceMap::new();
        return match compile_package_with_sources(&pkg_dir, &opts, &mut sources) {
            Ok(pkg) => {
                let mut check = PackageCheck::new(&pkg);
                if check_backend {
                    let mir_profile = match profile {
                        BuildProfile::Dev => slime_mir::BuildProfile::Dev,
                        BuildProfile::Release => slime_mir::BuildProfile::Release,
                    };
                    if let Err(diags) = slime_mir::ops::check_backend_support(&pkg.mir, backend_kind, mir_profile) {
                        let mapped = mir_diags_to_diagnostics(diags);
                        if json && grouped {
                            let digest = pkg_snapshot_digest(&pkg_dir);
                            let next = format!("slime fix {file} --plan --json");
                            println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&mapped, &sources, digest.as_deref(), Some(&next)));
                        } else if json {
                            println!("{}", render_mapped_diags(&sources, &mapped, true));
                        } else {
                            eprint!("{}", render_mapped_diags(&sources, &mapped, false));
                        }
                        return Ok(1);
                    }
                }
                if !locked {
                    if let Some(warning) = stale_lockfile_warning(&pkg_dir, &pkg.lockfile, opts.target) {
                        check.diagnostics.push(warning);
                    }
                }
                let report = check.render(&sources, json);
                if json && grouped {
                    let digest = pkg_snapshot_digest(&pkg_dir);
                    let next = if check.diagnostics.iter().any(Diagnostic::is_error) {
                        format!("slime fix {file} --plan --json")
                    } else {
                        "ok".to_owned()
                    };
                    println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&check.diagnostics, &sources, digest.as_deref(), Some(&next)));
                } else if json {
                    println!("{report}");
                } else {
                    eprint!("{report}");
                    println!(
                        "ok: package `{}` ({} package(s) checked, 0 errors)",
                        pkg.graph.root_name,
                        pkg.graph.packages.len()
                    );
                }
                Ok(0)
            }
            Err(diags) => {
                if json && grouped {
                    let digest = pkg_snapshot_digest(&pkg_dir);
                    let next = format!("slime fix {file} --plan --json");
                    println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&diags, &sources, digest.as_deref(), Some(&next)));
                } else if json {
                    println!("{}", render_mapped_diags(&sources, &diags, true));
                } else {
                    eprint!("{}", render_mapped_diags(&sources, &diags, false));
                }
                Ok(1)
            }
        };
    }
    let source = read_source(file)?;
    let edition = Manifest::source_edition(Path::new(file))?;
    if json && grouped {
        let mut db = SlimeDb::new();
        let rep = db.set_file_with_edition(file, &source, target_kind, edition);
        let mut diags = db.diagnostics(rep.file);
        if check_backend && !diags.iter().any(Diagnostic::is_error) {
            diags.extend(check_single_file_backend(file, &source, edition, backend_kind, profile));
        }
        let has_errors = diags
            .iter()
            .any(|d| d.severity == slime_diagnostics::Severity::Error);
        let digest = db.snapshot_digest(rep.file);
        let next = if has_errors {
            format!("slime fix {file} --plan --json")
        } else {
            "ok".to_owned()
        };
        let mut sources = SourceMap::new();
        let _ = sources.add_file_with_id(rep.file, file, &source);
        slime_hir::register_std_sources(&mut sources);
        println!(
            "{}",
            slime_diagnostics::render_diagnostics_grouped_json(
                &diags,
                &sources,
                digest.as_deref(),
                Some(&next)
            )
        );
        return Ok(if has_errors { 1 } else { 0 });
    }
    let mut diags = SlimeDb::check_once(file, &source, target_kind, edition);
    if check_backend && !diags.iter().any(Diagnostic::is_error) {
        diags.extend(check_single_file_backend(file, &source, edition, backend_kind, profile));
    }
    let has_errors = diags
        .iter()
        .any(|d| d.severity == slime_diagnostics::Severity::Error);
    if json {
        let mut sources = SourceMap::new();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        println!("{}", render_mapped_diags(&sources, &diags, true));
    } else if !diags.is_empty() {
        eprint!("{}", render_diags(file, &source, &diags, false));
    } else {
        println!("ok: {file} (0 errors, 0 warnings)");
    }
    Ok(if has_errors { 1 } else { 0 })
}

pub(crate) fn file_diagnostics(file: &str, source: &str, edition: slime_pkg::Edition) -> (Vec<Diagnostic>, SlimeDb, FileId) {
    let mut db = SlimeDb::new();
    let report = db.set_file_with_edition(file, source, TargetKind::Native, edition);
    let mut diags = db.diagnostics(report.file);
    if let Some(hir) = db.hir(report.file) {
        slime_hir::check_unresolved_imports(hir, &mut diags);
    }
    (diags, db, report.file)
}

struct CheckArgs {
    watch: bool,
    stdin: bool,
    file: String,
    locked: bool,
    offline: bool,
    json: bool,
    grouped: bool,
    target: Option<String>,
    release: bool,
}

fn parse_check(args: &[String]) -> Result<CheckArgs, String> {
    let mut file = None;
    let mut locked = false;
    let mut offline = false;
    let mut watch = false;
    let mut stdin = false;
    let mut json = false;
    let mut grouped = false;
    let mut target = None;
    let mut release = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--watch" => watch = true,
            "--stdin" => stdin = true,
            "--json" => json = true,
            "--grouped" => grouped = true,
            "--release" => release = true,
            "--target" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--target`".to_owned())?;
                let _ = resolve_check_backend(Some(val))?;
                target = Some(val.clone());
            }
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime check`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if stdin && !(watch && json) {
        return Err("slime check --stdin requires --watch and --json".to_owned());
    }
    Ok(CheckArgs {
        file: file.ok_or_else(|| "missing <file|pkg> for `slime check`".to_owned())?,
        watch, stdin, locked, offline, json, grouped, target, release,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let parsed = parse_check(args).map_err(CliError::usage)?;
    if parsed.watch {
        crate::test_watch::check(&parsed.file, parsed.locked, parsed.offline, parsed.json, parsed.stdin)
            .map_err(CliError::runtime)
    } else {
        cmd_check_with_mode(
            &parsed.file,
            parsed.locked,
            parsed.offline,
            parsed.json,
            parsed.grouped,
            parsed.target.as_deref(),
            parsed.release,
        )
        .map_err(CliError::runtime)
    }
}
