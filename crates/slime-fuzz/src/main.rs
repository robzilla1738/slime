//! Command-line entry point for the Slime typed whole-program generator.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use slime_fuzz::extra::extra_programs;
use slime_fuzz::faults::{render_json, render_tsv, run_fault_campaign, FaultCampaignConfig};
use slime_fuzz::features::{all_feature_keys, evaluate_coverage};
use slime_fuzz::generate::{generate_positive, generate_reject, generate_trap};
use slime_fuzz::h04::{audit_h04_table, parse_h04_table};
use slime_fuzz::model::Oracle;
use slime_fuzz::runner::{check_extra_program, check_program, run_campaign, Engine, RunnerConfig};
use slime_fuzz::shrink::shrink_failure;

fn usage() -> &'static str {
    "usage: slime-fuzz <generate|check|features|extras|shrink|faults> [options]\n\
     \n\
     generate --seed N [--count K] [--mode positive|ownership|reject|trap] --out DIR\n\
     check --slime PATH --dir DIR [--engines vm,jit,native,wasm,gpu-oracle] [--count K]\n\
     features [--count K] [--seed N] [--table conformance/table.toml] [--slime PATH --dir DIR]\n\
     extras --slime PATH --dir DIR [--only KEY] [--timeout S]\n\
     shrink --slime PATH --file SOURCE.slime [--seed N --id N --fault-id ID] [--engines vm] [--timeout S]\n\
     faults --fault-bin PATH --catalog PATH --dir DIR --seed N [--only ID] [--report JSON] [--tsv TSV]\n"
}

