//! `slime verify-contracts` command declaration and implementation (C05 proof ladder).

use std::path::Path;

use slime_verify::{
    list_functions, run_all_targets, targets::run_target_by_id, verify_function_source,
    LadderConfig, Verdict,
};

use super::shared::next_arg;
use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: "verify-contracts",
    about: "Run the C05 contract proof ladder (example, random, bounded, SMT solver)",
    help: &[
        HelpBlock {
            order: 127,
            text: r#"  verify-contracts check <file.slime> [--fn NAME] [--emit-test PATH] [--timeout-ms N]
                                       [--max-random N] [--small-bound N] [--no-solver]
                                       [--allow-bounded] [--json]
                                                 Prove or refute function contracts across all ladder steps
  verify-contracts targets [--repo DIR] [--emit-tests DIR] [--timeout-ms N] [--dump-smt ID] [--json]
                                                 Run all built-in C05 repository proofs and controls"#,
        },
    ],
    options: &[
        OptionSpec { flags: &["--fn"], value: Some("NAME"), help: "Verify only the named function" },
        OptionSpec { flags: &["--emit-test"], value: Some("PATH"), help: "Write a counterexample regression test" },
        OptionSpec { flags: &["--repo"], value: Some("DIR"), help: "Repository root for built-in targets" },
        OptionSpec { flags: &["--emit-tests"], value: Some("DIR"), help: "Directory for counterexample regression tests" },
        OptionSpec { flags: &["--timeout-ms"], value: Some("N"), help: "Solver timeout budget in milliseconds" },
        OptionSpec { flags: &["--max-random"], value: Some("N"), help: "Random inputs tested in rung 2" },
        OptionSpec { flags: &["--small-bound"], value: Some("N"), help: "Small-case bound for rung 3" },
        OptionSpec { flags: &["--no-solver"], value: None, help: "Stop after bounded exhaustive checking" },
        OptionSpec { flags: &["--allow-bounded"], value: None, help: "Exit 0 on bounded_pass without SMT proof" },
        OptionSpec { flags: &["--dump-smt"], value: Some("ID"), help: "Print the generated SMT-LIB2 query for one target" },
        OptionSpec { flags: &["--json"], value: None, help: "Emit JSON report" },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "function,source_file,step_reached,verdict,total_elapsed_ms,steps",
    },
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliError::usage(
            "missing subcommand for `slime verify-contracts` (expected `check` or `targets`)",
        ));
    };
    let rest = &args[1..];
    match sub {
        "check" => run_check(rest),
        "targets" => run_targets(rest),
        other => Err(CliError::usage(format!(
            "unknown subcommand `{other}` for `slime verify-contracts` (expected `check` or `targets`)"
        ))),
    }
}

fn parse_u64(args: &[String], i: &mut usize, flag: &str) -> Result<u64, CliError> {
    let raw = next_arg(args, i, flag).map_err(CliError::usage)?;
    raw.parse()
        .map_err(|_| CliError::usage(format!("invalid `{flag}` `{raw}`")))
}

fn parse_usize(args: &[String], i: &mut usize, flag: &str) -> Result<usize, CliError> {
    let raw = next_arg(args, i, flag).map_err(CliError::usage)?;
    raw.parse()
        .map_err(|_| CliError::usage(format!("invalid `{flag}` `{raw}`")))
}

