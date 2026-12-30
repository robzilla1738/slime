//! `slime upgrade` command declaration and implementation.
//!
//! Offline-first advisory check against a machine-readable security feed
//! (`docs/security/advisories/index.json` by default), with optional detached
//! Ed25519 signature verification and `--min-seq` anti-rollback enforcement.

use std::path::{Path, PathBuf};

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"upgrade"##,
    about: r##"Check toolchain and lockfile against a signed security advisory feed"##,
    help: &[
        HelpBlock {
            order: 127,
            text: r##"  upgrade [<dir>] [--advisories FILE] [--advisory-sig FILE] [--advisory-pubkey HEX] [--min-seq N] [--check] [--json]
                                                 Check compiler and slime.lock against a security advisory feed"##,
        },
    ],
    options: &[
        OptionSpec { flags: &[r##"--advisories"##], value: Some(r##"FILE"##), help: r##"Advisory feed JSON (default: docs/security/advisories/index.json)"## },
        OptionSpec { flags: &[r##"--advisory-sig"##], value: Some(r##"FILE"##), help: r##"Detached Ed25519 signature envelope JSON"## },
        OptionSpec { flags: &[r##"--advisory-pubkey"##], value: Some(r##"HEX"##), help: r##"Pinned 32-byte Ed25519 public key (64 hex chars)"## },
        OptionSpec { flags: &[r##"--min-seq"##], value: Some(r##"N"##), help: r##"Reject advisory feeds older than sequence N"## },
        OptionSpec { flags: &[r##"--check"##], value: None, help: r##"Exit 1 when any high/critical advisory matches"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,feed_seq,feed_sha256,signature_verified,verified_pubkey,compiler_version,packages_checked,blocking,matches",
    },
    agent: None,
    run,
};

struct UpgradeFeedArgs {
    dir: Option<String>,
    advisories: Option<String>,
    sig: Option<String>,
    pubkey: Option<String>,
    min_seq: Option<u64>,
    check: bool,
    json: bool,
}

fn parse_args(args: &[String]) -> Result<UpgradeFeedArgs, String> {
    let mut dir = None;
    let mut advisories = None;
    let mut sig = None;
    let mut pubkey = None;
    let mut min_seq = None;
    let mut check = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--advisories" => {
                i += 1;
                advisories = Some(
                    args.get(i)
                        .ok_or_else(|| "`--advisories` requires a file path".to_owned())?
                        .clone(),
                );
            }
            "--advisory-sig" => {
                i += 1;
                sig = Some(
                    args.get(i)
                        .ok_or_else(|| "`--advisory-sig` requires a file path".to_owned())?
                        .clone(),
                );
            }
            "--advisory-pubkey" => {
                i += 1;
                pubkey = Some(
                    args.get(i)
                        .ok_or_else(|| "`--advisory-pubkey` requires a hex key".to_owned())?
                        .clone(),
                );
            }
            "--min-seq" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "`--min-seq` requires a non-negative integer".to_owned())?;
                min_seq = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid `--min-seq` value `{raw}`"))?,
                );
            }
            "--check" => check = true,
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime upgrade`"));
            }
            p => {
                if dir.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                dir = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(UpgradeFeedArgs { dir, advisories, sig, pubkey, min_seq, check, json })
}

fn default_feed_path() -> Result<PathBuf, String> {
    let local = PathBuf::from("docs/security/advisories/index.json");
    if local.is_file() {
        return Ok(local);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(Path::parent) {
            let bundled = root.join("share/slime/security/advisories/index.json");
            if bundled.is_file() {
                return Ok(bundled);
            }
        }
    }
    Err("no advisory feed found; pass `--advisories <file>` (expected docs/security/advisories/index.json)".to_owned())
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_args(args).map_err(CliError::usage)?;
    let feed_path = match a.advisories {
        Some(p) => PathBuf::from(p),
        None => default_feed_path().map_err(CliError::runtime)?,
    };
    let feed = slime_pkg::load_advisory_feed(
        &feed_path,
        a.sig.as_deref().map(Path::new),
        a.pubkey.as_deref(),
        a.min_seq,
    )
    .map_err(CliError::runtime)?;

    let project_dir = PathBuf::from(a.dir.as_deref().unwrap_or("."));
    let lock_path = project_dir.join("slime.lock");
    let lockfile = if lock_path.is_file() {
        Some(slime_pkg::Lockfile::load(&lock_path).map_err(CliError::runtime)?)
    } else if a.dir.is_some() && !project_dir.is_dir() {
        return Err(CliError::runtime(format!(
            "project directory does not exist: {}",
            project_dir.display()
        )));
    } else {
        None
    };

    let report = slime_pkg::check_advisories(&feed, env!("CARGO_PKG_VERSION"), lockfile.as_ref())
        .map_err(CliError::runtime)?;
    if a.json {
        print!("{}", slime_pkg::format_advisory_json(&report));
    } else {
        print!("{}", slime_pkg::format_advisory_human(&report));
    }
    if a.check && report.has_blocking() {
        Ok(1)
    } else {
        Ok(0)
    }
}
