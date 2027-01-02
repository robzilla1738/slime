//! `slime repair` single-loop repair workflow with per-step cost reporting (T09).

use std::fs;
use std::path::Path;
use std::time::Instant;

use slime_diagnostics::{Diagnostic, Severity};
use slime_gpu::device_replay::{DeviceReplayRecord, FenceOutcome};
use slime_replay::compact_ring::{recover_ring, SLMRNG01_MAGIC};
use slime_replay::multicore::{
    decode_multicore_bin, decode_native_mcr_from_paths, CoverageState, MulticoreHeader,
    RunOutcome, SLMMCR01_MAGIC, SLMMCR01_VERSION, SLMMCRR1_MAGIC,
};
use slime_replay::{
    decode_tape_bin, ReplayFidelity, RequestArchive, SLMRUN02_MAGIC, SLMRUN_MAGIC,
};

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

#[derive(Clone, Debug)]
struct RecordingFindings {
    format: &'static str,
    detail: String,
    is_failure: bool,
    trap_code: Option<String>,
    message: Option<String>,
    site_file: Option<String>,
    site_func: Option<String>,
    line: Option<u32>,
    col: Option<u32>,
    event_count: usize,
    hint: String,
}

impl RecordingFindings {
    fn to_json(&self) -> String {
        let opt_s = |v: &Option<String>| match v {
            Some(s) => format!("\"{}\"", json_escape(s)),
            None => "null".to_owned(),
        };
        let opt_u = |v: Option<u32>| match v {
            Some(n) => n.to_string(),
            None => "null".to_owned(),
        };
        format!(
            "{{\"format\":\"{}\",\"is_failure\":{},\"event_count\":{},\"trap_code\":{},\"message\":{},\"site_file\":{},\"site_func\":{},\"line\":{},\"col\":{},\"hint\":\"{}\"}}",
            self.format,
            self.is_failure,
            self.event_count,
            opt_s(&self.trap_code),
            opt_s(&self.message),
            opt_s(&self.site_file),
            opt_s(&self.site_func),
            opt_u(self.line),
            opt_u(self.col),
            json_escape(&self.hint),
        )
    }

    fn summary_tag(&self) -> String {
        let code = self.trap_code.as_deref().unwrap_or("EVENT");
        match (&self.site_file, self.line, self.col) {
            (Some(f), Some(l), Some(c)) => format!("[{code}] at {f}:{l}:{c}"),
            (Some(f), Some(l), None) => format!("[{code}] at {f}:{l}"),
            _ => format!("[{code}]"),
        }
    }
}

