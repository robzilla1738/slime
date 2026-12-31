//! `slime publish` command declaration and implementation.

use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{rehearse_publish, Ed25519Keypair, RehearseOptions, TargetKind};

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"publish"##,
    about: r##"Run pre-publish check, Trust Card, semver diff, or local staged rehearsal"##,
    help: &[
        HelpBlock { order: 126, text: r##"  publish [<pkg_dir>] --dry-run|--rehearse [--baseline OLD] [--consumer DIR]...
          [--stage-registry DIR] [--owner-key-file PATH] [--log-key-file PATH]
          [--target native|web] [--require-docs] [--require-license]
          [--require-slime-compat] [--offline] [--json]
                                                 Run pre-publish check, Trust Card, docs/compat checks & staged rehearsal"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--dry-run"##], value: None, help: r##"Run local publish checks without network"## },
        OptionSpec { flags: &[r##"--rehearse"##], value: None, help: r##"Run full local author publication rehearsal"## },
        OptionSpec { flags: &[r##"--baseline"##], value: Some(r##"OLD"##), help: r##"Compare against a baseline package"## },
        OptionSpec { flags: &[r##"--consumer"##], value: Some(r##"DIR"##), help: r##"Check downstream consumer compatibility (repeatable)"## },
        OptionSpec { flags: &[r##"--stage-registry"##], value: Some(r##"DIR"##), help: r##"Stage a signed release into a local directory registry"## },
        OptionSpec { flags: &[r##"--owner-key-file"##], value: Some(r##"PATH"##), help: r##"File containing 64-hex-char Ed25519 owner seed"## },
        OptionSpec { flags: &[r##"--log-key-file"##], value: Some(r##"PATH"##), help: r##"File containing 64-hex-char Ed25519 registry log seed"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"TARGET"##), help: r##"Target platform native|web"## },
        OptionSpec { flags: &[r##"--require-docs"##], value: None, help: r##"Require README.md and /// docs on all public items"## },
        OptionSpec { flags: &[r##"--require-license"##], value: None, help: r##"Require explicit [package] license"## },
        OptionSpec { flags: &[r##"--require-slime-compat"##], value: None, help: r##"Require explicit [package] slime compatibility range"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Reject remote URLs and stay strictly offline"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,dry_run,breaking,changes,status,trust_card" },
    agent: None,
    run,
};

struct PublishArgs {
    pkg_path: String,
    dry_run: bool,
    rehearse: bool,
    baseline: Option<String>,
    consumers: Vec<PathBuf>,
    stage_registry: Option<PathBuf>,
    owner_key_file: Option<PathBuf>,
    log_key_file: Option<PathBuf>,
    target: TargetKind,
    require_docs: bool,
    require_license: bool,
    require_slime_compat: bool,
    offline: bool,
    json: bool,
}

fn has_url_scheme(val: &str) -> bool {
    let s = val.trim_start();
    let Some(colon) = s.find("://") else {
        return false;
    };
    let mut chars = s[..colon].chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn reject_remote(val: &str, flag: &str) -> Result<(), String> {
    if has_url_scheme(val) {
        return Err(format!("`{flag}` must be a local path in offline mode (got `{val}`)"));
    }
    Ok(())
}

fn load_keypair_hex_file(path: &Path, flag: &str) -> Result<Ed25519Keypair, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read {flag} `{}`: {e}", path.display()))?;
    let hex = raw.trim();
    if hex.len() != 64 {
        return Err(format!("{flag} `{}` must contain exactly 64 hex characters (32-byte Ed25519 seed)", path.display()));
    }
    let mut seed = [0u8; 32];
    for (i, slot) in seed.iter_mut().enumerate() {
        let byte_str = &hex[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(byte_str, 16)
            .map_err(|_| format!("{flag} `{}` contains invalid hex byte `{byte_str}`", path.display()))?;
    }
    Ok(Ed25519Keypair::from_seed(seed))
}

fn parse_publish(args: &[String]) -> Result<PublishArgs, String> {
    let mut pkg_path = ".".to_owned();
    let mut has_path = false;
    let mut dry_run = false;
    let mut rehearse = false;
    let mut baseline = None;
    let mut consumers = Vec::new();
    let mut stage_registry = None;
    let mut owner_key_file = None;
    let mut log_key_file = None;
    let mut target = TargetKind::Native;
    let mut require_docs = false;
    let mut require_license = false;
    let mut require_slime_compat = false;
    let mut offline = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry_run = true,
            "--rehearse" => rehearse = true,
            "--baseline" => {
                let v = next_arg(args, &mut i, "--baseline")?;
                reject_remote(&v, "--baseline")?;
                baseline = Some(v);
            }
            "--consumer" => {
                let v = next_arg(args, &mut i, "--consumer")?;
                reject_remote(&v, "--consumer")?;
                consumers.push(PathBuf::from(v));
                rehearse = true;
            }
            "--stage-registry" => {
                let v = next_arg(args, &mut i, "--stage-registry")?;
                reject_remote(&v, "--stage-registry")?;
                stage_registry = Some(PathBuf::from(v));
                rehearse = true;
            }
            "--owner-key-file" => {
                let v = next_arg(args, &mut i, "--owner-key-file")?;
                reject_remote(&v, "--owner-key-file")?;
                owner_key_file = Some(PathBuf::from(v));
                rehearse = true;
            }
            "--log-key-file" => {
                let v = next_arg(args, &mut i, "--log-key-file")?;
                reject_remote(&v, "--log-key-file")?;
                log_key_file = Some(PathBuf::from(v));
                rehearse = true;
            }
            "--target" => {
                let t = next_arg(args, &mut i, "--target")?;
                target = match t.as_str() {
                    "native" => TargetKind::Native,
                    "web" => TargetKind::Web,
                    other => return Err(format!("invalid --target `{other}` (expected native or web)")),
                };
                rehearse = true;
            }
            "--require-docs" => {
                require_docs = true;
                rehearse = true;
            }
            "--require-license" => {
                require_license = true;
                rehearse = true;
            }
            "--require-slime-compat" => {
                require_slime_compat = true;
                rehearse = true;
            }
            "--offline" => offline = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime publish`")),
            p => {
                if has_path {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                reject_remote(p, "package path")?;
                has_path = true;
                pkg_path = p.to_owned();
            }
        }
        i += 1;
    }
    Ok(PublishArgs {
        pkg_path,
        dry_run,
        rehearse,
        baseline,
        consumers,
        stage_registry,
        owner_key_file,
        log_key_file,
        target,
        require_docs,
        require_license,
        require_slime_compat,
        offline,
        json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_publish(args).map_err(CliError::usage)?;
    let _ = a.offline;
    if !a.rehearse {
        return crate::v05_cli::cmd_publish(&a.pkg_path, a.dry_run, a.baseline.as_deref(), a.json)
            .map_err(CliError::runtime);
    }
    let owner_key = a
        .owner_key_file
        .as_ref()
        .map(|p| load_keypair_hex_file(p, "--owner-key-file"))
        .transpose()
        .map_err(CliError::usage)?;
    let log_key = a
        .log_key_file
        .as_ref()
        .map(|p| load_keypair_hex_file(p, "--log-key-file"))
        .transpose()
        .map_err(CliError::usage)?;
    let report = rehearse_publish(&RehearseOptions {
        package_dir: PathBuf::from(&a.pkg_path),
        baseline_dir: a.baseline.map(PathBuf::from),
        consumers: a.consumers,
        target: a.target,
        stage_registry_dir: a.stage_registry,
        owner_key,
        log_key,
        require_docs: a.require_docs,
        require_license: a.require_license,
        require_slime_compat: a.require_slime_compat,
    })
    .map_err(CliError::runtime)?;
    if a.json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.to_human());
    }
    Ok(if report.passed {
        0
    } else if report.breaking {
        3
    } else {
        1
    })
}
