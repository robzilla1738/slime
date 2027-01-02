//! CLI entrypoint for `slime-port`, sharing Z01's checking and differential verification layer.

use slime_migrate::json;
use slime_port::{
    compare_executables, format_count_map, port_package, port_source, PortOptions,
    PortPackageReport, SourceLang,
};
use std::collections::BTreeMap;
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
        "pkg" => cmd_pkg(&args[1..]),
        "batch" => cmd_batch(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        other => Err(format!(
            "unknown subcommand `{other}` (expected file, pkg, batch, or verify)"
        )),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("slime-port error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "slime-port — translate Blood, C, Go, and TypeScript to Slime (sharing Z01 checking)\n\
         \n\
         Usage:\n\
           slime-port file <input> [--lang blood|c|go|ts] [-o <out.slime>] [--json]\n\
           slime-port pkg <lang> <pkg_dir> -o <out_dir> [--c-opaque-addresses] [--check-with <slime>] [--no-tests] [--json]\n\
             --c-opaque-addresses  Use process-local identity salts for intptr_t/uintptr_t casts in C main(argc,argv). Only for opaque seed inputs.\n\
           slime-port batch <lang> <dir_list_file> -o <out_root> [--check-with <slime>] [--no-tests] [--json]\n\
           slime-port verify <ref_bin> <slime_bin> [--arg <val>]... [--iters <N>] [--json]"
    );
}

fn cmd_file(args: &[String]) -> Result<(), String> {
    let Some(input) = args.first() else {
        return Err("missing <input>".to_owned());
    };
    let in_path = Path::new(input);
    let mut lang = SourceLang::from_path(in_path);
    let mut out_path = None;
    let mut as_json = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--lang" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --lang")?;
                lang = Some(SourceLang::parse(raw).ok_or_else(|| format!("unknown language `{raw}`"))?);
            }
            "-o" | "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(args.get(i).ok_or("missing value for -o")?));
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let lang = lang.ok_or("could not infer language from extension; pass --lang blood|c|go|ts")?;
    let src = fs::read_to_string(in_path).map_err(|e| format!("read {input}: {e}"))?;
    let module = port_source(lang, &src, input, lang.is_test_file(in_path)).map_err(|e| e.to_string())?;
    if let Some(out) = out_path {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(&out, &module.slime_source).map_err(|e| e.to_string())?;
    } else if !as_json {
        print!("{}", module.slime_source);
    }
    if as_json {
        let codes: Vec<String> = module.diagnostics.iter().map(|d| d.code.clone()).collect();
        let caps: Vec<String> = module.capabilities.iter().cloned().collect();
        let mut codes_json = String::new();
        json::write_str_array(&mut codes_json, &codes);
        let mut caps_json = String::new();
        json::write_str_array(&mut caps_json, &caps);
        println!(
            "{{\n  \"lang\": {},\n  \"source\": {},\n  \"prod_fns_total\": {},\n  \"prod_fns_clean\": {},\n  \"test_fns_total\": {},\n  \"test_fns_clean\": {},\n  \"comments_emitted\": {},\n  \"comments_total\": {},\n  \"result_conversions\": {},\n  \"capabilities\": {caps_json},\n  \"uses_trusted\": {},\n  \"obligations_count\": {},\n  \"diagnostics\": {codes_json}\n}}",
            json::quote(lang.as_str()),
            json::quote(&module.source_path),
            module.prod_fn_count(),
            module.clean_prod_fn_count(),
            module.test_fn_count(),
            module.clean_test_fn_count(),
            module.comments_emitted,
            module.comments_total,
            module.result_conversions,
            module.uses_trusted,
            module.obligations.len(),
        );
    }
    Ok(())
}

fn cmd_pkg(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("usage: pkg <lang> <pkg_dir> -o <out_dir> [--check-with <slime>] [--no-tests] [--json]".to_owned());
    }
    let lang = SourceLang::parse(&args[0]).ok_or_else(|| format!("unknown language `{}`", args[0]))?;
    let pkg_dir = Path::new(&args[1]);
    let mut out_dir = None;
    let mut opts = PortOptions::default();
    let mut as_json = false;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                out_dir = Some(PathBuf::from(args.get(i).ok_or("missing value for -o")?));
            }
            "--check-with" => {
                i += 1;
                opts.verify_with_slime = Some(PathBuf::from(args.get(i).ok_or("missing value for --check-with")?));
            }
            "--no-tests" => {
                opts.translate_tests = false;
                opts.run_slime_tests = false;
            }
            "--c-opaque-addresses" if lang == SourceLang::C => opts.c_opaque_addresses = true,
            "--no-run-tests" => opts.run_slime_tests = false,
            "--json" => as_json = true,
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    let out = out_dir.ok_or("missing -o <out_dir>")?;
    let report = port_package(lang, pkg_dir, &out, &opts).map_err(|e| e.to_string())?;
    if as_json {
        print!("{}", report.to_json());
    } else {
        println!("{}", report.to_human());
    }
    Ok(())
}

