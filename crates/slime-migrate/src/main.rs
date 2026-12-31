//! CLI entrypoint for `slime-migrate`.

use slime_migrate::json;
use slime_migrate::verify::compare_executables;
use slime_migrate::{translate_crate, translate_source, CrateReport, MigrateOptions};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return ExitCode::SUCCESS;
    }

    let res = match args[0].as_str() {
        "file" => cmd_file(&args[1..]),
        "crate" => cmd_crate(&args[1..]),
        "batch" => cmd_batch(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        other => Err(format!("unknown subcommand `{other}` (expected file, crate, batch, or verify)")),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("slime-migrate error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "slime-migrate — translate checked Rust modules and crates to readable Slime\n\
         \n\
         Usage:\n\
           slime-migrate file <input.rs> [-o <out.slime>] [--no-macros] [--json]\n\
           slime-migrate crate <crate_dir> -o <out_dir> [--check-rust] [--check-with <slime>] [--no-tests] [--no-macros] [--json]\n\
           slime-migrate batch <dir_list_file> -o <out_root> [--check-with <slime>] [--no-tests] [--json]\n\
           slime-migrate verify <rust_bin> <slime_bin> [--arg <val>]... [--iters <N>] [--json]"
    );
}

fn cmd_file(args: &[String]) -> Result<(), String> {
    let Some(input) = args.first() else {
        return Err("missing <input.rs>".to_owned());
    };
    let mut out_path = None;
    let mut opts = MigrateOptions::default();
    let mut as_json = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(args.get(i).ok_or("missing value for -o")?));
            }
            "--no-macros" => opts.expand_macros = false,
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let src = fs::read_to_string(input).map_err(|e| format!("read {input}: {e}"))?;
    let translated = translate_source(&src, input, &opts).map_err(|e| e.to_string())?;
    if let Some(out) = out_path {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(&out, &translated.slime_source).map_err(|e| e.to_string())?;
    } else if !as_json {
        print!("{}", translated.slime_source);
    }
    if as_json {
        let mut codes = Vec::new();
        for d in &translated.diagnostics {
            codes.push(d.code.clone());
        }
        println!(
            "{{\n  \"source\": {},\n  \"prod_fns_total\": {},\n  \"prod_fns_clean\": {},\n  \"test_fns_total\": {},\n  \"macros_expanded\": {},\n  \"comments_emitted\": {},\n  \"comments_total\": {},\n  \"uses_trusted\": {},\n  \"obligations_count\": {},\n  \"diagnostics\": {}\n}}",
            json::quote(&translated.source_path),
            translated.prod_fn_count(),
            translated.clean_prod_fn_count(),
            translated.test_fn_count(),
            translated.macros_expanded,
            translated.comments_emitted,
            translated.comments_total,
            translated.uses_trusted,
            translated.obligations.len(),
            {
                let mut arr = String::new();
                json::write_str_array(&mut arr, &codes);
                arr
            }
        );
    }
    Ok(())
}

fn cmd_crate(args: &[String]) -> Result<(), String> {
    let Some(crate_dir) = args.first() else {
        return Err("missing <crate_dir>".to_owned());
    };
    let mut out_dir = None;
    let mut opts = MigrateOptions::default();
    let mut as_json = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                out_dir = Some(PathBuf::from(args.get(i).ok_or("missing value for -o")?));
            }
            "--check-rust" => opts.check_rust = true,
            "--check-with" => {
                i += 1;
                opts.verify_with_slime = Some(PathBuf::from(args.get(i).ok_or("missing value for --check-with")?));
            }
            "--no-tests" => {
                opts.translate_tests = false;
                opts.run_slime_tests = false;
            }
            "--no-run-tests" => opts.run_slime_tests = false,
            "--no-macros" => opts.expand_macros = false,
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let out = out_dir.ok_or("missing -o <out_dir>")?;
    let report = translate_crate(Path::new(crate_dir), &out, &opts).map_err(|e| e.to_string())?;
    if as_json {
        print!("{}", report.to_json());
    } else {
        println!("{}", report.to_human());
    }
    Ok(())
}