fn run_check(args: &[String]) -> Result<i32, CliError> {
    let mut file: Option<String> = None;
    let mut fn_name: Option<String> = None;
    let mut emit_test: Option<String> = None;
    let mut json = false;
    let mut allow_bounded = false;
    let mut cfg = LadderConfig::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => fn_name = Some(next_arg(args, &mut i, "--fn").map_err(CliError::usage)?),
            "--emit-test" => {
                emit_test = Some(next_arg(args, &mut i, "--emit-test").map_err(CliError::usage)?);
            }
            "--timeout-ms" => cfg.smt.timeout_ms = parse_u64(args, &mut i, "--timeout-ms")?,
            "--max-random" => cfg.max_random = parse_usize(args, &mut i, "--max-random")?,
            "--small-bound" => cfg.small_bound = parse_usize(args, &mut i, "--small-bound")?,
            "--no-solver" => cfg.run_solver = false,
            "--allow-bounded" => allow_bounded = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{flag}` for `slime verify-contracts check`"
                )));
            }
            pos => {
                if file.is_some() {
                    return Err(CliError::usage(format!("unexpected extra argument `{pos}`")));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }

    let path = file.ok_or_else(|| CliError::usage("missing <file.slime>"))?;
    let source = std::fs::read_to_string(&path)
        .map_err(|e| CliError::runtime(format!("failed reading `{path}`: {e}")))?;
    let targets = match fn_name {
        Some(name) => vec![name],
        None => list_functions(&source).map_err(CliError::runtime)?,
    };
    if targets.is_empty() {
        return Err(CliError::runtime(format!("no functions found in `{path}`")));
    }

    let mut exit_code = 0i32;
    let mut reports = Vec::with_capacity(targets.len());
    for name in &targets {
        let report = verify_function_source(&source, name, Some(&path), None, &cfg)
            .map_err(CliError::runtime)?;
        if let (Some(dest), Verdict::Counterexample { emitted_test, .. }) =
            (&emit_test, &report.verdict)
        {
            if !emitted_test.is_empty() {
                write_emitted_test(dest, name, targets.len() > 1, emitted_test)?;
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
    Ok(exit_code)
}

fn write_emitted_test(
    dest: &str,
    fn_name: &str,
    multiple: bool,
    emitted_test: &str,
) -> Result<(), CliError> {
    let p = Path::new(dest);
    let out_path = if !multiple {
        p.to_path_buf()
    } else {
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("counterexample");
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("slime");
        let safe_fn = fn_name.replace("::", "_");
        p.with_file_name(format!("{stem}_{safe_fn}.{ext}"))
    };
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::runtime(format!("failed creating `{}`: {e}", parent.display()))
            })?;
        }
    }
    std::fs::write(&out_path, emitted_test).map_err(|e| {
        CliError::runtime(format!("failed writing emitted test `{}`: {e}", out_path.display()))
    })
}

fn run_targets(args: &[String]) -> Result<i32, CliError> {
    let mut repo = Path::new(".").to_path_buf();
    let mut json = false;
    let mut emit_dir: Option<String> = None;
    let mut dump_smt: Option<String> = None;
    let mut cfg = LadderConfig::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                repo = Path::new(&next_arg(args, &mut i, "--repo").map_err(CliError::usage)?)
                    .to_path_buf();
            }
            "--emit-tests" => {
                emit_dir = Some(next_arg(args, &mut i, "--emit-tests").map_err(CliError::usage)?);
            }
            "--timeout-ms" => cfg.smt.timeout_ms = parse_u64(args, &mut i, "--timeout-ms")?,
            "--dump-smt" => {
                dump_smt = Some(next_arg(args, &mut i, "--dump-smt").map_err(CliError::usage)?);
            }
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{flag}` for `slime verify-contracts targets`"
                )));
            }
            other => {
                return Err(CliError::usage(format!("unexpected argument `{other}`")));
            }
        }
        i += 1;
    }

    if let Some(want) = dump_smt {
        let (_, r) = run_target_by_id(&repo, &want, &cfg).map_err(CliError::runtime)?;
        eprintln!("=== VERDICT: {:?} (total {} ms) ===", r.verdict, r.total_elapsed_ms);
        for st in &r.steps {
            eprintln!(
                "  step={} status={} cases={} ms={} note={}",
                st.step,
                st.status.as_str(),
                st.cases_checked,
                st.elapsed_ms,
                st.note
            );
        }
        if let Some(q) = r.smt_query {
            print!("{q}");
        }
        return Ok(0);
    }

    let results = run_all_targets(&repo, &cfg).map_err(CliError::runtime)?;
    let mut all_ok = true;
    for (spec, report) in &results {
        if let (Some(dir), Verdict::Counterexample { emitted_test, .. }) =
            (&emit_dir, &report.verdict)
        {
            if !emitted_test.is_empty() {
                let p = Path::new(dir).join(format!("{}.slime", spec.id.replace('.', "_")));
                std::fs::create_dir_all(dir)
                    .map_err(|e| CliError::runtime(format!("failed creating `{dir}`: {e}")))?;
                // Inline controls have no source module to append the generated test to.
                let snippet = match spec.inline_source {
                    Some(source) => format!("{source}\n{emitted_test}"),
                    None => emitted_test.clone(),
                };
                std::fs::write(&p, snippet).map_err(|e| {
                    CliError::runtime(format!("failed writing `{}`: {e}", p.display()))
                })?;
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
    Ok(if all_ok { 0 } else { 1 })
}