fn cmd_batch(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("usage: batch <lang> <dir_list_file> -o <out_root> [--check-with <slime>] [--no-tests] [--json]".to_owned());
    }
    let lang = SourceLang::parse(&args[0]).ok_or_else(|| format!("unknown language `{}`", args[0]))?;
    let list_path = Path::new(&args[1]);
    let mut out_root = None;
    let mut opts = PortOptions::default();
    let mut as_json = false;
    let mut i = 2usize;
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
    let mut reports: Vec<PortPackageReport> = Vec::new();
    for line in list_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let dir = Path::new(trimmed);
        let slug = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pkg");
        let dest = root.join(slug);
        match port_package(lang, dir, &dest, &opts) {
            Ok(rep) => {
                if !as_json {
                    println!("{}", rep.to_human());
                }
                reports.push(rep);
            }
            Err(e) => eprintln!("skipped {trimmed}: {e}"),
        }
    }

    let total_prod: usize = reports.iter().map(|r| r.prod_fns_total).sum();
    let clean_prod: usize = reports.iter().map(|r| r.prod_fns_clean).sum();
    let total_test: usize = reports.iter().map(|r| r.test_fns_total).sum();
    let clean_test: usize = reports.iter().map(|r| r.test_fns_clean).sum();
    let parse_errors: usize = reports.iter().map(|r| r.parse_errors).sum();
    let files_total: usize = reports.iter().map(|r| r.files_total).sum();
    let check_ok = reports
        .iter()
        .filter(|r| r.slime_check.as_ref().is_some_and(|s| s.check_ok))
        .count();
    let mut diag_counts = BTreeMap::new();
    let mut dirty_prod_by_diag = BTreeMap::new();
    for r in &reports {
        for (k, v) in &r.diag_counts {
            *diag_counts.entry(k.clone()).or_insert(0) += v;
        }
        for (k, v) in &r.dirty_prod_by_diag {
            *dirty_prod_by_diag.entry(k.clone()).or_insert(0) += v;
        }
    }
    let pct = if total_prod == 0 {
        if parse_errors > 0 { 0.0 } else { 100.0 }
    } else {
        (clean_prod as f64 / total_prod as f64) * 100.0
    };
    if as_json {
        println!(
            "{{\n  \"lang\": {},\n  \"packages\": {},\n  \"files_total\": {files_total},\n  \"parse_errors\": {parse_errors},\n  \"prod_fns_total\": {total_prod},\n  \"prod_fns_clean\": {clean_prod},\n  \"clean_prod_pct\": {pct:.2},\n  \"test_fns_total\": {total_test},\n  \"test_fns_clean\": {clean_test},\n  \"slime_check_ok\": {check_ok},\n  \"diag_counts\": {},\n  \"dirty_prod_by_diag\": {},\n  \"items\": [",
            json::quote(lang.as_str()),
            reports.len(),
            format_count_map(&diag_counts),
            format_count_map(&dirty_prod_by_diag),
        );
        for (idx, r) in reports.iter().enumerate() {
            let sep = if idx + 1 == reports.len() { "" } else { "," };
            println!("{}{sep}", r.to_json().trim_end());
        }
        println!("  ]\n}}");
    } else {
        println!(
            "TOTAL [{}]: {} pkgs, files={files_total}, parse_err={parse_errors}, prod_clean={clean_prod}/{total_prod} ({pct:.2}%), test_clean={clean_test}/{total_test}, slime_check_ok={check_ok}/{}",
            lang.as_str(),
            reports.len(),
            reports.len()
        );
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("usage: verify <ref_bin> <slime_bin> [--arg <val>]... [--iters <N>] [--json]".to_owned());
    }
    let ref_bin = Path::new(&args[0]);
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
    let rep = compare_executables(ref_bin, slime_bin, &[case_args], iters)?;
    if as_json {
        print!("{}", rep.to_json());
    } else {
        println!(
            "match={} ref={:.3}ms slime={:.3}ms delta={:+.2}% within_5pct={}",
            rep.outputs_match, rep.rust_ms, rep.slime_ms, rep.speed_delta_pct, rep.within_5pct
        );
    }
    if !rep.outputs_match {
        return Err(rep.mismatch.unwrap_or_else(|| "output mismatch".to_owned()));
    }
    Ok(())
}
