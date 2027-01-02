//! `slime check` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"check"##,
    about: r##"Parse, resolve, and type-check source or package"##,
    help: &[
        HelpBlock { order: 21, text: r##"  check <file|pkg> [--locked] [--offline] [--watch [--stdin]] [--verify-contracts] [--gpu-target PROFILE] [--bounds] [--json]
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
        OptionSpec { flags: &[r##"--target-triple"##], value: Some(r##"TRIPLE"##), help: r##"Check target conditions against a P08 target id, triple, or alias"## },
        OptionSpec { flags: &[r##"--gpu-target"##], value: Some(r##"PROFILE"##), help: r##"Check @gpu/@cpu_gpu functions against legacy|portable|metal profile"## },
        OptionSpec { flags: &[r##"--verify-contracts"##], value: None, help: r##"Run C05 contract proof ladder on functions after type-checking"## },
        OptionSpec { flags: &[r##"--bounds"##], value: None, help: r##"Run K02 static WCET, stack, allocation, and step bounds verification"## },
        OptionSpec { flags: &[r##"--bounds-chip"##], value: Some(r##"CHIP"##), help: r##"Chip model for --bounds (cortex-m4|mps2-an386|fe310|sifive_e)"## },
        OptionSpec { flags: &[r##"--bounds-entry"##], value: Some(r##"FN"##), help: r##"Root function for --bounds (defaults to step, main, or public roots)"## },
        OptionSpec { flags: &[r##"--max-stack"##], value: Some(r##"BYTES"##), help: r##"Fail --bounds when worst-case stack exceeds BYTES"## },
        OptionSpec { flags: &[r##"--max-alloc"##], value: Some(r##"BYTES"##), help: r##"Fail --bounds when worst-case heap allocation exceeds BYTES"## },
        OptionSpec { flags: &[r##"--max-steps"##], value: Some(r##"N"##), help: r##"Fail --bounds when worst-case MIR steps exceed N"## },
        OptionSpec { flags: &[r##"--max-time-ns"##], value: Some(r##"NS"##), help: r##"Fail --bounds when worst-case chip time exceeds NS"## },
        OptionSpec { flags: &[r##"--no-alloc"##], value: None, help: r##"Forbid all reachable heap allocations during --bounds"## },
        OptionSpec { flags: &[r##"--stack-usage"##], value: Some(r##"FILE"##), help: r##"Validate machine stack frames from a Clang -fstack-usage (.su) file"## },
        OptionSpec { flags: &[r##"--features"##], value: Some(r##"LIST"##), help: r##"Comma-separated additive package features to enable"## },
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

fn resolve_bounds_chip(name: Option<&str>) -> Result<slime_mir::bounds::ChipModel, String> {
    match name.unwrap_or("cortex-m4") {
        "cortex-m4" | "cortex-m4-25mhz" | "mps2-an386" | "thumbv7em-none-eabihf" => {
            Ok(slime_mir::bounds::ChipModel::cortex_m4_25mhz())
        }
        "fe310" | "fe310-rv32imac-16mhz" | "sifive_e" | "riscv32-unknown-none-elf" => {
            Ok(slime_mir::bounds::ChipModel::fe310_rv32imac_16mhz())
        }
        other => Err(format!(
            "unknown `--bounds-chip` `{other}` (expected cortex-m4|mps2-an386|fe310|sifive_e)"
        )),
    }
}

type BoundsCheckOutput = (
    Vec<slime_mir::bounds::BoundReport>,
    Option<slime_mir::bounds::MachineStackReport>,
    Vec<Diagnostic>,
);

fn check_mir_bounds(
    mir: &slime_mir::Module,
    args: &CheckArgs,
) -> Result<BoundsCheckOutput, String> {
    let chip = resolve_bounds_chip(args.bounds_chip.as_deref())?;
    let mut cfg = slime_mir::bounds::BoundConfig::for_chip(chip);
    cfg.alloc_policy = if args.no_alloc {
        slime_mir::bounds::AllocPolicy::ForbidAll
    } else {
        slime_mir::bounds::AllocPolicy::BoundKnown
    };
    cfg.stack_limit_bytes = args.max_stack;
    cfg.alloc_limit_bytes = args.max_alloc;
    cfg.step_limit = args.max_steps;
    cfg.time_limit_ns = args.max_time_ns;

    let root = if let Some(entry) = args.bounds_entry.as_deref() {
        Some(
            mir.func_by_name(entry)
                .ok_or_else(|| format!("`--bounds-entry` function `{entry}` not found"))?
                .id,
        )
    } else if let Some(step) = mir.func_by_name("step") {
        Some(step.id)
    } else {
        mir.func_by_name("main").map(|f| f.id)
    };

    let reports = match root {
        Some(fid) => match slime_mir::bounds::analyze_function(mir, fid, &cfg) {
            Ok(r) => vec![r],
            Err(diags) => return Ok((Vec::new(), None, mir_diags_to_diagnostics(diags))),
        },
        None => match slime_mir::bounds::analyze_module(mir, &cfg) {
            Ok(rs) => rs,
            Err(diags) => return Ok((Vec::new(), None, mir_diags_to_diagnostics(diags))),
        },
    };

    let machine_stack = if let Some(su_path) = args.stack_usage.as_deref() {
        let su_text = fs::read_to_string(su_path)
            .map_err(|e| format!("failed to read `--stack-usage` file `{su_path}`: {e}"))?;
        let fid = root
            .or_else(|| reports.first().map(|r| r.func))
            .ok_or_else(|| "`--stack-usage` requires an analyzable root function".to_owned())?;
        match slime_mir::bounds::verify_machine_stack_su(mir, fid, &su_text, &chip) {
            Ok(rep) => {
                if let Some(limit) = args.max_stack {
                    if rep.stack_bytes > limit {
                        return Ok((
                            reports,
                            Some(rep.clone()),
                            vec![Diagnostic::error(format!(
                                "machine stack bound {} B exceeds limit {limit} B",
                                rep.stack_bytes
                            ))
                            .with_code("E_BOUND_LIMIT_EXCEEDED")],
                        ));
                    }
                }
                Some(rep)
            }
            Err(diags) => return Ok((reports, None, mir_diags_to_diagnostics(diags))),
        }
    } else {
        None
    };

    Ok((reports, machine_stack, Vec::new()))
}

fn format_bounds_json(
    mir: &slime_mir::Module,
    reports: &[slime_mir::bounds::BoundReport],
    machine_stack: Option<&slime_mir::bounds::MachineStackReport>,
) -> String {
    let items: Vec<String> = reports
        .iter()
        .map(|r| {
            let chain: Vec<String> = r
                .stack_call_chain
                .iter()
                .map(|fid| {
                    let name = mir
                        .functions
                        .get(fid.index())
                        .map_or("?", |f| f.name.as_str());
                    format!("\"{}\"", json_escape(name))
                })
                .collect();
            format!(
                "{{\"func\":\"{}\",\"chip\":\"{}\",\"steps\":{},\"stack_bytes\":{},\"self_frame_bytes\":{},\"alloc_bytes\":{},\"is_allocation_free\":{},\"chip_cycles\":{},\"chip_time_ns\":{},\"stack_call_chain\":[{}]}}",
                json_escape(&r.func_name),
                json_escape(r.chip_name),
                r.steps,
                r.stack_bytes,
                r.self_frame_bytes,
                r.alloc_bytes,
                r.is_allocation_free,
                r.chip_cycles,
                r.chip_time_ns,
                chain.join(","),
            )
        })
        .collect();
    let su_json = match machine_stack {
        Some(ms) => {
            let chain: Vec<String> = ms
                .call_chain
                .iter()
                .map(|n| format!("\"{}\"", json_escape(n)))
                .collect();
            format!(
                "{{\"stack_bytes\":{},\"interrupt_frame_bytes\":{},\"call_chain\":[{}]}}",
                ms.stack_bytes,
                ms.interrupt_frame_bytes,
                chain.join(","),
            )
        }
        None => "null".to_owned(),
    };
    format!(
        "{{\"ok\":true,\"bounds\":[{}],\"machine_stack\":{su_json}}}",
        items.join(",")
    )
}

fn format_bounds_human(
    reports: &[slime_mir::bounds::BoundReport],
    machine_stack: Option<&slime_mir::bounds::MachineStackReport>,
) -> String {
    let mut out = String::new();
    for r in reports {
        out.push_str(&format!(
            "bounds ok: {} on {} (steps={}, stack={} B, alloc={} B, cycles={}, time={} ns, no_alloc={})\n",
            r.func_name,
            r.chip_name,
            r.steps,
            r.stack_bytes,
            r.alloc_bytes,
            r.chip_cycles,
            r.chip_time_ns,
            r.is_allocation_free,
        ));
    }
    if let Some(ms) = machine_stack {
        out.push_str(&format!(
            "machine stack ok: {} B (interrupt={} B, chain={})\n",
            ms.stack_bytes,
            ms.interrupt_frame_bytes,
            ms.call_chain.join(" -> "),
        ));
    }
    out
}

fn verify_file_contracts(path: &str, source: &str) -> Result<Vec<Diagnostic>, String> {
    let fns = slime_verify::list_functions(source)?;
    let cfg = slime_verify::LadderConfig::default();
    let mut diags = Vec::new();
    for name in fns {
        let report = slime_verify::verify_function_source(source, &name, Some(path), None, &cfg)?;
        match report.verdict {
            slime_verify::Verdict::Proved { .. } => {}
            slime_verify::Verdict::Counterexample { ref detail, .. } => {
                diags.push(Diagnostic::error(format!(
                    "contract refuted for `{name}`: {detail}"
                )));
            }
            other => {
                diags.push(Diagnostic::error(format!(
                    "contract verification incomplete for `{name}`: {other:?}"
                )));
            }
        }
    }
    Ok(diags)
}

fn check_single_file_backend(
    file: &str,
    source: &str,
    edition: slime_pkg::Edition,
    backend: slime_mir::BackendKind,
    profile: BuildProfile,
    target_ctx: Option<slime_syntax::targets::TargetContext>,
    gpu_target: Option<slime_mir::GpuTargetProfile>,
) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    sources.add_file(file, source.to_owned());
    let (hir, check) = match match target_ctx {
        Some(ctx) => {
            let width = if ctx.profile.pointer_width == 32 {
                slime_check::PointerWidth::W32
            } else {
                slime_check::PointerWidth::W64
            };
            slime_lower::compile_source_with_target_context(source, width, edition, Some(ctx))
        }
        None => slime_lower::compile_source_with_edition(source, edition),
    } {
        Ok(pair) => pair,
        Err(diags) => return diags,
    };
    let stem = module_stem(file);
    let mut mir = match slime_lower::lower_to_mir_with_profile(&stem, &hir, &check, profile) {
        Ok(m) => m,
        Err(diags) => return diags,
    };
    if let Some(gpu_profile) = gpu_target {
        if let Err(diags) = slime_lower::verify_mir_for_gpu_target(&mut mir, gpu_profile) {
            return diags;
        }
    }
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

fn cmd_check_with_mode(args: &CheckArgs) -> Result<i32, String> {
    let CheckArgs {
        file,
        locked,
        offline,
        json,
        grouped,
        target,
        target_triple,
        gpu_target,
        verify_contracts,
        features,
        release,
        ..
    } = args;
    let file = file.as_str();
    let (locked, offline, json, grouped, release, verify_contracts) =
        (*locked, *offline, *json, *grouped, *release, *verify_contracts);
    let target = target.as_deref();
    let target_triple = target_triple.as_deref();
    let gpu_profile = gpu_target
        .as_deref()
        .map(resolve_gpu_target_profile)
        .transpose()?;
    let features = features.as_slice();
    let (mut target_kind, mut backend_kind) = resolve_check_backend(target)?;
    let mut condition_target_id = target_triple;
    if let Some(raw) = target_triple {
        let profile = slime_syntax::targets::lookup_target_profile(raw)
            .ok_or_else(|| format!("unknown target profile `{raw}`"))?;
        condition_target_id = Some(profile.id);
        if target.is_none() && profile.kind() == slime_syntax::targets::TargetKindName::Web {
            target_kind = TargetKind::Web;
            backend_kind = slime_mir::BackendKind::LlvmWasm32;
        }
    }
    let profile = if release { BuildProfile::Release } else { BuildProfile::Dev };
    let check_backend = target.is_some() || target_triple.is_some() || !features.is_empty() || release;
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
        return match slime_pkg::check_package_with_target_and_features(
            &pkg_dir,
            &opts,
            condition_target_id,
            features,
            &mut sources,
        ) {
            Ok(mut pkg) => {
                let mut check = PackageCheck::new(&pkg);
                if let Some(gp) = gpu_profile {
                    if let Err(diags) = slime_lower::verify_mir_for_gpu_target(&mut pkg.mir, gp) {
                        if json && grouped {
                            let digest = pkg_snapshot_digest(&pkg_dir);
                            let next = format!("slime fix {file} --plan --json");
                            println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&diags, &sources, digest.as_deref(), Some(&next)));
                        } else if json {
                            println!("{}", render_mapped_diags(&sources, &diags, true));
                        } else {
                            eprint!("{}", render_mapped_diags(&sources, &diags, false));
                        }
                        return Ok(1);
                    }
                }
                if verify_contracts {
                    if let Some(entry_path) = pkg
                        .graph
                        .packages
                        .get(&pkg.graph.root_name)
                        .map(|p| &p.entry_file)
                    {
                        let entry_src = std::fs::read_to_string(entry_path)
                            .map_err(|e| format!("failed to read `{}`: {e}", entry_path.display()))?;
                        let vdiags = verify_file_contracts(&entry_path.display().to_string(), &entry_src)?;
                        if !vdiags.is_empty() {
                            if json && grouped {
                                let digest = pkg_snapshot_digest(&pkg_dir);
                                let next = format!("slime verify-contracts check {}", entry_path.display());
                                println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&vdiags, &sources, digest.as_deref(), Some(&next)));
                            } else if json {
                                println!("{}", render_mapped_diags(&sources, &vdiags, true));
                            } else {
                                eprint!("{}", render_mapped_diags(&sources, &vdiags, false));
                            }
                            return Ok(1);
                        }
                    }
                }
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
                if args.bounds {
                    let (reports, machine_stack, bdiags) = check_mir_bounds(&pkg.mir, args)?;
                    if !bdiags.is_empty() {
                        if json && grouped {
                            let digest = pkg_snapshot_digest(&pkg_dir);
                            println!("{}", slime_diagnostics::render_diagnostics_grouped_json(&bdiags, &sources, digest.as_deref(), Some("fix bounds violation")));
                        } else if json {
                            println!("{}", render_mapped_diags(&sources, &bdiags, true));
                        } else {
                            eprint!("{}", render_mapped_diags(&sources, &bdiags, false));
                        }
                        return Ok(1);
                    }
                    if json {
                        println!("{}", format_bounds_json(&pkg.mir, &reports, machine_stack.as_ref()));
                    } else {
                        print!("{}", format_bounds_human(&reports, machine_stack.as_ref()));
                    }
                    return Ok(0);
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
    let target_ctx = if target_triple.is_some() || !features.is_empty() {
        let prof = match condition_target_id {
            Some(id) => slime_syntax::targets::lookup_target_profile(id)
                .ok_or_else(|| format!("unknown target profile `{id}`"))?,
            None if target_kind == TargetKind::Web => {
                slime_syntax::targets::lookup_target_profile("wasm32-browser")
                    .expect("wasm32-browser exists")
            }
            None => slime_syntax::targets::host_target_profile(),
        };
        Some(slime_syntax::targets::TargetContext::from_profile(
            prof,
            features.iter().cloned().collect(),
        ))
    } else {
        None
    };
    if json && grouped {
        let mut db = SlimeDb::new();
        let rep = db.set_file_with_edition(file, &source, target_kind, edition);
        let mut diags = db.diagnostics(rep.file);
        if (check_backend || gpu_profile.is_some()) && (target_ctx.is_some() || !diags.iter().any(Diagnostic::is_error)) {
            diags = check_single_file_backend(
                file,
                &source,
                edition,
                backend_kind,
                profile,
                target_ctx.clone(),
                gpu_profile,
            );
        }
        if verify_contracts && !diags.iter().any(Diagnostic::is_error) {
            diags.extend(verify_file_contracts(file, &source)?);
        }
        if args.bounds && !diags.iter().any(Diagnostic::is_error) {
            let (hir, check) = slime_lower::compile_source_with_edition(&source, edition)
                .map_err(|ds| render_diags(file, &source, &ds, false))?;
            let stem = module_stem(file);
            let mir = slime_lower::lower_to_mir_with_profile(&stem, &hir, &check, profile)
                .map_err(|ds| render_diags(file, &source, &ds, false))?;
            let (_, _, bdiags) = check_mir_bounds(&mir, args)?;
            diags.extend(bdiags);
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
    let mut diags = if target_ctx.is_some() || gpu_profile.is_some() {
        check_single_file_backend(file, &source, edition, backend_kind, profile, target_ctx, gpu_profile)
    } else {
        let mut diags = SlimeDb::check_once(file, &source, target_kind, edition);
        if check_backend && !diags.iter().any(Diagnostic::is_error) {
            diags.extend(check_single_file_backend(file, &source, edition, backend_kind, profile, None, None));
        }
        diags
    };
    if verify_contracts && !diags.iter().any(Diagnostic::is_error) {
        diags.extend(verify_file_contracts(file, &source)?);
    }
    if args.bounds && !diags.iter().any(Diagnostic::is_error) {
        let (hir, check) = slime_lower::compile_source_with_edition(&source, edition)
            .map_err(|ds| render_diags(file, &source, &ds, false))?;
        let stem = module_stem(file);
        let mir = slime_lower::lower_to_mir_with_profile(&stem, &hir, &check, profile)
            .map_err(|ds| render_diags(file, &source, &ds, false))?;
        let (reports, machine_stack, bdiags) = check_mir_bounds(&mir, args)?;
        if bdiags.is_empty() {
            if json {
                println!("{}", format_bounds_json(&mir, &reports, machine_stack.as_ref()));
            } else {
                print!("{}", format_bounds_human(&reports, machine_stack.as_ref()));
            }
            return Ok(0);
        }
        diags.extend(bdiags);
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
    target_triple: Option<String>,
    gpu_target: Option<String>,
    verify_contracts: bool,
    bounds: bool,
    bounds_chip: Option<String>,
    bounds_entry: Option<String>,
    max_stack: Option<u64>,
    max_alloc: Option<u64>,
    max_steps: Option<u64>,
    max_time_ns: Option<u64>,
    no_alloc: bool,
    stack_usage: Option<String>,
    features: Vec<String>,
    release: bool,
}

fn parse_u64_opt(args: &[String], i: &mut usize, flag: &str) -> Result<u64, String> {
    *i += 1;
    let raw = args
        .get(*i)
        .ok_or_else(|| format!("missing value after `{flag}`"))?;
    raw.parse::<u64>()
        .map_err(|_| format!("invalid `{flag}` value `{raw}`"))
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
    let mut target_triple = None;
    let mut gpu_target = None;
    let mut verify_contracts = false;
    let mut bounds = false;
    let mut bounds_chip = None;
    let mut bounds_entry = None;
    let mut max_stack = None;
    let mut max_alloc = None;
    let mut max_steps = None;
    let mut max_time_ns = None;
    let mut no_alloc = false;
    let mut stack_usage = None;
    let mut features = Vec::new();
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
            "--verify-contracts" => verify_contracts = true,
            "--bounds" => bounds = true,
            "--no-alloc" => no_alloc = true,
            "--bounds-chip" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--bounds-chip`".to_owned())?;
                let _ = resolve_bounds_chip(Some(val))?;
                bounds_chip = Some(val.clone());
            }
            "--bounds-entry" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--bounds-entry`".to_owned())?;
                bounds_entry = Some(val.clone());
            }
            "--max-stack" => max_stack = Some(parse_u64_opt(args, &mut i, "--max-stack")?),
            "--max-alloc" => max_alloc = Some(parse_u64_opt(args, &mut i, "--max-alloc")?),
            "--max-steps" => max_steps = Some(parse_u64_opt(args, &mut i, "--max-steps")?),
            "--max-time-ns" => max_time_ns = Some(parse_u64_opt(args, &mut i, "--max-time-ns")?),
            "--stack-usage" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--stack-usage`".to_owned())?;
                stack_usage = Some(val.clone());
            }
            "--gpu-target" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--gpu-target`".to_owned())?;
                let _ = resolve_gpu_target_profile(val)?;
                gpu_target = Some(val.clone());
            }
            "--target" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--target`".to_owned())?;
                let _ = resolve_check_backend(Some(val))?;
                target = Some(val.clone());
            }
            "--target-triple" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--target-triple`".to_owned())?;
                if slime_syntax::targets::lookup_target_profile(val).is_none() {
                    return Err(format!("unknown target profile `{val}`"));
                }
                target_triple = Some(val.clone());
            }
            "--features" => {
                i += 1;
                let val = args.get(i).ok_or_else(|| "missing value after `--features`".to_owned())?;
                parse_feature_list(val, &mut features)?;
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
        watch, stdin, locked, offline, json, grouped, target, target_triple, gpu_target, verify_contracts,
        bounds, bounds_chip, bounds_entry, max_stack, max_alloc, max_steps, max_time_ns, no_alloc, stack_usage,
        features, release,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let parsed = parse_check(args).map_err(CliError::usage)?;
    if parsed.watch {
        crate::test_watch::check(&parsed.file, parsed.locked, parsed.offline, parsed.json, parsed.stdin)
            .map_err(CliError::runtime)
    } else {
        cmd_check_with_mode(&parsed).map_err(CliError::runtime)
    }
}