fn inspect_recording(rec_path: &str, rec_bytes: &[u8]) -> Result<RecordingFindings, String> {
    if rec_bytes.is_empty() {
        return Err(format!("recording `{rec_path}` is empty"));
    }
    let len = rec_bytes.len();
    if crate::portable_case::device_case::is_device_replay(rec_bytes) {
        let text = std::str::from_utf8(rec_bytes)
            .map_err(|_| format!("invalid UTF-8 in SLMDEVR1 recording `{rec_path}`"))?;
        let rec = DeviceReplayRecord::decode_json(text)
            .map_err(|e| format!("invalid SLMDEVR1 recording `{rec_path}`: {e}"))?;
        let failed = rec
            .fence_outcomes
            .iter()
            .find(|f| f.outcome != FenceOutcome::Completed);
        let is_failure = failed.is_some();
        let (trap_code, message, hint) = if let Some(f) = failed {
            (
                Some(format!("GPU_{:?}", f.outcome).to_uppercase()),
                Some(f.detail.clone()),
                format!("slime open {rec_path}"),
            )
        } else {
            (None, None, "ok".to_owned())
        };
        return Ok(RecordingFindings {
            format: "SLMDEVR1",
            detail: format!(
                "verified SLMDEVR1 ({len} bytes, backend={}, lanes={}, stages={}, checkpoints={}, fences={})",
                rec.backend.kind.as_str(),
                rec.shape.total_lanes,
                rec.plan.stages.len(),
                rec.checkpoints.len(),
                rec.fence_outcomes.len()
            ),
            is_failure,
            trap_code,
            message,
            site_file: Some(rec.graph_name),
            site_func: rec.plan.stages.first().map(|s| s.name.clone()),
            line: None,
            col: None,
            event_count: rec.fence_outcomes.len(),
            hint,
        });
    }
    if rec_bytes.starts_with(SLMRUN_MAGIC) {
        let (archive, _session, meta) = crate::v05_cli::decode_session(rec_path, rec_bytes)
            .map_err(|e| format!("invalid SLMRUN01 recording `{rec_path}`: {e}"))?;
        let Some(meta) = meta else {
            return Err(format!(
                "invalid SLMRUN01 recording `{rec_path}`: missing or corrupt metadata payload"
            ));
        };
        let trace_len = meta.events.as_ref().map_or(archive.events.len(), Vec::len);
        let site_file = meta.site_file.clone().or_else(|| {
            (!meta.file.is_empty()).then_some(meta.file.clone())
        });
        let site_func = meta.site_func.clone().or_else(|| Some(meta.func.clone()));
        let hint = if meta.is_trap {
            format!("slime query {rec_path} last-write --at crash")
        } else {
            format!("slime open {rec_path}")
        };
        return Ok(RecordingFindings {
            format: "SLMRUN01",
            detail: format!(
                "verified SLMRUN01 ({len} bytes, coverage={}, trace_events={trace_len}, caps={}, is_trap={})",
                meta.coverage,
                meta.caps.len(),
                meta.is_trap
            ),
            is_failure: meta.is_trap,
            trap_code: meta.is_trap.then_some(meta.code),
            message: meta.is_trap.then_some(meta.message),
            site_file,
            site_func,
            line: meta.is_trap.then_some(meta.line),
            col: meta.is_trap.then_some(meta.col),
            event_count: trace_len,
            hint,
        });
    }
    if rec_bytes.starts_with(SLMRUN02_MAGIC) {
        let archive = RequestArchive::decode(rec_bytes)
            .map_err(|e| format!("invalid SLMRUN02 recording `{rec_path}`: {e}"))?;
        let report = archive.reconcile();
        let bad_req = report
            .per_request
            .iter()
            .find(|(_, st)| st.as_str() != "committed");
        let is_failure = !report.complete || bad_req.is_some();
        let (trap_code, message) = if !report.complete {
            (
                Some("SLMRUN02_INCOMPLETE".to_owned()),
                Some(format!("gaps={}", report.gaps.len())),
            )
        } else if let Some((req_id, st)) = bad_req {
            (Some(st.to_uppercase()), Some(format!("request {req_id} status={st}")))
        } else {
            (None, None)
        };
        return Ok(RecordingFindings {
            format: "SLMRUN02",
            detail: format!(
                "verified SLMRUN02 ({len} bytes, events={}, complete={}, requests={})",
                archive.events.len(),
                report.complete,
                report.per_request.len()
            ),
            is_failure,
            trap_code,
            message,
            site_file: Some(archive.header.handler_fn.clone()),
            site_func: None,
            line: None,
            col: None,
            event_count: archive.events.len(),
            hint: format!("slime rewind {rec_path} --at commit"),
        });
    }
    if rec_bytes.starts_with(SLMRNG01_MAGIC) {
        let ring = recover_ring(rec_bytes)
            .map_err(|e| format!("invalid SLMRNG01 recording `{rec_path}`: {e}"))?;
        if !ring.complete || ring.corrupt_tail_bytes > 0 {
            return Err(format!(
                "corrupt or incomplete SLMRNG01 ring `{rec_path}` (complete={}, corrupt_tail_bytes={})",
                ring.complete, ring.corrupt_tail_bytes
            ));
        }
        let archive = ring.to_request_archive();
        let event_count = archive.events.len();
        let report = archive.reconcile();
        let (is_failure, trap_code, message) =
            if !report.complete || report.per_request.values().any(|s| s != "committed") {
                (
                    true,
                    Some("RING_FAILURE".to_owned()),
                    Some(format!("ring archive complete={}", report.complete)),
                )
            } else {
                (false, None, None)
            };
        return Ok(RecordingFindings {
            format: "SLMRNG01",
            detail: format!(
                "verified SLMRNG01 ({len} bytes, complete={}, events={event_count})",
                ring.complete
            ),
            is_failure,
            trap_code,
            message,
            site_file: None,
            site_func: None,
            line: None,
            col: None,
            event_count,
            hint: format!("slime open {rec_path}"),
        });
    }
    if rec_bytes.starts_with(b"SLMTAPE1") {
        let tape = decode_tape_bin(rec_bytes)
            .map_err(|e| format!("invalid SLMTAPE1 recording `{rec_path}`: {e}"))?;
        return Ok(RecordingFindings {
            format: "SLMTAPE1",
            detail: format!(
                "verified SLMTAPE1 ({len} bytes, inputs={}, assertions={})",
                tape.inputs.len(),
                tape.assertions.len()
            ),
            is_failure: false,
            trap_code: None,
            message: None,
            site_file: None,
            site_func: None,
            line: None,
            col: None,
            event_count: tape.inputs.len(),
            hint: format!("slime replay {rec_path}"),
        });
    }
    if rec_bytes.starts_with(SLMMCR01_MAGIC) {
        let archive = decode_multicore_bin(rec_bytes)
            .map_err(|e| format!("invalid SLMMCR01 recording `{rec_path}`: {e}"))?;
        let total_events = archive.total_events();
        let drops = archive.total_dropped_events();
        let trap = archive.expected_outcome.trap.as_ref();
        let is_failure = trap.is_some() || drops > 0;
        let (trap_code, message) = if let Some(t) = trap {
            (Some(format!("{:?}", t.code)), Some(t.message.clone()))
        } else if drops > 0 {
            (
                Some("MCR_DROPPED".to_owned()),
                Some(format!("{drops} dropped sync events")),
            )
        } else {
            (None, None)
        };
        return Ok(RecordingFindings {
            format: "SLMMCR01",
            detail: format!(
                "verified SLMMCR01 ({len} bytes, cores={}, events={total_events}, drops={drops})",
                archive.header.recorded_cores
            ),
            is_failure,
            trap_code,
            message,
            site_file: None,
            site_func: None,
            line: None,
            col: None,
            event_count: total_events,
            hint: format!("slime open {rec_path}"),
        });
    }
    if rec_bytes.starts_with(SLMMCRR1_MAGIC) {
        let header = MulticoreHeader {
            version: SLMMCR01_VERSION,
            build_sha256: [0; 32],
            iface_sha256: [0; 32],
            target_triple: std::env::consts::ARCH.to_owned(),
            seed: 0,
            recorded_cores: 1,
            fidelity: ReplayFidelity::Exact,
            coverage: CoverageState::Complete,
        };
        let archive = decode_native_mcr_from_paths(
            Path::new(rec_path),
            header,
            RunOutcome::new(Vec::new(), Vec::new(), None),
        )
        .map_err(|e| format!("invalid SLMMCRR1 recording `{rec_path}`: {e}"))?;
        let total_events = archive.total_events();
        let drops = archive.total_dropped_events();
        return Ok(RecordingFindings {
            format: "SLMMCRR1",
            detail: format!(
                "verified SLMMCRR1 ({len} bytes, cores={}, events={total_events}, drops={drops})",
                archive.header.recorded_cores
            ),
            is_failure: drops > 0,
            trap_code: (drops > 0).then(|| "MCR_DROPPED".to_owned()),
            message: (drops > 0).then(|| format!("{drops} dropped sync events")),
            site_file: None,
            site_func: None,
            line: None,
            col: None,
            event_count: total_events,
            hint: format!("slime open {rec_path}"),
        });
    }
    Err(format!("unrecognized recording format at `{rec_path}`"))
}

