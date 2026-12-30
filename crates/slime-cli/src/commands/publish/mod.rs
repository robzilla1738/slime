//! `slime publish` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"publish"##,
    about: r##"Run pre-publish check, Trust Card & semver diff"##,
    help: &[
        HelpBlock { order: 126, text: r##"  publish [<pkg_dir>] --dry-run [--baseline OLD] [--json]
                                                 Run pre-publish check, Trust Card & semver diff"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--dry-run"##], value: None, help: r##"Run local publish checks without network"## },
        OptionSpec { flags: &[r##"--baseline"##], value: Some(r##"OLD"##), help: r##"Compare against a baseline package"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,dry_run,breaking,changes,status,trust_card" },
    agent: None,
    run,
};

struct PublishArgs { pkg_path: String, dry_run: bool, baseline: Option<String>, json: bool }

fn parse_publish(args: &[String]) -> Result<PublishArgs, String> {
    let mut pkg_path = ".".to_owned();
    let mut has_path = false;
    let mut dry_run = false;
    let mut baseline = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry_run = true,
            "--baseline" => baseline = Some(next_arg(args, &mut i, "--baseline")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime publish`")),
            p => {
                if has_path {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                has_path = true;
                pkg_path = p.to_owned();
            }
        }
        i += 1;
    }
    Ok(PublishArgs { pkg_path, dry_run, baseline, json })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_publish(args).map_err(CliError::usage)?;
    crate::v05_cli::cmd_publish(&a.pkg_path, a.dry_run, a.baseline.as_deref(), a.json).map_err(CliError::runtime)
}