fn parse_flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("slime-fuzz error: {err}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        print!("{}", usage());
        return Ok(());
    };
    match cmd.as_str() {
        "generate" => cmd_generate(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "features" => cmd_features(&args[1..]),
        "extras" => cmd_extras(&args[1..]),
        "shrink" => cmd_shrink(&args[1..]),
        "faults" => cmd_faults(&args[1..]),
        "--help" | "-h" | "help" => {
            print!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command `{other}`\n{}", usage())),
    }
}

fn sample_count(args: &[String]) -> Result<usize, String> {
    let count = parse_flag(args, "--count")
        .unwrap_or_else(|| "1".into())
        .parse::<usize>()
        .map_err(|_| "invalid --count")?;
    if count == 0 {
        return Err("expected at least one sample".into());
    }
    Ok(count)
}

fn sample(mode: &str, seed: u64, i: usize) -> Result<slime_fuzz::model::Program, String> {
    let id = seed.wrapping_add(i as u64);
    let sample_seed = seed.wrapping_add(i as u64 * 7919);
    match mode {
        "positive" => generate_positive(sample_seed, id),
        "ownership" => slime_fuzz::generate::generate_ownership_refusal(sample_seed, id, i),
        "reject" => generate_reject(sample_seed, id, i),
        "trap" => generate_trap(sample_seed, id),
        other => Err(format!("unknown mode `{other}`")),
    }
}

fn cmd_generate(args: &[String]) -> Result<(), String> {
    let seed: u64 = parse_flag(args, "--seed")
        .ok_or("missing --seed")?
        .parse()
        .map_err(|_| "invalid --seed")?;
    let count = sample_count(args)?;
    let mode = parse_flag(args, "--mode").unwrap_or_else(|| "positive".into());
    let out = PathBuf::from(parse_flag(args, "--out").ok_or("missing --out")?);
    fs::create_dir_all(&out).map_err(|e| format!("mkdir {}: {e}", out.display()))?;
    for i in 0..count {
        let program = sample(&mode, seed, i)?;
        let id = program.id;
        let path = out.join(format!("{mode}_{id}.slime"));
        fs::write(&path, &program.source).map_err(|e| format!("write {}: {e}", path.display()))?;
        match &program.oracle {
            Oracle::Output { stdout, probe } => {
                fs::write(
                    path.with_extension("expected"),
                    format!("probe={probe}\n{stdout}"),
                )
                .map_err(|e| format!("write expected: {e}"))?;
            }
            Oracle::Reject { diagnostics, .. } => {
                let mut text = String::new();
                for d in diagnostics {
                    text.push_str(&format!("reject:{}:{}\n", d.code, d.line));
                }
                fs::write(path.with_extension("expected"), text)
                    .map_err(|e| format!("write expected: {e}"))?;
            }
            Oracle::Trap { code } => {
                fs::write(path.with_extension("expected"), format!("trap:{code}\n"))
                    .map_err(|e| format!("write expected: {e}"))?;
            }
        }
        println!(
            "{} mode={} features={} bytes={}",
            path.display(),
            mode,
            program.features.len(),
            program.source.len()
        );
    }
    Ok(())
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let slime = PathBuf::from(parse_flag(args, "--slime").ok_or("missing --slime")?);
    let dir = PathBuf::from(parse_flag(args, "--dir").ok_or("missing --dir")?);
    let seed: u64 = parse_flag(args, "--seed")
        .unwrap_or_else(|| "1".into())
        .parse()
        .map_err(|_| "invalid --seed")?;
    let count = sample_count(args)?;
    let mode = parse_flag(args, "--mode").unwrap_or_else(|| "positive".into());
    let engines = match parse_flag(args, "--engines") {
        Some(list) => Engine::parse_list(&list)?,
        None => vec![
            Engine::Vm,
            Engine::Jit,
            Engine::Native,
            Engine::Wasm,
            Engine::GpuOracle,
        ],
    };
    let timeout_secs: u64 = parse_flag(args, "--timeout")
        .unwrap_or_else(|| "60".into())
        .parse()
        .map_err(|_| "invalid --timeout")?;
    let config = RunnerConfig {
        slime,
        work_dir: dir,
        engines,
        timeout: Duration::from_secs(timeout_secs),
        env: Vec::new(),
    };
    let mut programs = Vec::new();
    for i in 0..count {
        let program = sample(&mode, seed, i)?;
        programs.push(program);
    }
    let summary = run_campaign(&config, &programs);
    println!(
        "checked={} passed={} failed={} elapsed_ms={:.1}",
        summary.total,
        summary.passed,
        summary.failures.len(),
        summary.elapsed_ms
    );
    for (engine, (pass, fail)) in &summary.per_engine {
        println!("engine {engine}: pass={pass} fail={fail}");
    }
    for (id, detail) in &summary.failures {
        println!("FAIL program {id}: {detail}");
    }
    if summary.failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{} program(s) failed", summary.failures.len()))
    }
}