fn parse_edition_opt(ed: Option<&str>) -> Result<Option<slime_syntax::Edition>, String> {
    ed.map(slime_syntax::Edition::parse).transpose()
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let args = parse_repair(raw).map_err(CliError::usage)?;
    let target = Path::new(&args.path);
    if !target.exists() {
        return Err(CliError::runtime(format!("missing target `{}`", args.path)));
    }
    let edition = parse_edition_opt(args.edition.as_deref()).map_err(CliError::usage)?;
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

    // Step 2: optional strict recording validation + trace decoding
    let mut rec_findings: Option<RecordingFindings> = None;
    if let Some(rec_path) = &args.recording {
        let tr = Instant::now();
        let rec_bytes = fs::read(rec_path).map_err(|e| {
            CliError::runtime(format!("failed to read recording `{rec_path}`: {e}"))
        })?;
        let findings = inspect_recording(rec_path, &rec_bytes).map_err(CliError::runtime)?;
        let len = rec_bytes.len() as u64;
        steps.push(StepRecord {
            step: "inspect_recording",
            status: if findings.is_failure { "failure" } else { "ok" },
            elapsed_ms: tr.elapsed().as_secs_f64() * 1000.0,
            bytes_read: len,
            est_tokens: len.div_ceil(4),
            detail: findings.detail.clone(),
        });
        rec_findings = Some(findings);
    }

    let mut final_errors = initial_errors;
    let mut ran_apply = false;
    let mut fix_plan_json: Option<String> = None;
    let has_rec_failure = rec_findings.as_ref().is_some_and(|f| f.is_failure);

    if initial_errors > 0 || args.edition.is_some() || has_rec_failure {
        // Step 3: dry-run fix plan (no writes, no stray stdout JSON!)
        let tp = Instant::now();
        let plan_reports =
            crate::fix::fix_path_checked(&args.path, true, edition, None)
                .map_err(CliError::runtime)?;
        let planned_edits: usize = plan_reports.iter().map(|r| r.applied.len()).sum();
        let plan_remaining: usize = plan_reports.iter().map(|r| r.errors_after).sum();
        fix_plan_json = Some(crate::fix::render_json(&plan_reports, true, edition));
        let mut detail = format!(
            "planned {planned_edits} edit(s), remaining_errors={plan_remaining}"
        );
        if let Some(rf) = &rec_findings {
            if rf.is_failure {
                let msg = rf.message.as_deref().unwrap_or("");
                detail.push_str(&format!("; recording={} {msg}", rf.summary_tag()));
            }
        }
        steps.push(StepRecord {
            step: "plan_fixes",
            status: if plan_remaining == 0 && !has_rec_failure { "ok" } else { "partial" },
            elapsed_ms: tp.elapsed().as_secs_f64() * 1000.0,
            bytes_read: init_bytes,
            est_tokens: init_bytes.div_ceil(4),
            detail,
        });

        // Step 4: apply + verify loop (skipped under --dry-run or when only runtime findings exist)
        if !args.dry_run && (initial_errors > 0 || args.edition.is_some()) {
            for iter in 0..args.max_steps {
                let ta = Instant::now();
                let fix_reports =
                    crate::fix::fix_path_checked(&args.path, false, edition, None)
                        .map_err(CliError::runtime)?;
                let applied_n: usize = fix_reports.iter().map(|r| r.applied.len()).sum();
                let fix_rem: usize = fix_reports.iter().map(|r| r.errors_after).sum();
                ran_apply = true;
                steps.push(StepRecord {
                    step: "apply_fixes",
                    status: if fix_rem == 0 { "ok" } else { "partial" },
                    elapsed_ms: ta.elapsed().as_secs_f64() * 1000.0,
                    bytes_read: init_bytes,
                    est_tokens: init_bytes.div_ceil(4),
                    detail: format!("iteration {} applied {applied_n} edit(s), remaining={fix_rem}", iter + 1),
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
    let next_step = if repaired && !has_rec_failure {
        "ok".to_owned()
    } else if has_rec_failure && final_errors == 0 {
        rec_findings
            .as_ref()
            .map(|r| r.hint.clone())
            .unwrap_or_else(|| "ok".to_owned())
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
        let rec_json = rec_findings
            .as_ref()
            .map(|r| format!(",\"recording_findings\":{}", r.to_json()))
            .unwrap_or_default();
        let plan_json = fix_plan_json
            .as_ref()
            .map(|p| format!(",\"fix_plan\":{p}"))
            .unwrap_or_default();
        println!(
            "{{\"schema_version\":1,\"path\":\"{}\",\"dry_run\":{},\"repaired\":{},\"initial_errors\":{initial_errors},\"final_errors\":{final_errors},\"total_elapsed_ms\":{total_elapsed_ms:.3},\"total_est_tokens\":{total_est_tokens},\"next_step\":\"{}\",\"steps\":[{steps_json}]{rec_json}{plan_json}}}",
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
