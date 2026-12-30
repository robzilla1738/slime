//! `slime rewind` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"rewind"##,
    about: r##"Step backward and inspect recorded request state offline"##,
    help: &[
        HelpBlock { order: 115, text: r##"  rewind <file.slimerun> [--request ID] [--at EVENT|commit] [--step-back N] [--json]
                                                 Step backward and inspect recorded request state offline"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--request"##], value: Some(r##"ID"##), help: r##"Recorded request id"## },
        OptionSpec { flags: &[r##"--at"##], value: Some(r##"EVENT|commit"##), help: r##"Timeline position"## },
        OptionSpec { flags: &[r##"--step-back"##], value: Some(r##"N"##), help: r##"Steps to rewind"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,command,verdict,error_code,actual,expected,diff_preview,emitted_test" },
    agent: Some(AgentToolSpec {
    name: r##"slime_rewind"##,
    description: r##"Rewind a recorded .slimerun session offline using checkpoint restore and step-back."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"request"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"at"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"step_back"##, kind: AgentArgType::Integer, minimum: Some(0), required: false },
    ],
    additional_properties: false,
    order: 90,
    handler: crate::mcp::tool_rewind,
}),
    run,
};

fn parse_rewind(args: &[String]) -> Result<RewindArgs, String> {
    let mut path = None;
    let mut request = None;
    let mut at = None;
    let mut step_back = 0usize;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--request" => request = Some(next_arg(args, &mut i, "--request")?),
            "--at" => at = Some(next_arg(args, &mut i, "--at")?),
            "--step-back" => {
                let raw = next_arg(args, &mut i, "--step-back")?;
                step_back = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--step-back` `{raw}`"))?;
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime rewind`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(RewindArgs {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime rewind`".to_owned())?,
        request,
        at,
        step_back,
        json,
    })
}

struct RewindArgs { path: String, request: Option<String>, at: Option<String>, step_back: usize, json: bool }

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_rewind(args).map_err(CliError::usage)?;
    crate::v05_cli::request::rewind_render(&a.path, a.request.as_deref(), a.at.as_deref(), a.step_back, a.json)
        .map(|(code, text)| { println!("{text}"); code })
        .map_err(CliError::runtime)
}

