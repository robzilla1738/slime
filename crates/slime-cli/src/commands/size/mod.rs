//! `slime size` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

mod conditions;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"size"##,
    about: r##"Inspect decimal bytes, ledger, or build diff"##,
    help: &[
        HelpBlock { order: 84, text: r##"  size <binary> [--ledger [--source FILE|PKG] [--target-triple TRIPLE] [--features LIST]] [--diff OLD]
                [--budget-bytes N] [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                 Inspect decimal bytes, ledger, condition attribution, or build diff"## },
        HelpBlock { order: 87, text: r##"  size --asset FILE|- [--budget-bytes N] [--gzip-budget-bytes N] [--json]
                                                 Measure complete files using portable level-9 gzip"## },
        HelpBlock { order: 89, text: r##"  size <binary> --why [--source FILE] [--target native|web] [--json]
  size <binary> --attribution [--source FILE] [--bundle-dir DIR] [--manifest FILE]
                [--target native|web|component] [--opt size|speed] [--json]
                                                 Reconcile all shipped bytes, paths, and tradeoffs
  size <binary> --diff-causes OLD [--source FILE] [--old-source FILE]
                [--bundle-dir DIR] [--old-bundle-dir DIR] [--markdown]
                [--max-growth-bytes N] [--max-growth-pct P] [--json]
                                                 Show PR size delta grouped by ownership cause"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--asset"##], value: None, help: r##"Measure a complete file instead of a binary"## },
        OptionSpec { flags: &[r##"--why"##], value: None, help: r##"Explain artifact size"## },
        OptionSpec { flags: &[r##"--attribution"##], value: None, help: r##"Emit byte-level ownership attribution"## },
        OptionSpec { flags: &[r##"--diff-causes"##], value: Some(r##"OLD"##), help: r##"Compare ownership causes against baseline artifact or JSON"## },
        OptionSpec { flags: &[r##"--source"##], value: Some(r##"FILE"##), help: r##"Source file for --why, --attribution, or --diff-causes"## },
        OptionSpec { flags: &[r##"--old-source"##], value: Some(r##"FILE"##), help: r##"Baseline source file for --diff-causes"## },
        OptionSpec { flags: &[r##"--bundle-dir"##], value: Some(r##"DIR"##), help: r##"Companion shipment directory for --attribution or --diff-causes"## },
        OptionSpec { flags: &[r##"--old-bundle-dir"##], value: Some(r##"DIR"##), help: r##"Baseline companion directory for --diff-causes"## },
        OptionSpec { flags: &[r##"--manifest"##], value: Some(r##"FILE"##), help: r##"JSON manifest listing first-run downloads"## },
        OptionSpec { flags: &[r##"--opt"##], value: Some(r##"size|speed"##), help: r##"Optimization profile label for tradeoff notes"## },
        OptionSpec { flags: &[r##"--markdown"##], value: None, help: r##"Render PR-ready Markdown cause diff"## },
        OptionSpec { flags: &[r##"--max-growth-bytes"##], value: Some(r##"N"##), help: r##"Fail --diff-causes if shipped delta exceeds N bytes"## },
        OptionSpec { flags: &[r##"--max-growth-pct"##], value: Some(r##"P"##), help: r##"Fail --diff-causes if shipped delta exceeds P percent"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"native|web"##), help: r##"Target for --why or --attribution"## },
        OptionSpec { flags: &[r##"--target-triple"##], value: Some(r##"TRIPLE"##), help: r##"Target profile for --ledger --source condition attribution"## },
        OptionSpec { flags: &[r##"--features"##], value: Some(r##"LIST"##), help: r##"Comma-separated features for --ledger --source condition attribution"## },
        OptionSpec { flags: &[r##"--ledger"##], value: None, help: r##"Emit machine-readable ByteLedger"## },
        OptionSpec { flags: &[r##"--diff"##], value: Some(r##"OLD"##), help: r##"Compare against baseline binary"## },
        OptionSpec { flags: &[r##"--budget-bytes"##], value: Some(r##"N"##), help: r##"Strict raw byte budget"## },
        OptionSpec { flags: &[r##"--gzip-budget-bytes"##], value: Some(r##"N"##), help: r##"Strict gzip byte budget"## },
        OptionSpec { flags: &[r##"--budget-kib"##], value: Some(r##"N"##), help: r##"Raw KiB budget"## },
        OptionSpec { flags: &[r##"--budget-kb"##], value: Some(r##"N"##), help: r##"Alias for --budget-kib"## },
        OptionSpec { flags: &[r##"--gzip-budget-kib"##], value: Some(r##"N"##), help: r##"Gzip KiB budget"## },
        OptionSpec { flags: &[r##"--gzip-budget-kb"##], value: Some(r##"N"##), help: r##"Alias for --gzip-budget-kib"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,kind,raw_bytes,gzip_bytes,compressor,passed | artifact,ledger,diff,budgets" },
    agent: None,
    run,
};

/// Count an entire shipped file without claiming section-level attribution.
pub fn cmd_asset_size(path: &str, raw_limit: Option<u64>, gzip_limit: Option<u64>, json: bool) -> Result<i32, String> {
    let (raw, gzip) = if path == "-" {
        slime_interop::measure_asset(std::io::stdin().lock())
    } else {
        std::fs::File::open(path).and_then(slime_interop::measure_asset)
    }
    .map_err(|e| format!("cannot measure {path}: {e}"))?;
    let passed = !raw_limit.is_some_and(|n| raw > n) && !gzip_limit.is_some_and(|n| gzip > n);
    if json {
        println!(r#"{{"schema_version":1,"kind":"asset","raw_bytes":{raw},"gzip_bytes":{gzip},"compressor":"miniz_oxide-9","passed":{passed}}}"#);
    } else {
        println!("{path}  {raw} B raw  {gzip} B gzip (miniz_oxide level 9)");
        if let Some(n) = raw_limit.filter(|&n| raw > n) { println!("raw budget exceeded by {} B", raw - n); }
        if let Some(n) = gzip_limit.filter(|&n| gzip > n) { println!("gzip budget exceeded by {} B", gzip - n); }
    }
    Ok(i32::from(!passed))
}

/// `slime size <binary> [--ledger] [--diff OLD] [--budget-bytes N] [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_size(
    binary: &str,
    ledger: bool,
    diff: Option<&str>,
    budget_bytes: Option<u64>,
    gzip_budget_bytes: Option<u64>,
    budget_kb: Option<f64>,
    gzip_budget_kb: Option<f64>,
    json: bool,
) -> Result<i32, String> {
    let report = load_size_report_any(Path::new(binary))?;
    let budget = BudgetDecl {
        max_binary_kb: budget_kb,
        max_gzip_kb: gzip_budget_kb,
        max_code_kb: None,
    };
    let byte_budget = ByteBudget {
        max_binary_bytes: budget_bytes,
        max_gzip_bytes: gzip_budget_bytes,
        max_code_bytes: None,
    };
    let checks = SizeChecks::new(&report, &budget, &byte_budget);
    if let Some(old_path) = diff {
        let old_rep = load_size_report_any(Path::new(old_path))?;
        let d = diff_size_reports(&old_rep, &report);
        if json {
            println!("{}", format_size_diff_json_with_checks(&d, &checks));
        } else {
            print!("{}", format_size_diff_human(&d));
        }
    } else if ledger {
        cmd_size_ledger(binary, None, None, &[], &report, &checks, json)?;
        return Ok(if checks.passed() { 0 } else { 1 });
    } else if json {
        println!("{}", format_size_json_with_checks(&report, &checks));
    } else {
        print!("{}", format_size_table_with_checks(&report, &checks));
    }
    if !json && (ledger || diff.is_some()) {
        print!("{}", checks.human());
    }
    Ok(if checks.passed() { 0 } else { 1 })
}

fn cmd_size_ledger(
    _binary: &str,
    source: Option<&str>,
    target_triple: Option<&str>,
    features: &[String],
    report: &slime_interop::SizeReport,
    checks: &SizeChecks,
    json: bool,
) -> Result<(), String> {
    let bl = build_byte_ledger(report, &BTreeMap::new());
    let conds = match source {
        Some(src) => Some(conditions::collect_condition_ledger(
            src,
            target_triple,
            features,
            &bl,
        )?),
        None => None,
    };
    if json {
        let base = format_ledger_json_with_checks(&bl, checks);
        if let Some(ref entries) = conds {
            println!("{}", conditions::append_conditions_json(&base, entries));
        } else {
            println!("{base}");
        }
    } else {
        println!(
            "Byte ledger: {} ({}, {} B raw, {} B unassigned)",
            bl.artifact, bl.target, bl.raw_bytes, bl.unassigned_bytes
        );
        for e in &bl.entries {
            println!(
                "  [{:<12}] {:<28} {:>8} B  consumer={}",
                e.section, e.attribution, e.linked_bytes, e.consumer
            );
        }
        if let Some(ref entries) = conds {
            conditions::print_conditions_human(entries);
        }
        print!("{}", checks.human());
    }
    Ok(())
}

fn parse_size(args: &[String]) -> Result<SizeArgs, String> {
    let mut asset = false;
    let mut binary = None;
    let mut why = false;
    let mut attribution = false;
    let mut diff_causes = None;
    let mut source = None;
    let mut old_source = None;
    let mut bundle_dir = None;
    let mut old_bundle_dir = None;
    let mut manifest = None;
    let mut opt = None;
    let mut markdown = false;
    let mut max_growth_bytes = None;
    let mut max_growth_pct = None;
    let mut target = None;
    let mut target_triple = None;
    let mut features = Vec::new();
    let mut ledger = false;
    let mut diff = None;
    let mut budget_bytes = None;
    let mut gzip_budget_bytes = None;
    let mut budget_kb = None;
    let mut gzip_budget_kb = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--asset" if !asset => asset = true,
            "-" if binary.is_none() => binary = Some("-".into()),
            "--why" => why=true,
            "--attribution" => attribution = true,
            "--diff-causes" => diff_causes = Some(next_arg(args, &mut i, "--diff-causes")?),
            "--source" => source=Some(next_arg(args,&mut i,"--source")?),
            "--old-source" => old_source = Some(next_arg(args, &mut i, "--old-source")?),
            "--bundle-dir" => bundle_dir = Some(next_arg(args, &mut i, "--bundle-dir")?),
            "--old-bundle-dir" => old_bundle_dir = Some(next_arg(args, &mut i, "--old-bundle-dir")?),
            "--manifest" => manifest = Some(next_arg(args, &mut i, "--manifest")?),
            "--opt" => opt = Some(next_arg(args, &mut i, "--opt")?),
            "--markdown" => markdown = true,
            "--max-growth-bytes" => {
                let raw = next_arg(args, &mut i, "--max-growth-bytes")?;
                let parsed = raw
                    .parse::<i128>()
                    .map_err(|_| format!("invalid integer `{raw}` for --max-growth-bytes"))?;
                max_growth_bytes = Some(parsed);
            }
            "--max-growth-pct" => {
                let raw = next_arg(args, &mut i, "--max-growth-pct")?;
                max_growth_pct = Some(parse_non_neg_f64(&raw, "--max-growth-pct")?);
            }
            "--target" => target=Some(next_arg(args,&mut i,"--target")?),
            "--target-triple" => target_triple = Some(next_arg(args, &mut i, "--target-triple")?),
            "--features" => {
                let raw = next_arg(args, &mut i, "--features")?;
                parse_feature_list(&raw, &mut features)?;
            }
            "--ledger" => ledger = true,
            "--diff" => diff = Some(next_arg(args, &mut i, "--diff")?),
            "--budget-bytes" => {
                let raw = next_arg(args, &mut i, "--budget-bytes")?;
                budget_bytes = Some(parse_u64_flag(&raw, "--budget-bytes")?);
            }
            "--gzip-budget-bytes" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-bytes")?;
                gzip_budget_bytes = Some(parse_u64_flag(&raw, "--gzip-budget-bytes")?);
            }
            "--budget-kb" | "--budget-kib" => {
                let raw = next_arg(args, &mut i, "--budget-kib")?;
                budget_kb = Some(parse_non_neg_f64(&raw, "--budget-kib")?);
            }
            "--gzip-budget-kb" | "--gzip-budget-kib" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-kib")?;
                gzip_budget_kb = Some(parse_non_neg_f64(&raw, "--gzip-budget-kib")?);
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime size`")),
            pos => {
                if binary.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                binary = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if asset {
        if why || attribution || diff_causes.is_some() || ledger || diff.is_some()
            || source.is_some() || old_source.is_some() || bundle_dir.is_some()
            || old_bundle_dir.is_some() || manifest.is_some() || opt.is_some()
            || markdown || max_growth_bytes.is_some() || max_growth_pct.is_some()
            || target.is_some() || budget_kb.is_some() || gzip_budget_kb.is_some() {
            return Err("--asset accepts only byte budgets and --json".into());
        }
        return Ok(SizeArgs::Asset {
            path: binary.ok_or("expected an asset path or - for stdin")?,
            raw_limit: budget_bytes,
            gzip_limit: gzip_budget_bytes,
            json,
        });
    }
    if binary.as_deref() == Some("-") {
        return Err("stdin requires --asset".into());
    }
    if attribution {
        if why || diff_causes.is_some() || ledger || diff.is_some()
            || budget_bytes.is_some() || gzip_budget_bytes.is_some()
            || budget_kb.is_some() || gzip_budget_kb.is_some()
            || old_source.is_some() || old_bundle_dir.is_some()
            || markdown || max_growth_bytes.is_some() || max_growth_pct.is_some() {
            return Err("use --attribution separately from --why, --diff-causes, ledger, diff and budget checks".into());
        }
        return Ok(SizeArgs::Attribution {
            binary: binary.ok_or("missing binary for --attribution")?,
            source,
            bundle_dir,
            manifest,
            target,
            opt,
            json,
        });
    }
    if let Some(old) = diff_causes {
        if why || ledger || diff.is_some() || manifest.is_some() || opt.is_some()
            || target.is_some() || budget_bytes.is_some() || gzip_budget_bytes.is_some()
            || budget_kb.is_some() || gzip_budget_kb.is_some() {
            return Err("use --diff-causes separately from --why, ledger, diff and legacy budget checks".into());
        }
        return Ok(SizeArgs::DiffCauses {
            binary: binary.ok_or("missing binary for --diff-causes")?,
            old,
            source,
            old_source,
            bundle_dir,
            old_bundle_dir,
            markdown,
            max_growth_bytes,
            max_growth_pct,
            json,
        });
    }
    if why {
        if ledger || diff.is_some() || budget_bytes.is_some() || gzip_budget_bytes.is_some() || budget_kb.is_some() || gzip_budget_kb.is_some() {
            return Err("use --why separately from ledger, diff and budget checks".into());
        }
        return Ok(SizeArgs::Why { binary: binary.ok_or("missing binary")?, source, target, json });
    }
    if !ledger
        && (source.is_some() || target.is_some() || target_triple.is_some() || !features.is_empty()
            || old_source.is_some() || bundle_dir.is_some() || old_bundle_dir.is_some()
            || manifest.is_some() || opt.is_some() || markdown || max_growth_bytes.is_some()
            || max_growth_pct.is_some())
    {
        return Err("--source, --target, --target-triple, --features, --bundle-dir, --manifest, --opt, --markdown and growth flags require --why, --attribution, --diff-causes, or --ledger".into());
    }
    if ledger && source.is_none() && (target_triple.is_some() || !features.is_empty()) {
        return Err("--target-triple and --features with --ledger require --source".into());
    }
    if ledger
        && (target.is_some() || old_source.is_some() || bundle_dir.is_some()
            || old_bundle_dir.is_some() || manifest.is_some() || opt.is_some()
            || markdown || max_growth_bytes.is_some() || max_growth_pct.is_some())
    {
        return Err("--ledger accepts only --source, --target-triple, --features, --json, and byte budgets".into());
    }
    Ok(SizeArgs::Size {
        binary: binary.ok_or_else(|| "missing <binary> for `slime size`".to_owned())?,
        ledger,
        source,
        target_triple,
        features,
        diff,
        budget_bytes,
        gzip_budget_bytes,
        budget_kb,
        gzip_budget_kb,
        json,
    })
}

enum SizeArgs {
    Asset { path: String, raw_limit: Option<u64>, gzip_limit: Option<u64>, json: bool },
    Why { binary: String, source: Option<String>, target: Option<String>, json: bool },
    Attribution {
        binary: String, source: Option<String>, bundle_dir: Option<String>,
        manifest: Option<String>, target: Option<String>, opt: Option<String>, json: bool,
    },
    DiffCauses {
        binary: String, old: String, source: Option<String>, old_source: Option<String>,
        bundle_dir: Option<String>, old_bundle_dir: Option<String>, markdown: bool,
        max_growth_bytes: Option<i128>, max_growth_pct: Option<f64>, json: bool,
    },
    Size { binary: String, ledger: bool, source: Option<String>, target_triple: Option<String>,
           features: Vec<String>, diff: Option<String>, budget_bytes: Option<u64>,
           gzip_budget_bytes: Option<u64>, budget_kb: Option<f64>, gzip_budget_kb: Option<f64>, json: bool },
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    match parse_size(args).map_err(CliError::usage)? {
        SizeArgs::Asset { path, raw_limit, gzip_limit, json } =>
            cmd_asset_size(&path, raw_limit, gzip_limit, json).map_err(CliError::runtime),
        SizeArgs::Why { binary, source, target, json } =>
            crate::cartridge::cmd_why(&binary, source.as_deref(), target.as_deref(), json).map_err(CliError::runtime),
        SizeArgs::Attribution { binary, source, bundle_dir, manifest, target, opt, json } =>
            crate::size_attribution::cmd_attribution(
                &binary,
                crate::size_attribution::AttributionOptions {
                    source: source.as_deref(),
                    bundle_dir: bundle_dir.as_deref(),
                    manifest: manifest.as_deref(),
                    target: target.as_deref(),
                    opt: opt.as_deref(),
                },
                json,
            ).map_err(CliError::runtime),
        SizeArgs::DiffCauses {
            binary, old, source, old_source, bundle_dir, old_bundle_dir,
            markdown, max_growth_bytes, max_growth_pct, json,
        } => crate::size_attribution::cmd_diff_causes(
            &binary, &old, source.as_deref(), old_source.as_deref(),
            bundle_dir.as_deref(), old_bundle_dir.as_deref(),
            markdown, json, max_growth_bytes, max_growth_pct,
        ).map_err(CliError::runtime),
        SizeArgs::Size { binary, ledger, source, target_triple, features, diff, budget_bytes, gzip_budget_bytes, budget_kb, gzip_budget_kb, json } => {
            if ledger && (source.is_some() || target_triple.is_some() || !features.is_empty()) {
                let report = load_size_report_any(Path::new(&binary)).map_err(CliError::runtime)?;
                let budget = BudgetDecl { max_binary_kb: budget_kb, max_gzip_kb: gzip_budget_kb, max_code_kb: None };
                let byte_budget = ByteBudget { max_binary_bytes: budget_bytes, max_gzip_bytes: gzip_budget_bytes, max_code_bytes: None };
                let checks = SizeChecks::new(&report, &budget, &byte_budget);
                cmd_size_ledger(&binary, source.as_deref(), target_triple.as_deref(), &features, &report, &checks, json)
                    .map_err(CliError::runtime)?;
                Ok(if checks.passed() { 0 } else { 1 })
            } else {
                cmd_size(&binary, ledger, diff.as_deref(), budget_bytes, gzip_budget_bytes, budget_kb, gzip_budget_kb, json).map_err(CliError::runtime)
            }
        }
    }
}
