//! `slime verify` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"verify"##,
    about: r##"Verify trusted primitive obligations and workspace bans"##,
    help: &[
        HelpBlock { order: 124, text: r##"  verify [<file|pkg>] [--strict] [--forbid-trusted] [--json]
                                                 Verify trusted obligations and workspace bans"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--strict"##], value: None, help: r##"Fail on unproven obligations"## },
        OptionSpec { flags: &[r##"--forbid-trusted"##], value: None, help: r##"Reject any trusted/unchecked boundary"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,workspace_forbid_trusted,workspace_max_trusted,total_trusted_packages,total_extern_c,total_raw_ptrs,total_trusted_attrs,total_obligations,proven_count,declared_valid_count,runtime_checked_count,unproven_count,failed_count,violations,packages" },
    agent: None,
    run,
};

struct VerifyArgs {
    target: Option<String>,
    strict: bool,
    forbid_trusted: bool,
    json: bool,
}

fn parse_verify(args: &[String]) -> Result<VerifyArgs, String> {
    let mut target = None;
    let mut strict = false;
    let mut forbid_trusted = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--strict" => strict = true,
            "--forbid-trusted" => forbid_trusted = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime verify`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
    }
    Ok(VerifyArgs { target, strict, forbid_trusted, json })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_verify(args).map_err(CliError::usage)?;
    crate::v05_cli::cmd_verify(a.target.as_deref(), a.strict, a.forbid_trusted, a.json)
        .map_err(CliError::runtime)
}
