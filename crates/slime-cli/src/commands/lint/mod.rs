//! `slime lint` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"lint"##,
    about: r##"Run Slime lint rules written in Slime on a file or package"##,
    help: &[HelpBlock {
        order: 36,
        text: r##"  lint <file|dir|slime.toml> [--rules FILE] [--deny-warnings] [--json]  Run Slime lint rules"##,
    }],
    options: &[
        OptionSpec {
            flags: &[r##"--rules"##],
            value: Some(r##"FILE"##),
            help: r##"Custom Slime lint rules file"##,
        },
        OptionSpec {
            flags: &[r##"--deny-warnings"##],
            value: None,
            help: r##"Exit 1 on warnings or hints as well as errors"##,
        },
        OptionSpec {
            flags: &[r##"--json"##],
            value: None,
            help: r##"Emit JSON report"##,
        },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,files,rules_source,rules_executed,error_count,finding_count,findings",
    },
    agent: None,
    run,
};

fn parse_lint(args: &[String]) -> Result<(String, Option<String>, bool, bool), String> {
    let mut path = None;
    let mut rules = None;
    let mut deny_warnings = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rules" => {
                i += 1;
                rules = Some(
                    args.get(i)
                        .ok_or("missing value after `--rules`")?
                        .clone(),
                );
            }
            "--deny-warnings" => deny_warnings = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime lint`")),
            pos => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{pos}` for `slime lint`"));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok((
        path.ok_or_else(|| "missing <file|dir|slime.toml> for `slime lint`".to_owned())?,
        rules,
        deny_warnings,
        json,
    ))
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let (path, rules, deny_warnings, json) = parse_lint(args).map_err(CliError::usage)?;
    let report = crate::lint::lint_path(&path, rules.as_deref()).map_err(CliError::runtime)?;
    if json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.to_human());
    }
    let fail = report.error_count() > 0 || (deny_warnings && !report.findings.is_empty());
    Ok(if fail { 1 } else { 0 })
}