fn cmd_batch(args: &[String]) -> Result<(), String> {
    let Some(list_path) = args.first() else {
        return Err("missing <dir_list_file>".to_owned());
    };
    let mut out_root = None;
    let mut opts = MigrateOptions::default();
    let mut as_json = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                out_root = Some(PathBuf::from(args.get(i).ok_or("missing value for -o")?));
            }
            "--check-with" => {
                i += 1;
                opts.verify_with_slime = Some(PathBuf::from(args.get(i).ok_or("missing value for --check-with")?));
            }
            "--no-tests" => {
                opts.translate_tests = false;
                opts.run_slime_tests = false;
            }
            "--no-run-tests" => opts.run_slime_tests = false,
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let root = out_root.ok_or("missing -o <out_root>")?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let list_text = fs::read_to_string(list_path).map_err(|e| e.to_string())?;
    let mut reports: Vec<CrateReport> = Vec::new();
    for line in list_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let crate_dir = Path::new(trimmed);
        let slug = crate_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("crate");
        let dest = root.join(slug);
        match translate_crate(crate_dir, &dest, &opts) {
            Ok(rep) => {
                if !as_json {
                    println!("{}", rep.to_human());
                }
                reports.push(rep);
            }
            Err(e) => {
                eprintln!("skipped {trimmed}: {e}");
            }
        }
    }

    let total_prod: usize = reports.iter().map(|r| r.prod_fns_total).sum();
    let clean_prod: usize = reports.iter().map(|r| r.prod_fns_clean).sum();
    let trusted_only_dirty: usize = reports.iter().map(|r| r.trusted_only_dirty_prod).sum();
    let mut diag_counts = std::collections::BTreeMap::<String, usize>::new();
    let mut dirty_prod_by_diag = std::collections::BTreeMap::<String, usize>::new();
    for r in &reports {
        for (k, v) in &r.diag_counts {
            *diag_counts.entry(k.clone()).or_insert(0) += v;
        }
        for (k, v) in &r.dirty_prod_by_diag {
            *dirty_prod_by_diag.entry(k.clone()).or_insert(0) += v;
        }
    }
    let check_ok = reports
        .iter()
        .filter(|r| r.slime_check.as_ref().is_some_and(|s| s.check_ok))
        .count();
    let pct = if total_prod == 0 {
        100.0
    } else {
        (clean_prod as f64 / total_prod as f64) * 100.0
    };
    if as_json {
        let mut diag_json = String::from("{");
        for (idx, (k, v)) in diag_counts.iter().enumerate() {
            if idx > 0 {
                diag_json.push(',');
            }
            diag_json.push(' ');
            json::write_str(&mut diag_json, k);
            diag_json.push_str(&format!(": {v}"));
        }
        if !diag_counts.is_empty() {
            diag_json.push(' ');
        }
        diag_json.push('}');
        let mut dirty_json = String::from("{");
        for (idx, (k, v)) in dirty_prod_by_diag.iter().enumerate() {
            if idx > 0 {
                dirty_json.push(',');
            }
            dirty_json.push(' ');
            json::write_str(&mut dirty_json, k);
            dirty_json.push_str(&format!(": {v}"));
        }
        if !dirty_prod_by_diag.is_empty() {
            dirty_json.push(' ');
        }
        dirty_json.push('}');
        println!(
            "{{\n  \"crates\": {},\n  \"prod_fns_total\": {total_prod},\n  \"prod_fns_clean\": {clean_prod},\n  \"trusted_only_dirty_prod\": {trusted_only_dirty},\n  \"clean_prod_pct\": {pct:.2},\n  \"slime_check_ok\": {check_ok},\n  \"diag_counts\": {diag_json},\n  \"dirty_prod_by_diag\": {dirty_json},\n  \"items\": [",
            reports.len()
        );
        for (idx, r) in reports.iter().enumerate() {
            let sep = if idx + 1 == reports.len() { "" } else { "," };
            println!("{}{sep}", r.to_json().trim_end());
        }
        println!("  ]\n}}");
    } else {
        println!(
            "TOTAL: {} crates, prod_clean={clean_prod}/{total_prod} ({pct:.2}%), trusted_only_dirty={trusted_only_dirty}, slime_check_ok={check_ok}/{}",
            reports.len(),
            reports.len()
        );
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("usage: verify <rust_bin> <slime_bin> [--arg <val>]... [--iters <N>] [--json]".to_owned());
    }
    let rust_bin = Path::new(&args[0]);
    let slime_bin = Path::new(&args[1]);
    let mut case_args = Vec::new();
    let mut iters = 5usize;
    let mut as_json = false;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--arg" => {
                i += 1;
                case_args.push(args.get(i).ok_or("missing value for --arg")?.clone());
            }
            "--iters" => {
                i += 1;
                iters = args
                    .get(i)
                    .ok_or("missing value for --iters")?
                    .parse::<usize>()
                    .map_err(|_| "invalid integer for --iters")?;
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let cases = vec![case_args];
    let rep = compare_executables(rust_bin, slime_bin, &cases, iters)?;
    if as_json {
        print!("{}", rep.to_json());
    } else {
        println!(
            "match={} rust={:.3}ms slime={:.3}ms delta={:+.2}% within_5pct={}",
            rep.outputs_match, rep.rust_ms, rep.slime_ms, rep.speed_delta_pct, rep.within_5pct
        );
    }
    if !rep.outputs_match {
        return Err(rep.mismatch.unwrap_or_else(|| "output mismatch".to_owned()));
    }
    Ok(())
}
