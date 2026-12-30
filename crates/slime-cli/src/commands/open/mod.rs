//! `slime open` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"open"##,
    about: r##"Inspect a recorded .slimecase or .slimerun without running code"##,
    help: &[
        HelpBlock { order: 103, text: r##"  open TEST.slimecase [--json]   Inspect recorded order without running code"## },
        HelpBlock { order: 110, text: r##"  open <file.slimerun> [--json]                  Inspect a `.slimerun` timeline summary"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "kind,timeline... | .slimecase provenance JSON" },
    agent: Some(AgentToolSpec {
    name: r##"slime_inspect_case"##,
    description: r##"Read .slimecase or SLMRUN02 provenance and event order without executing a candidate or exposing payloads."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: true,
    order: 80,
    handler: crate::mcp::tool_inspect_case,
}),
    run,
};

fn parse_open(args: &[String]) -> Result<OpenArgs, String> {
    let mut path = None;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime open`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
    }
    Ok(OpenArgs {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime open`".to_owned())?,
        json,
    })
}

struct OpenArgs { path: String, json: bool }

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_open(args).map_err(CliError::usage)?;
    if a.path.ends_with(".slimecase") {
        crate::portable_case::inspect(&a.path, a.json).map_err(CliError::runtime)
    } else {
        crate::v05_cli::cmd_open(&a.path, a.json).map_err(CliError::runtime)
    }
}

