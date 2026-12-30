//! `slime fmt` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"fmt"##,
    about: r##"Format file or package canonically (or verify)"##,
    help: &[
        HelpBlock { order: 35, text: r##"  fmt <file|dir|slime.toml> [--check] [--json]   Format file or package canonically (or verify)"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--check"##], value: None, help: r##"Check formatting without rewriting files"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,check,files,changed,errors,modified,messages" },
    agent: Some(AgentToolSpec {
    name: r##"slime_fmt"##,
    description: r##"Format a Slime file, directory, or package canonically (or verify with check=true)."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"check"##, kind: AgentArgType::Boolean, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 60,
    handler: crate::mcp::tool_fmt,
}),
    run,
};

/// Summary of formatting a single file or package directory.
#[derive(Clone, Debug)]
pub(crate) struct FmtReport {
    pub files: usize,
    pub changed: usize,
    pub errors: usize,
    pub modified_files: Vec<String>,
    pub error_messages: Vec<String>,
}

impl FmtReport {
    pub(crate) fn to_json(&self, check: bool) -> String {
        let modified = self
            .modified_files
            .iter()
            .map(|p| format!("\"{}\"", json_escape(p)))
            .collect::<Vec<_>>()
            .join(",");
        let errs = self
            .error_messages
            .iter()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema_version":1,"check":{check},"files":{},"changed":{},"errors":{},"modified":[{modified}],"messages":[{errs}]}}"#,
            self.files, self.changed, self.errors
        )
    }
}

/// Formats or checks a single `.slime` file, directory, or `slime.toml` package canonically,
/// verifying idempotence (`fmt(fmt(src)) == fmt(src)`).
pub(crate) fn fmt_path(raw: &str, check: bool) -> Result<FmtReport, String> {
    let files = crate::fix::collect_target_files(raw)?;
    let mut rep = FmtReport {
        files: files.len(),
        changed: 0,
        errors: 0,
        modified_files: Vec::new(),
        error_messages: Vec::new(),
    };
    for file in &files {
        let label = file.display().to_string();
        let source = read_source(&label)?;
        let edition = Manifest::source_edition(file)?;
        let formatted = match format_source_with_edition(&source, edition) {
            Ok(s) => s,
            Err(diags) => {
                rep.errors += 1;
                rep.error_messages
                    .push(render_diags(&label, &source, &diags, false));
                continue;
            }
        };
        match format_source_with_edition(&formatted, edition) {
            Ok(twice) if twice != formatted => {
                rep.errors += 1;
                rep.error_messages
                    .push(format!("{label}: formatter is not idempotent"));
                continue;
            }
            Ok(_) => {}
            Err(diags) => {
                rep.errors += 1;
                rep.error_messages
                    .push(render_diags(&label, &formatted, &diags, false));
                continue;
            }
        }
        if formatted != source {
            rep.changed += 1;
            rep.modified_files.push(label.clone());
            if !check {
                fs::write(file, formatted)
                    .map_err(|e| format!("failed to write `{label}`: {e}"))?;
            }
        }
    }
    Ok(rep)
}

/// `slime fmt <file|dir|slime.toml> [--check] [--json]`
pub fn cmd_fmt(path: &str, check: bool, json: bool) -> Result<i32, String> {
    let rep = fmt_path(path, check)?;
    if json {
        println!("{}", rep.to_json(check));
        return Ok(if rep.errors > 0 || (check && rep.changed > 0) {
            1
        } else {
            0
        });
    }
    for msg in &rep.error_messages {
        eprint!("{msg}");
    }
    if check {
        for f in &rep.modified_files {
            eprintln!("diff: {f} requires formatting");
        }
        if rep.errors == 0 && rep.changed == 0 {
            if rep.files == 1 {
                println!("ok: {path} is formatted");
            } else {
                println!("ok: {} file(s) formatted", rep.files);
            }
            return Ok(0);
        }
        return Ok(1);
    }
    if rep.changed > 0 {
        for f in &rep.modified_files {
            println!("formatted: {f}");
        }
    } else if rep.errors == 0 {
        println!("unchanged: {path}");
    }
    Ok(if rep.errors > 0 { 1 } else { 0 })
}

fn parse_fmt(args: &[String]) -> Result<(String, bool, bool), String> {
    let mut file = None;
    let mut check = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime fmt`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
    }
    Ok((
        file.ok_or_else(|| "missing <file|dir|slime.toml> for `slime fmt`".to_owned())?,
        check,
        json,
    ))
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let (path, check, json) = parse_fmt(args).map_err(CliError::usage)?;
    cmd_fmt(&path, check, json).map_err(CliError::runtime)
}
