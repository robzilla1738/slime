//! `slime observe` command: zero-code-change telemetry export, 5-view profiling,
//! planted-cause diagnosis, before/after change verification, and isolation checks (`Y05`).

use std::fs;
use std::path::Path;

use crate::cli::*;
use slime_replay::observability::{
    derive_telemetry, load_recording_archive, scan_raw_telemetry_bytes, verify_telemetry_isolation,
    ObservabilityConfig,
};
use slime_replay::profiler::{
    profile_report, verify_change, CauseKind, ProfileTrace, ProfileView,
};

use super::shared::next_arg;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"observe"##,
    about: r##"Export traces/logs/metrics, profile 5 views, and verify telemetry isolation"##,
    help: &[HelpBlock {
        order: 119,
        text: r##"  observe <export|profile|verify-isolation> <path> [OPTIONS] [--json]
                                                 Export OTLP/OpenMetrics/logs, profile 5 views, or verify isolation"##,
    }],
    options: &[
        OptionSpec { flags: &[r##"--format"##], value: Some(r##"FMT"##), help: r##"Export format: otlp|metrics|logs|chrome|summary"## },
        OptionSpec { flags: &[r##"--service"##], value: Some(r##"NAME"##), help: r##"Service name label"## },
        OptionSpec { flags: &[r##"--version"##], value: Some(r##"VER"##), help: r##"Service version label"## },
        OptionSpec { flags: &[r##"--slow-ms"##], value: Some(r##"MS"##), help: r##"Slow request threshold in ms"## },
        OptionSpec { flags: &[r##"--view"##], value: Some(r##"VIEW"##), help: r##"Profile view: all|time|alloc|cache|lock|gpu"## },
        OptionSpec { flags: &[r##"--compare"##], value: Some(r##"PATH"##), help: r##"After-change recording/trace for verification"## },
        OptionSpec { flags: &[r##"--expect-cause"##], value: Some(r##"CAUSE"##), help: r##"Expected root cause for --compare"## },
        OptionSpec { flags: &[r##"--tenant"##], value: Some(r##"ID=CANARY"##), help: r##"Tenant canary pair (repeatable)"## },
        OptionSpec { flags: &[r##"--secret"##], value: Some(r##"VAL"##), help: r##"Secret needle to forbid in telemetry (repeatable)"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"FILE"##), help: r##"Write exported output to FILE"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "workload,source,deterministic,total_wall_ns,request_count,views,suggestions",
    },
    agent: None,
    run,
};

fn load_profile_trace(path: &Path) -> Result<ProfileTrace, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    if bytes.starts_with(slime_replay::SLMRUN02_MAGIC)
        || bytes.starts_with(slime_replay::SLMRNG01_MAGIC)
    {
        let archive = load_recording_archive(&bytes)?;
        let label = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("recording");
        return Ok(ProfileTrace::from_request_archive(&archive, label));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("profile input `{}` is neither a recording nor UTF-8 JSON", path.display()))?;
    ProfileTrace::from_json(&text)
}

fn run_export(args: &[String]) -> Result<i32, CliError> {
    let mut path: Option<String> = None;
    let mut format = "summary".to_owned();
    let mut cfg = ObservabilityConfig::default();
    let mut out_path: Option<String> = None;
    let mut json_flag = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => format = next_arg(args, &mut i, "--format").map_err(CliError::usage)?,
            "--service" => cfg.service_name = next_arg(args, &mut i, "--service").map_err(CliError::usage)?,
            "--version" => cfg.service_version = next_arg(args, &mut i, "--version").map_err(CliError::usage)?,
            "--slow-ms" => {
                let raw = next_arg(args, &mut i, "--slow-ms").map_err(CliError::usage)?;
                cfg.slow_request_ms = raw
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| CliError::usage(format!("invalid `--slow-ms` `{raw}`")))?;
            }
            "--out" => out_path = Some(next_arg(args, &mut i, "--out").map_err(CliError::usage)?),
            "--json" => json_flag = true,
            f if f.starts_with('-') => {
                return Err(CliError::usage(format!("unknown option `{f}` for `slime observe export`")));
            }
            pos => {
                if path.is_some() {
                    return Err(CliError::usage(format!("unexpected extra argument `{pos}`")));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let path = path.ok_or_else(|| CliError::usage("missing <recording> for `slime observe export`"))?;
    cfg.recording_path = Some(path.clone());
    let bytes = fs::read(&path)
        .map_err(|e| CliError::runtime(format!("failed to read `{path}`: {e}")))?;
    let archive = load_recording_archive(&bytes).map_err(CliError::runtime)?;
    let telemetry = derive_telemetry(&archive, &cfg);
    let rendered = match format.as_str() {
        "otlp" => telemetry.to_otlp_json(),
        "metrics" | "openmetrics" | "prometheus" => telemetry.to_openmetrics(),
        "logs" | "jsonl" => telemetry.to_structured_logs_jsonl(),
        "chrome" => telemetry.to_chrome_trace_json(),
        "summary" => telemetry.summary_json().to_compact(),
        other => {
            return Err(CliError::usage(format!(
                "unknown `--format` `{other}` (expected otlp|metrics|logs|chrome|summary)"
            )));
        }
    };
    if let Some(out) = out_path {
        fs::write(&out, rendered.as_bytes())
            .map_err(|e| CliError::runtime(format!("failed to write `{out}`: {e}")))?;
        if json_flag {
            println!("{}", telemetry.summary_json().to_compact());
        } else {
            println!("wrote {out} ({} bytes)", rendered.len());
        }
        return Ok(0);
    }
    if json_flag && format == "summary" {
        println!("{rendered}");
    } else {
        print!("{rendered}");
        if !rendered.ends_with('\n') {
            println!();
        }
    }
    Ok(0)
}

fn run_profile(args: &[String]) -> Result<i32, CliError> {
    let mut path: Option<String> = None;
    let mut view = ProfileView::All;
    let mut compare_path: Option<String> = None;
    let mut expect_cause: Option<CauseKind> = None;
    let mut json_flag = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--view" => {
                let raw = next_arg(args, &mut i, "--view").map_err(CliError::usage)?;
                view = ProfileView::parse(&raw).map_err(CliError::usage)?;
            }
            "--compare" => compare_path = Some(next_arg(args, &mut i, "--compare").map_err(CliError::usage)?),
            "--expect-cause" => {
                let raw = next_arg(args, &mut i, "--expect-cause").map_err(CliError::usage)?;
                expect_cause = Some(CauseKind::parse(&raw).map_err(CliError::usage)?);
            }
            "--json" => json_flag = true,
            f if f.starts_with('-') => {
                return Err(CliError::usage(format!("unknown option `{f}` for `slime observe profile`")));
            }
            pos => {
                if path.is_some() {
                    return Err(CliError::usage(format!("unexpected extra argument `{pos}`")));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let path = path.ok_or_else(|| CliError::usage("missing <recording-or-trace> for `slime observe profile`"))?;
    let before_trace = load_profile_trace(Path::new(&path)).map_err(CliError::runtime)?;
    let before = profile_report(&before_trace);

    if let Some(after_p) = compare_path {
        let after_trace = load_profile_trace(Path::new(&after_p)).map_err(CliError::runtime)?;
        let after = profile_report(&after_trace);
        let cause = expect_cause
            .or_else(|| before.suggestions.first().map(|s| s.cause))
            .ok_or_else(|| CliError::usage("no dominant cause found; pass `--expect-cause`"))?;
        let check = verify_change(&before, &after, cause);
        if json_flag {
            println!("{}", check.to_json().to_compact());
        } else {
            println!(
                "verify_change cause={} verdict={} reduction_pct={:.2} wall_delta_pct={:.2}",
                check.target_cause.as_str(),
                check.verdict,
                check.reduction_pct,
                check.wall_delta_pct
            );
        }
        return Ok(if check.verdict == "improved" { 0 } else { 1 });
    }

    if json_flag {
        println!("{}", before.to_json(view).to_compact());
    } else {
        print!("{}", before.to_text(view));
    }
    Ok(0)
}

fn run_verify_isolation(args: &[String]) -> Result<i32, CliError> {
    let mut path: Option<String> = None;
    let mut canaries: Vec<(String, String)> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let mut json_flag = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tenant" => {
                let raw = next_arg(args, &mut i, "--tenant").map_err(CliError::usage)?;
                let (tid, canary) = raw
                    .split_once('=')
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| CliError::usage(format!("invalid `--tenant` `{raw}` (expected ID=CANARY)")))?;
                canaries.push((tid.to_owned(), canary.to_owned()));
            }
            "--secret" => secrets.push(next_arg(args, &mut i, "--secret").map_err(CliError::usage)?),
            "--json" => json_flag = true,
            f if f.starts_with('-') => {
                return Err(CliError::usage(format!("unknown option `{f}` for `slime observe verify-isolation`")));
            }
            pos => {
                if path.is_some() {
                    return Err(CliError::usage(format!("unexpected extra argument `{pos}`")));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let path = path.ok_or_else(|| CliError::usage("missing <file> for `slime observe verify-isolation`"))?;
    let bytes = fs::read(&path)
        .map_err(|e| CliError::runtime(format!("failed to read `{path}`: {e}")))?;
    let report = if bytes.starts_with(slime_replay::SLMRUN02_MAGIC)
        || bytes.starts_with(slime_replay::SLMRNG01_MAGIC)
    {
        let archive = load_recording_archive(&bytes).map_err(CliError::runtime)?;
        let cfg = ObservabilityConfig {
            recording_path: Some(path),
            ..ObservabilityConfig::default()
        };
        let telemetry = derive_telemetry(&archive, &cfg);
        verify_telemetry_isolation(&telemetry, &canaries, &secrets)
    } else {
        scan_raw_telemetry_bytes(&bytes, &secrets, &canaries)
    };
    if json_flag {
        println!("{}", report.to_json().to_compact());
    } else {
        println!(
            "isolation ok={} secret_leaks={} cross_tenant_leaks={}",
            report.ok,
            report.secret_findings.len(),
            report.cross_tenant_leaks.len()
        );
    }
    Ok(if report.ok { 0 } else { 1 })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliError::usage("usage: slime observe <export|profile|verify-isolation> <path> [OPTIONS]"));
    };
    match sub {
        "export" => run_export(&args[1..]),
        "profile" => run_profile(&args[1..]),
        "verify-isolation" => run_verify_isolation(&args[1..]),
        other => Err(CliError::usage(format!(
            "unknown `observe` subcommand `{other}` (expected export|profile|verify-isolation)"
        ))),
    }
}
