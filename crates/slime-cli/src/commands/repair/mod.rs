//! `slime repair` single-loop repair workflow with per-step cost reporting (T09).

use std::fs;
use std::path::Path;
use std::time::Instant;

use slime_diagnostics::{Diagnostic, Severity};

use super::check::{file_diagnostics, PackageCheck};
use super::shared::{json_escape, read_source, resolve_package_dir};
use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: "repair",
    about: "Run check -> fix plan -> apply -> verify loop with per-step cost report",
    help: &[HelpBlock {
        order: 26,
        text: r#"  repair <file|pkg> [--dry-run] [--edition 0.4|0.5] [--recording PATH] [--max-steps N] [--json]
                                                 Check, plan/apply safe fixes, verify, and report step costs"#,
    }],
    options: &[
        OptionSpec { flags: &["--dry-run"], value: None, help: "Plan fixes without modifying files" },
        OptionSpec { flags: &["--edition"], value: Some("EDITION"), help: "Target edition 0.4 or 0.5" },
        OptionSpec { flags: &["--recording"], value: Some("PATH"), help: "Inspect recording/case artifact before planning" },
        OptionSpec { flags: &["--max-steps"], value: Some("N"), help: "Maximum repair iterations (default 2)" },
        OptionSpec { flags: &["--json"], value: None, help: "Emit structured JSON report with step costs" },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,path,dry_run,repaired,initial_errors,final_errors,total_elapsed_ms,total_est_tokens,next_step,steps",
    },
    agent: None,
    run,
};

struct StepRecord {
    step: &'static str,
    status: &'static str,
    elapsed_ms: f64,
    bytes_read: u64,
    est_tokens: u64,
    detail: String,
}

impl StepRecord {
    fn to_json(&self) -> String {
        format!(
            "{{\"step\":\"{}\",\"status\":\"{}\",\"elapsed_ms\":{:.3},\"bytes_read\":{},\"est_tokens\":{},\"detail\":\"{}\"}}",
            self.step,
            self.status,
            self.elapsed_ms,
            self.bytes_read,
            self.est_tokens,
            json_escape(&self.detail),
        )
    }
}

struct RepairArgs {
    path: String,
    dry_run: bool,
    edition: Option<String>,
    recording: Option<String>,
    max_steps: usize,
    json: bool,
}

