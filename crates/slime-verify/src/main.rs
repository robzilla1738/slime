//! CLI entry point for `slime-verify` (C05 proof ladder).

use std::path::Path;
use std::process::ExitCode;

use slime_verify::{
    list_functions, run_all_targets, verify_function_source, LadderConfig, Verdict,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run_cli(&args) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(3)
        }
    }
}

fn run_cli(args: &[String]) -> Result<ExitCode, String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    let rest = &args[1..];
    match cmd {
        "check" => cmd_check(rest),
        "targets" => cmd_targets(rest),
        "-h" | "--help" | "help" => {
            print!("{}", usage());
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown subcommand `{other}`\n{}", usage())),
    }
}

fn usage() -> String {
    "usage:\n  slime-verify check <file.slime> [--fn <name>] [--json] [--emit-test <path>] [--timeout-ms <N>] [--max-random <N>] [--small-bound <N>] [--no-solver] [--allow-bounded]\n  slime-verify targets [--repo <dir>] [--json] [--emit-tests <dir>] [--timeout-ms <N>] [--dump-smt <id>]\n".to_owned()
}

fn cmd_check(args: &[String]) -> Result<ExitCode, String> {
    let mut file: Option<String> = None;
    let mut fn_name: Option<String> = None;
    let mut json = false;
    let mut emit_test: Option<String> = None;
    let mut allow_bounded = false;
    let mut cfg = LadderConfig::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => {
                i += 1;
                fn_name = Some(args.get(i).ok_or("missing value for --fn")?.clone());
            }
            "--emit-test" => {
                i += 1;
                emit_test = Some(args.get(i).ok_or("missing value for --emit-test")?.clone());
            }
            "--timeout-ms" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --timeout-ms")?;
                cfg.smt.timeout_ms = raw.parse().map_err(|_| "invalid --timeout-ms")?;
            }
            "--max-random" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --max-random")?;
                cfg.max_random = raw.parse().map_err(|_| "invalid --max-random")?;
            }
            "--small-bound" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --small-bound")?;
                cfg.small_bound = raw.parse().map_err(|_| "invalid --small-bound")?;
            }
            "--no-solver" => cfg.run_solver = false,
            "--allow-bounded" => allow_bounded = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag `{flag}`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }

    let path = file.ok_or("missing <file.slime>")?;
    let source = std::fs::read_to_string(&path).map_err(|e| format!("failed reading `{path}`: {e}"))?;
    let targets = match fn_name {
        Some(name) => vec![name],
        None => list_functions(&source)?,
    };
    if targets.is_empty() {
        return Err(format!("no functions found in `{path}`"));
    }

    let mut exit_code = 0u8;
    let mut reports = Vec::new();
    for name in &targets {
        let report = verify_function_source(&source, name, Some(&path), None, &cfg)?;
        if let (Some(dest), Verdict::Counterexample { emitted_test, .. }) =
            (&emit_test, &report.verdict)
        {
            if !emitted_test.is_empty() {
                let out_path = if targets.len() == 1 {
                    Path::new(dest).to_path_buf()
                } else {
                    let p = Path::new(dest);
                    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("counterexample");
                    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("slime");
                    let safe_fn = name.replace("::", "_");
                    p.with_file_name(format!("{stem}_{safe_fn}.{ext}"))
                };
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                std::fs::write(&out_path, emitted_test)
                    .map_err(|e| format!("failed writing emitted test `{}`: {e}", out_path.display()))?;
            }
        }
        match &report.verdict {
            Verdict::Proved { .. } => {}
            Verdict::BoundedPass { .. } if allow_bounded => {}
            Verdict::Counterexample { .. } => exit_code = exit_code.max(1),
            _ => exit_code = exit_code.max(2),
        }
        reports.push(report);
    }

    if json {
        if reports.len() == 1 {
            println!("{}", reports[0].to_json());
        } else {
            let joined = reports
                .iter()
                .map(|r| r.to_json())
                .collect::<Vec<_>>()
                .join(",");
            println!("[{joined}]");
        }
    } else {
        for r in &reports {
            print!("{}", r.format_human());
        }
    }

    Ok(ExitCode::from(exit_code))
}

fn cmd_targets(args: &[String]) -> Result<ExitCode, String> {
    let mut repo = Path::new(".").to_path_buf();
    let mut json = false;
    let mut emit_dir: Option<String> = None;
    let mut cfg = LadderConfig::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                i += 1;
                repo = Path::new(args.get(i).ok_or("missing value for --repo")?).to_path_buf();
            }
            "--emit-tests" => {
                i += 1;
                emit_dir = Some(args.get(i).ok_or("missing value for --emit-tests")?.clone());
            }
            "--timeout-ms" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --timeout-ms")?;
                cfg.smt.timeout_ms = raw.parse().map_err(|_| "invalid --timeout-ms")?;
            }
            "--dump-smt" => {
                i += 1;
                let want = args.get(i).ok_or("missing target id for --dump-smt")?.clone();
                let (_, r) = slime_verify::targets::run_target_by_id(&repo, &want, &cfg)?;
                eprintln!("=== VERDICT: {:?} (total {} ms) ===", r.verdict, r.total_elapsed_ms);
                for st in &r.steps {
                    eprintln!("  step={} status={} cases={} ms={} note={}", st.step, st.status.as_str(), st.cases_checked, st.elapsed_ms, st.note);
                }
                if let Some(q) = r.smt_query {
                    print!("{q}");
                }
                return Ok(ExitCode::SUCCESS);
            }
            "--json" => json = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag `{flag}`")),
            other => return Err(format!("unexpected argument `{other}`")),
        }
        i += 1;
    }

    let results = run_all_targets(&repo, &cfg)?;
    let mut all_ok = true;
    for (spec, report) in &results {
        if let (Some(dir), Verdict::Counterexample { emitted_test, .. }) =
            (&emit_dir, &report.verdict)
        {
            if !emitted_test.is_empty() {
                let p = Path::new(dir).join(format!("{}.slime", spec.id.replace('.', "_")));
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("failed creating `{dir}`: {e}"))?;
                // An inline control has no module a user could append the test to.
                let snippet = match spec.inline_source {
                    Some(source) => format!("{source}\n{emitted_test}"),
                    None => emitted_test.clone(),
                };
                std::fs::write(&p, snippet)
                    .map_err(|e| format!("failed writing `{}`: {e}", p.display()))?;
            }
        }
        let ok = if spec.expect_failure {
            report.verdict.is_counterexample()
        } else {
            report.verdict.is_proved()
        };
        if !ok || report.total_elapsed_ms > 10_000 {
            all_ok = false;
        }
    }

    if json {
        let items = results
            .iter()
            .map(|(spec, r)| {
                format!(
                    "{{\"id\":\"{}\",\"expect_failure\":{},\"report\":{}}}",
                    spec.id,
                    spec.expect_failure,
                    r.to_json()
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        println!("[{items}]");
    } else {
        for (spec, r) in &results {
            let tag = if spec.expect_failure { "CONTROL-FAIL" } else { "PROVE" };
            println!("=== [{tag}] {} ({}) ===", spec.id, spec.file);
            print!("{}", r.format_human());
        }
    }

    Ok(if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
