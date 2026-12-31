//! `slime script` command for single-file scripts, local locked dependencies,
//! declared effect inspection, and compilation to standalone optimized executables (`Y08`).

use std::fs;
use std::path::PathBuf;

use slime_lower::BuildProfile;
use slime_pkg::TargetKind;

use crate::cap_providers::RunIoConfig;
use crate::cli::*;
use crate::commands::json_escape;
use crate::commands::shared::next_arg;
use crate::scripting::{
    compile_script_executable, grants_to_json, prepare_script, run_script, try_parse_grant_flag,
    validate_io_config, ScriptBackend,
};

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"script"##,
    about: r##"Run, check, lock, inspect effects, or compile a single-file Slime script"##,
    help: &[HelpBlock {
        order: 141,
        text: r##"  script <run|check|compile|lock|effects> <file.slime> [--backend vm|jit|native]
         [--locked] [--offline] [--release|--dev] [--opt size|speed] [-o PATH]
         [--grant-fs DIR [--grant-fs-ro]] [--grant-net SPEC] [--grant-db PATH]
         [--io-mode os|memory|recorded|failing] [--json] [-- <args>...]
                                                 Single-file script runner, lockfile, and native compiler"##,
    }],
    options: &[
        OptionSpec { flags: &[r##"--backend"##], value: Some(r##"vm|jit|native"##), help: r##"Execution backend for `script run`"## },
        OptionSpec { flags: &[r##"--locked"##], value: None, help: r##"Enforce <file>.lock verification"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Forbid non-local fetches"## },
        OptionSpec { flags: &[r##"--release"##], value: None, help: r##"Compile optimized stripped executable"## },
        OptionSpec { flags: &[r##"--dev"##], value: None, help: r##"Compile unoptimized dev executable"## },
        OptionSpec { flags: &[r##"--opt"##], value: Some(r##"size|speed"##), help: r##"Release optimization preference"## },
        OptionSpec { flags: &[r##"-o"##, r##"--out"##], value: Some(r##"PATH"##), help: r##"Output executable path for `script compile`"## },
        OptionSpec { flags: &[r##"--io-mode"##], value: Some(r##"os|memory|recorded|failing"##), help: r##"Provider I/O mode"## },
        OptionSpec { flags: &[r##"--grant-fs"##], value: Some(r##"DIR"##), help: r##"Read-write filesystem grant"## },
        OptionSpec { flags: &[r##"--grant-fs-ro"##], value: None, help: r##"Make preceding filesystem grant read-only"## },
        OptionSpec { flags: &[r##"--grant-net"##], value: Some(r##"SPEC"##), help: r##"Network grant (repeatable)"## },
        OptionSpec { flags: &[r##"--grant-db"##], value: Some(r##"PATH"##), help: r##"Database grant"## },
        OptionSpec { flags: &[r##"--record-io"##], value: Some(r##"PATH"##), help: r##"Record provider I/O transcript"## },
        OptionSpec { flags: &[r##"--replay-io"##], value: Some(r##"PATH"##), help: r##"Replay provider I/O transcript"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "ok,action,file,exit_code,stdout,stderr,effects,grants,lockfile,output,raw_bytes,elapsed_ms",
    },
    agent: None,
    run,
};

enum ScriptAction {
    Run,
    Check,
    Compile,
    Lock,
    Effects,
}

struct ScriptArgs {
    action: ScriptAction,
    file: String,
    backend: ScriptBackend,
    locked: bool,
    offline: bool,
    release: bool,
    opt_size: bool,
    out: Option<PathBuf>,
    io_cfg: RunIoConfig,
    json: bool,
    script_args: Vec<String>,
}

fn parse_args(raw: &[String]) -> Result<ScriptArgs, String> {
    let mut action_opt = None;
    let mut file_opt = None;
    let mut backend = ScriptBackend::Vm;
    let mut locked = false;
    let mut offline = false;
    let mut release = true;
    let mut opt_size = false;
    let mut out = None;
    let mut io_cfg = RunIoConfig::default();
    let mut json = false;
    let mut script_args = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == "--" {
            script_args.extend(raw[i + 1..].iter().cloned());
            break;
        }
        if try_parse_grant_flag(raw, &mut i, &mut io_cfg)? {
            i += 1;
            continue;
        }
        match raw[i].as_str() {
            "--backend" => {
                let b = next_arg(raw, &mut i, "--backend")?;
                backend = match b.as_str() {
                    "vm" => ScriptBackend::Vm,
                    "jit" => ScriptBackend::Jit,
                    "native" => ScriptBackend::Native,
                    _ => return Err(format!("unknown backend `{b}` (expected vm|jit|native)")),
                };
            }
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--release" => release = true,
            "--dev" => release = false,
            "--opt" => {
                let mode = next_arg(raw, &mut i, "--opt")?;
                opt_size = match mode.as_str() {
                    "size" => true,
                    "speed" => false,
                    _ => return Err(format!("invalid `--opt` `{mode}` (expected size|speed)")),
                };
            }
            "-o" | "--out" => out = Some(PathBuf::from(next_arg(raw, &mut i, "--out")?)),
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(format!("unknown option `{flag}` for `slime script`"));
            }
            pos => {
                if action_opt.is_none() {
                    action_opt = Some(match pos {
                        "run" => ScriptAction::Run,
                        "check" => ScriptAction::Check,
                        "compile" => ScriptAction::Compile,
                        "lock" => ScriptAction::Lock,
                        "effects" => ScriptAction::Effects,
                        other => {
                            return Err(format!(
                                "unknown `slime script` action `{other}` (expected run|check|compile|lock|effects)"
                            ));
                        }
                    });
                } else if file_opt.is_none() {
                    file_opt = Some(pos.to_owned());
                } else {
                    return Err(format!("unexpected extra argument `{pos}` (pass script args after `--`)"));
                }
            }
        }
        i += 1;
    }
    validate_io_config(&io_cfg)?;
    let action = action_opt
        .ok_or_else(|| "missing action for `slime script` (run|check|compile|lock|effects)".to_owned())?;
    let file = file_opt.ok_or_else(|| "missing <file.slime> for `slime script`".to_owned())?;
    Ok(ScriptArgs {
        action,
        file,
        backend,
        locked,
        offline,
        release,
        opt_size,
        out,
        io_cfg,
        json,
        script_args,
    })
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let args = parse_args(raw).map_err(CliError::usage)?;
    let profile = match args.action {
        ScriptAction::Compile if args.release => BuildProfile::Release,
        _ => BuildProfile::Dev,
    };
    let prepared = prepare_script(
        &args.file,
        args.locked,
        args.offline,
        TargetKind::Native,
        profile,
        args.json,
    )
    .map_err(CliError::runtime)?;

    match args.action {
        ScriptAction::Check => {
            if args.json {
                let lock_j = prepared
                    .lockfile
                    .as_ref()
                    .map(|_| format!("\"{}\"", json_escape(&prepared.lock_path.to_string_lossy())))
                    .unwrap_or_else(|| "null".to_owned());
                println!(
                    r#"{{"ok":true,"action":"check","file":"{}","effects":{},"lockfile":{lock_j}}}"#,
                    json_escape(&args.file),
                    prepared.effects.to_json()
                );
            } else {
                println!(
                    "ok: {} (caps: {})",
                    args.file,
                    if prepared.effects.direct_caps.is_empty() && prepared.effects.dependency_caps.is_empty() {
                        "pure".to_owned()
                    } else {
                        prepared
                            .effects
                            .direct_caps
                            .union(&prepared.effects.dependency_caps)
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                );
            }
            Ok(0)
        }
        ScriptAction::Effects => {
            if args.json {
                println!(
                    r#"{{"ok":true,"action":"effects","file":"{}","effects":{},"grants":{}}}"#,
                    json_escape(&args.file),
                    prepared.effects.to_json(),
                    grants_to_json(&args.io_cfg)
                );
            } else {
                let fmt_set = |s: &std::collections::BTreeSet<String>| {
                    if s.is_empty() {
                        "none".to_owned()
                    } else {
                        s.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
                    }
                };
                println!("script: {}", args.file);
                println!("direct capabilities: {}", fmt_set(&prepared.effects.direct_caps));
                println!("dependency capabilities: {}", fmt_set(&prepared.effects.dependency_caps));
                println!(
                    "required grants: {}",
                    if prepared.effects.required_grants.is_empty() {
                        "none".to_owned()
                    } else {
                        prepared.effects.required_grants.join(", ")
                    }
                );
            }
            Ok(0)
        }
        ScriptAction::Lock => {
            let Some(lock) = &prepared.lockfile else {
                return Err(CliError::runtime(format!(
                    "script `{}` declares no `//! ```slime.toml` manifest dependencies to lock",
                    args.file
                )));
            };
            fs::write(&prepared.lock_path, lock.to_toml()).map_err(|e| {
                CliError::runtime(format!(
                    "failed to write `{}`: {e}",
                    prepared.lock_path.display()
                ))
            })?;
            if args.json {
                println!(
                    r#"{{"ok":true,"action":"lock","file":"{}","lockfile":"{}","packages":{}}}"#,
                    json_escape(&args.file),
                    json_escape(&prepared.lock_path.to_string_lossy()),
                    lock.packages.len()
                );
            } else {
                println!(
                    "locked {} ({} package(s))",
                    prepared.lock_path.display(),
                    lock.packages.len()
                );
            }
            Ok(0)
        }
        ScriptAction::Compile => {
            let out_path = args.out.unwrap_or_else(|| {
                let parent = prepared
                    .path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."));
                parent.join(format!("{}{}", prepared.stem, std::env::consts::EXE_SUFFIX))
            });
            let (bin, raw_bytes) =
                compile_script_executable(&prepared, &out_path, args.release, args.opt_size)
                    .map_err(CliError::runtime)?;
            if args.json {
                println!(
                    r#"{{"ok":true,"action":"compile","file":"{}","output":"{}","raw_bytes":{raw_bytes},"release":{},"effects":{}}}"#,
                    json_escape(&args.file),
                    json_escape(&bin.to_string_lossy()),
                    args.release,
                    prepared.effects.to_json()
                );
            } else {
                println!("built {} ({raw_bytes} B)", bin.display());
            }
            Ok(0)
        }
        ScriptAction::Run => {
            let outcome = run_script(&prepared, &args.io_cfg, args.backend, &args.script_args)
                .map_err(CliError::runtime)?;
            if args.json {
                let backend_s = match args.backend {
                    ScriptBackend::Vm => "vm",
                    ScriptBackend::Jit => "jit",
                    ScriptBackend::Native => "native",
                };
                println!(
                    r#"{{"ok":{},"action":"run","backend":"{backend_s}","file":"{}","exit_code":{},"stdout":"{}","stderr":"{}","result":{},"effects":{},"grants":{},"elapsed_ms":{:.3}}}"#,
                    outcome.exit_code == 0,
                    json_escape(&args.file),
                    outcome.exit_code,
                    json_escape(&outcome.stdout),
                    json_escape(&outcome.stderr),
                    outcome.result_json,
                    prepared.effects.to_json(),
                    grants_to_json(&args.io_cfg),
                    outcome.elapsed_ms
                );
            } else {
                if !outcome.stdout.is_empty() {
                    print!("{}", outcome.stdout);
                }
                if !outcome.stderr.is_empty() {
                    eprint!("{}", outcome.stderr);
                }
            }
            Ok(outcome.exit_code)
        }
    }
}