fn parse_repair(args: &[String]) -> Result<RepairArgs, String> {
    let mut path = None;
    let mut dry_run = false;
    let mut edition = None;
    let mut recording = None;
    let mut max_steps = 2usize;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "--edition" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after `--edition`".to_owned())?;
                if !matches!(v.as_str(), "0.4" | "0.5") {
                    return Err(format!("invalid `--edition` `{v}` (expected 0.4 or 0.5)"));
                }
                edition = Some(v.clone());
            }
            "--recording" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after `--recording`".to_owned())?;
                if v.is_empty() {
                    return Err("`--recording` path cannot be empty".to_owned());
                }
                recording = Some(v.clone());
            }
            "--max-steps" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after `--max-steps`".to_owned())?;
                let n: usize = v
                    .parse()
                    .map_err(|_| format!("invalid `--max-steps` `{v}`"))?;
                if n == 0 {
                    return Err("`--max-steps` must be >= 1".to_owned());
                }
                max_steps = n;
            }
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime repair`"));
            }
            pos => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(RepairArgs {
        path: path.ok_or_else(|| "missing <file|pkg> for `slime repair`".to_owned())?,
        dry_run,
        edition,
        recording,
        max_steps,
        json,
    })
}

fn check_target(path: &str) -> Result<(usize, usize, u64, String), String> {
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = slime_diagnostics::SourceMap::new();
        let opts = slime_pkg::CompilePkgOptions {
            target: slime_pkg::TargetKind::Native,
            profile: slime_lower::BuildProfile::Dev,
            locked: false,
            offline: false,
            abi_exports: slime_pkg::AbiExports::ExplicitOnly,
        };
        return match slime_pkg::check_package_with_target_and_features(
            &pkg_dir,
            &opts,
            None,
            &[],
            &mut sources,
        ) {
            Ok(pkg) => {
                let checked = PackageCheck::new(&pkg);
                let errors = checked
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                let warnings = checked
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Warning)
                    .count();
                let bytes: u64 = pkg
                    .graph
                    .packages
                    .values()
                    .map(|p| p.entry_source.len() as u64)
                    .sum();
                let detail = first_diag_summary(&checked.diagnostics, errors, warnings);
                Ok((errors, warnings, bytes, detail))
            }
            Err(diags) => {
                let errors = diags.iter().filter(|d| d.severity == Severity::Error).count();
                let warnings = diags.iter().filter(|d| d.severity == Severity::Warning).count();
                let detail = first_diag_summary(&diags, errors, warnings);
                Ok((errors.max(1), warnings, 0, detail))
            }
        };
    }
    let src = read_source(path)?;
    let edition = slime_pkg::Manifest::source_edition(Path::new(path))?;
    let (diags, _, _) = file_diagnostics(path, &src, edition);
    let errors = diags.iter().filter(|d| d.severity == Severity::Error).count();
    let warnings = diags
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    let detail = first_diag_summary(&diags, errors, warnings);
    Ok((errors, warnings, src.len() as u64, detail))
}

fn first_diag_summary(diags: &[Diagnostic], errors: usize, warnings: usize) -> String {
    if let Some(d) = diags.iter().find(|d| d.severity == Severity::Error) {
        let code = d.code.map(|c| c.0).unwrap_or("ERR");
        format!("{errors} error(s), {warnings} warning(s); first: [{code}] {}", d.message)
    } else {
        format!("{errors} error(s), {warnings} warning(s)")
    }
}

fn build_fix_args(args: &RepairArgs, plan: bool) -> Vec<String> {
    let mut out = vec![args.path.clone()];
    if plan {
        out.push("--plan".to_owned());
    }
    if let Some(ed) = &args.edition {
        out.push("--edition".to_owned());
        out.push(ed.clone());
    }
    if args.json {
        out.push("--json".to_owned());
    }
    out
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let args = parse_repair(raw).map_err(CliError::usage)?;
    let target = Path::new(&args.path);
    if !target.exists() {
        return Err(CliError::runtime(format!("missing target `{}`", args.path)));
    }
    let t_total = Instant::now();
    let mut steps = Vec::new();

    // Step 1: initial check
    let t0 = Instant::now();
    let (initial_errors, _initial_warnings, init_bytes, init_detail) =
        check_target(&args.path).map_err(CliError::runtime)?;
    steps.push(StepRecord {
        step: "check_initial",
        status: if initial_errors == 0 { "ok" } else { "errors" },
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        bytes_read: init_bytes,
        est_tokens: init_bytes.div_ceil(4),
        detail: init_detail,
    });

    // Step 2: optional recording inspection
    if let Some(rec_path) = &args.recording {
        let tr = Instant::now();
        let rec_bytes = fs::read(rec_path).map_err(|e| {
            CliError::runtime(format!("failed to read recording `{rec_path}`: {e}"))
        })?;
        if rec_bytes.is_empty() {
            return Err(CliError::runtime(format!("recording `{rec_path}` is empty")));
        }
        let kind = if rec_bytes.starts_with(b"SLMDEVR1")
            || rec_bytes.windows(18).any(|w| w == b"\"magic\":\"SLMDEVR1\"")
        {
            "SLMDEVR1"
        } else if rec_bytes.starts_with(b"SLMRUN") {
            "SLMRUN"
        } else if rec_bytes.starts_with(b"SLMTAPE") {
            "SLMTAPE"
        } else if rec_bytes.starts_with(b"SLMRNG") {
            "SLMRNG"
        } else {
            return Err(CliError::runtime(format!(
                "unrecognized recording format at `{rec_path}`"
            )));
        };
        let len = rec_bytes.len() as u64;
        steps.push(StepRecord {
            step: "inspect_recording",
            status: "ok",
            elapsed_ms: tr.elapsed().as_secs_f64() * 1000.0,
            bytes_read: len,
            est_tokens: len.div_ceil(4),
            detail: format!("verified {kind} artifact ({len} bytes)"),
        });
    }

    let mut final_errors = initial_errors;
    let mut ran_apply = false;

    if initial_errors > 0 || args.edition.is_some() {
        // Step 3: dry-run fix plan (no writes)
        let tp = Instant::now();
        let plan_rc = crate::fix::FixArgs::parse(&build_fix_args(&args, true))
            .map_err(CliError::usage)?
            .run()
            .map_err(CliError::runtime)?;
        steps.push(StepRecord {
            step: "plan_fixes",
            status: if plan_rc == 0 { "ok" } else { "partial" },
            elapsed_ms: tp.elapsed().as_secs_f64() * 1000.0,
            bytes_read: init_bytes,
            est_tokens: init_bytes.div_ceil(4),
            detail: format!("fix planner exit={plan_rc}"),
        });

        // Step 4: apply + verify loop (skipped under --dry-run)
        if !args.dry_run {
            for iter in 0..args.max_steps {
                let ta = Instant::now();
                let fix_rc = crate::fix::FixArgs::parse(&build_fix_args(&args, false))
                    .map_err(CliError::usage)?
                    .run()
                    .map_err(CliError::runtime)?;
                ran_apply = true;
                steps.push(StepRecord {
                    step: "apply_fixes",
                    status: if fix_rc == 0 { "ok" } else { "partial" },
                    elapsed_ms: ta.elapsed().as_secs_f64() * 1000.0,
                    bytes_read: init_bytes,
                    est_tokens: init_bytes.div_ceil(4),
                    detail: format!("iteration {} fix exit={fix_rc}", iter + 1),
                });

                let tv = Instant::now();
                let (err_after, warn_after, vbytes, vdetail) =
                    check_target(&args.path).map_err(CliError::runtime)?;
                let progressed = err_after < final_errors;
                final_errors = err_after;
                steps.push(StepRecord {
                    step: "verify_final",
                    status: if final_errors == 0 { "ok" } else { "errors" },
                    elapsed_ms: tv.elapsed().as_secs_f64() * 1000.0,
                    bytes_read: vbytes,
                    est_tokens: vbytes.div_ceil(4),
                    detail: format!("iteration {} ({warn_after} warning(s)): {vdetail}", iter + 1),
                });
                if final_errors == 0 || !progressed {
                    break;
                }
            }
        }
    }

    let repaired = final_errors == 0 && (initial_errors == 0 || ran_apply);
    let total_elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0;
    let total_est_tokens: u64 = steps.iter().map(|s| s.est_tokens).sum();
    let next_step = if repaired {
        "ok".to_owned()
    } else if args.dry_run && initial_errors > 0 {
        format!("slime repair {}", args.path)
    } else {
        format!("slime check {} --json --grouped", args.path)
    };

    if args.json {
        let steps_json = steps
            .iter()
            .map(StepRecord::to_json)
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{{\"schema_version\":1,\"path\":\"{}\",\"dry_run\":{},\"repaired\":{},\"initial_errors\":{initial_errors},\"final_errors\":{final_errors},\"total_elapsed_ms\":{total_elapsed_ms:.3},\"total_est_tokens\":{total_est_tokens},\"next_step\":\"{}\",\"steps\":[{steps_json}]}}",
            json_escape(&args.path),
            args.dry_run,
            repaired,
            json_escape(&next_step),
        );
    } else {
        println!(
            "slime repair {}: repaired={repaired} errors {initial_errors}->{final_errors} ({total_elapsed_ms:.2} ms, ~{total_est_tokens} tokens, next={next_step})",
            args.path
        );
        for s in &steps {
            println!(
                "  [{:<7}] {:<18} {:>7.2} ms  ~{:>6} tok  {}",
                s.status, s.step, s.elapsed_ms, s.est_tokens, s.detail
            );
        }
    }
    Ok(if final_errors == 0 { 0 } else { 1 })
}