fn cmd_features(args: &[String]) -> Result<(), String> {
    let seed: u64 = parse_flag(args, "--seed")
        .unwrap_or_else(|| "1".into())
        .parse()
        .map_err(|_| "invalid --seed")?;
    let count = sample_count(args)?;
    let extras = extra_programs();
    let mut examples = Vec::new();
    for i in 0..count {
        examples.push(sample("positive", seed, i)?);
        examples.push(sample("trap", seed, i)?);
        for kind in 0..slime_fuzz::generate::reject_template_count() {
            examples.push(generate_reject(
                seed.wrapping_add(i as u64).wrapping_add(kind as u64 * 7919),
                seed.wrapping_add(i as u64 * 100)
                    .wrapping_add(kind as u64 + 10),
                kind,
            )?);
        }
    }
    if let Some(path) = parse_flag(args, "--slime") {
        let slime = fs::canonicalize(path).map_err(|e| format!("resolve --slime: {e}"))?;
        let dir = PathBuf::from(parse_flag(args, "--dir").ok_or("missing --dir")?);
        fs::create_dir_all(&dir).map_err(|e| format!("create --dir: {e}"))?;
        let config = RunnerConfig::full(slime, dir.canonicalize().map_err(|e| e.to_string())?);
        let summary = run_campaign(&config, &examples);
        if !summary.failures.is_empty() {
            return Err(format!(
                "{} failed examples: {:?}",
                summary.failures.len(),
                summary.failures
            ));
        }
        for extra in &extras {
            let outcome = check_extra_program(&config, extra);
            if !outcome.is_pass() {
                return Err(format!("extra {}: {:?}", extra.key, outcome.verdict));
            }
        }
        println!(
            "verified {} oracle programs and {} extra programs",
            summary.passed,
            extras.len()
        );
    } else {
        println!("source inventory only");
    }
    let mut positive_refs: Vec<&str> = extras.iter().map(|p| p.source.as_str()).collect();
    let mut reject_refs = Vec::new();
    for item in &examples {
        match &item.oracle {
            Oracle::Reject { diagnostics, .. } => {
                reject_refs.push((item.source.as_str(), diagnostics.as_slice()))
            }
            _ => positive_refs.push(item.source.as_str()),
        }
    }
    let coverage = evaluate_coverage(&positive_refs, &reject_refs);
    let total = all_feature_keys().len();
    println!(
        "features_total={total} covered={} missing={} positive={} refusal={}",
        coverage.covered.len(),
        coverage.missing.len(),
        coverage.covered_positive.len(),
        coverage.covered_refusal.len()
    );
    if !coverage.missing.is_empty() {
        println!("missing: {}", coverage.missing.join(", "));
        for (key, markers) in &coverage.missing_markers {
            println!("missing_markers {key}: {}", markers.join(", "));
        }
    }
    println!("reached: {}", coverage.covered.join(","));
    let table_path = parse_flag(args, "--table");
    if let Some(table_path) = table_path {
        let text = fs::read_to_string(&table_path)
            .map_err(|e| format!("read table `{table_path}`: {e}"))?;
        let table = parse_h04_table(&text)?;
        let audit = audit_h04_table(&table, &coverage, &positive_refs)?;
        println!(
            "h04 schema={} rows={} feature_rows={} mapped={} covered={} library_rows={} library_cases={} library_source_hits={} gaps={}",
            table.schema,
            audit.rows,
            audit.feature_rows,
            audit.feature_mapped,
            audit.feature_covered,
            audit.library_rows,
            audit.library_cases,
            audit.library_source_hits,
            audit.gaps
        );
    }
    if !coverage.missing.is_empty() {
        Err(format!("{} feature(s) missing", coverage.missing.len()))
    } else {
        Ok(())
    }
}

fn cmd_extras(args: &[String]) -> Result<(), String> {
    let slime = PathBuf::from(parse_flag(args, "--slime").ok_or("missing --slime")?);
    let dir = PathBuf::from(parse_flag(args, "--dir").ok_or("missing --dir")?);
    let timeout_secs: u64 = parse_flag(args, "--timeout")
        .unwrap_or_else(|| "60".into())
        .parse()
        .map_err(|_| "invalid --timeout")?;
    let only = parse_flag(args, "--only");
    let config = RunnerConfig {
        slime,
        work_dir: dir,
        engines: vec![Engine::Vm],
        timeout: Duration::from_secs(timeout_secs),
        env: Vec::new(),
    };
    let mut checked = 0usize;
    let mut passed = 0usize;
    let mut failures = Vec::new();
    for extra in extra_programs() {
        if let Some(only_key) = &only {
            if extra.key != only_key {
                continue;
            }
        }
        checked += 1;
        let verdict = check_extra_program(&config, &extra);
        if verdict.is_pass() {
            passed += 1;
            println!("EXTRA {} pass", extra.key);
        } else {
            let detail = match &verdict.verdict {
                slime_fuzz::runner::Verdict::Fail(detail) => detail.clone(),
                slime_fuzz::runner::Verdict::Pass => String::new(),
            };
            println!("EXTRA {} FAIL: {detail}", extra.key);
            failures.push(format!("{}: {detail}", extra.key));
        }
    }
    if checked == 0 {
        return Err("no matching extra program".into());
    }
    println!(
        "extras total={checked} passed={passed} failed={}",
        failures.len()
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{} extra program(s) failed", failures.len()))
    }
}

