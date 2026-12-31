//! CLI frontend for `slime-bind-registers`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use slime_bind_registers::{generate_bundle, ChipFamily, SlimeEmitOptions};

struct CliArgs {
    input: PathBuf,
    out_dir: Option<PathBuf>,
    family: ChipFamily,
    bus_module: Option<String>,
    emit_c: bool,
    emit_tests: bool,
    verify_slime: Option<PathBuf>,
    check_only: bool,
    json: bool,
}

fn usage() -> &'static str {
    "usage: slime-bind-registers <input.svd> --arch <arm-cortex-m|riscv32|xtensa-lx6|xtensa-lx7> [--out DIR] [--bus-module MOD] [--emit-c] [--emit-tests] [--verify-slime FILE] [--check-only] [--json]"
}

fn parse_args() -> Result<CliArgs, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || raw.iter().any(|a| a == "-h" || a == "--help") {
        return Err(usage().to_owned());
    }
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut family: Option<ChipFamily> = None;
    let mut bus_module: Option<String> = None;
    let mut emit_c = false;
    let mut emit_tests = false;
    let mut verify_slime: Option<PathBuf> = None;
    let mut check_only = false;
    let mut json = false;

    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--arch" | "--family" => {
                i += 1;
                let v = raw.get(i).ok_or_else(|| "missing value for --arch".to_owned())?;
                family = Some(
                    ChipFamily::parse(v)
                        .ok_or_else(|| format!("unknown chip family `{v}`\n{}", usage()))?,
                );
            }
            "--out" | "-o" => {
                i += 1;
                let v = raw.get(i).ok_or_else(|| "missing value for --out".to_owned())?;
                out_dir = Some(PathBuf::from(v));
            }
            "--bus-module" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| "missing value for --bus-module".to_owned())?;
                bus_module = Some(v.clone());
            }
            "--verify-slime" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| "missing value for --verify-slime".to_owned())?;
                verify_slime = Some(PathBuf::from(v));
            }
            "--emit-c" => emit_c = true,
            "--emit-tests" => emit_tests = true,
            "--check-only" => check_only = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag `{flag}`\n{}", usage())),
            pos => {
                if input.is_some() {
                    return Err(format!("unexpected extra input `{pos}`\n{}", usage()));
                }
                input = Some(PathBuf::from(pos));
            }
        }
        i += 1;
    }
    Ok(CliArgs {
        input: input.ok_or_else(|| format!("missing <input.svd>\n{}", usage()))?,
        out_dir,
        family: family.ok_or_else(|| format!("missing --arch\n{}", usage()))?,
        bus_module,
        emit_c,
        emit_tests,
        verify_slime,
        check_only,
        json,
    })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let xml = fs::read_to_string(&args.input)
        .map_err(|e| format!("failed to read `{}`: {e}", args.input.display()))?;
    let opts = SlimeEmitOptions {
        bus_module: args.bus_module,
        emit_tests: args.emit_tests,
    };
    let bundle = generate_bundle(&xml, args.family, &opts).map_err(|e| e.to_string())?;

    if let Some(verify_path) = &args.verify_slime {
        let existing = fs::read_to_string(verify_path)
            .map_err(|e| format!("failed to read `{}`: {e}", verify_path.display()))?;
        if existing != bundle.slime_source {
            return Err(format!(
                "generated Slime bindings drift from `{}` (regenerate with slime-bind-registers)",
                verify_path.display()
            ));
        }
    }

    if !args.check_only {
        if let Some(out_dir) = &args.out_dir {
            fs::create_dir_all(out_dir)
                .map_err(|e| format!("failed to create `{}`: {e}", out_dir.display()))?;
            let stem = bundle.device.name.to_ascii_lowercase();
            fs::write(out_dir.join(format!("{stem}_regs.slime")), &bundle.slime_source)
                .map_err(|e| format!("failed to write slime bindings: {e}"))?;
            fs::write(out_dir.join(format!("{stem}_regs.json")), &bundle.manifest_json)
                .map_err(|e| format!("failed to write manifest json: {e}"))?;
            if args.emit_c {
                fs::write(out_dir.join(format!("{stem}_regs.h")), &bundle.c_header)
                    .map_err(|e| format!("failed to write C header: {e}"))?;
            }
        }
    }

    let reg_count: usize = bundle.device.peripherals.iter().map(|p| p.registers.len()).sum();
    if args.json {
        println!("{}", bundle.manifest_json);
    } else {
        println!(
            "ok: {} ({}) {} peripherals, {} registers, sha256={}",
            bundle.device.name,
            args.family.as_str(),
            bundle.device.peripherals.len(),
            reg_count,
            &bundle.svd_sha256[..16],
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