fn cmd_shrink(args: &[String]) -> Result<(), String> {
    let slime = PathBuf::from(parse_flag(args, "--slime").ok_or("missing --slime")?);
    let file = PathBuf::from(parse_flag(args, "--file").ok_or("missing --file")?);
    let source = fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
    let seed: u64 = parse_flag(args, "--seed")
        .unwrap_or_else(|| "1".into())
        .parse()
        .map_err(|_| "invalid --seed")?;
    let id: u64 = parse_flag(args, "--id")
        .unwrap_or_else(|| seed.to_string())
        .parse()
        .map_err(|_| "invalid --id")?;
    let program = generate_positive(seed, id)?;
    if program.source != source {
        return Err("input file does not match generated program for this seed/id".into());
    }
    let fault_id = parse_flag(args, "--fault-id");
    let engines = match parse_flag(args, "--engines") {
        Some(list) => Engine::parse_list(&list)?,
        None => vec![Engine::Vm],
    };
    let timeout_secs: u64 = parse_flag(args, "--timeout")
        .unwrap_or_else(|| "60".into())
        .parse()
        .map_err(|_| "invalid --timeout")?;
    let mut config = RunnerConfig {
        slime,
        work_dir: env::temp_dir().join("slime-fuzz-shrink"),
        engines,
        timeout: Duration::from_secs(timeout_secs),
        env: Vec::new(),
    };
    if let Some(id) = fault_id {
        config.env.push(("SLIME_FUZZ_FAULT".to_owned(), id));
    }
    let verdict = check_program(&config, &program);
    if verdict.is_pass() {
        return Err("program passes; nothing to shrink".into());
    }
    let result = shrink_failure(&config, &program, &verdict);
    println!(
        "removed_sections={} attempts={} bytes={}",
        result.removed,
        result.attempts,
        result.program.source.len()
    );
    if !result.reproduced {
        return Err("failure did not reproduce".into());
    }
    fs::write(file.with_extension("shrunk.slime"), &result.program.source)
        .map_err(|e| format!("write shrunk: {e}"))?;
    Ok(())
}

fn cmd_faults(args: &[String]) -> Result<(), String> {
    let fault_bin = PathBuf::from(parse_flag(args, "--fault-bin").ok_or("missing --fault-bin")?);
    let catalog = PathBuf::from(parse_flag(args, "--catalog").ok_or("missing --catalog")?);
    let dir = PathBuf::from(parse_flag(args, "--dir").ok_or("missing --dir")?);
    let seed: u64 = parse_flag(args, "--seed")
        .unwrap_or_else(|| "20261228".into())
        .parse()
        .map_err(|_| "invalid --seed")?;
    let timeout_secs: u64 = parse_flag(args, "--timeout")
        .unwrap_or_else(|| "90".into())
        .parse()
        .map_err(|_| "invalid --timeout")?;
    let only = parse_flag(args, "--only");
    let config = FaultCampaignConfig {
        fault_bin,
        catalog,
        work_dir: dir,
        seed,
        timeout: Duration::from_secs(timeout_secs),
        only,
    };
    let summary = run_fault_campaign(&config)?;
    println!(
        "faults total={} caught={} missed={} percent={:.2} elapsed_ms={:.1}",
        summary.total,
        summary.caught,
        summary.total - summary.caught,
        summary.percent(),
        summary.elapsed_ms
    );
    for row in &summary.rows {
        if !row.caught {
            println!(
                "MISSED {} pass={} {}:{} {}",
                row.fault.id, row.fault.pass, row.fault.file, row.fault.line, row.fault.description
            );
        }
    }
    if let Some(report) = parse_flag(args, "--report") {
        fs::write(&report, render_json(&summary))
            .map_err(|e| format!("write report {report}: {e}"))?;
    }
    if let Some(tsv) = parse_flag(args, "--tsv") {
        fs::write(&tsv, render_tsv(&summary)).map_err(|e| format!("write tsv {tsv}: {e}"))?;
    }
    if config.only.is_some() {
        return if summary.caught == 1 {
            Ok(())
        } else {
            Err("selected fault was missed".into())
        };
    }
    summary.qualify()
}
