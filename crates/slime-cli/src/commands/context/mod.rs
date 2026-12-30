//! `slime context` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"context"##,
    about: r##"Emit token-budgeted semantic context slice"##,
    help: &[
        HelpBlock { order: 27, text: r##"  context <symbol|file:line> [--tokens N] [--path DIR|FILE] [--target native|web] [--json]
                                                 Emit token-budgeted semantic context slice"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--tokens"##], value: Some(r##"N"##), help: r##"Token budget"## },
        OptionSpec { flags: &[r##"--path"##], value: Some(r##"DIR|FILE"##), help: r##"Workspace path or file"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"native|web"##), help: r##"Compile target"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,target,file,line,token_budget,estimated_tokens,truncated,definition,diagnostics,diagnostic_sites,referenced_types,callers,callees,snippet" },
    agent: Some(AgentToolSpec {
    name: r##"slime_context"##,
    description: r##"Return token-budgeted context for a built-in (Map, Vec.push, Fs.read_bytes, .split) or project symbol/file:line. Set compile_target for exact API facts."##,
    args: &[
        AgentArg { name: r##"target"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"tokens"##, kind: AgentArgType::Integer, minimum: None, required: false },
        AgentArg { name: r##"compile_target"##, kind: AgentArgType::Enum(&[r##"native"##, r##"web"##]), minimum: None, required: false },
    ],
    additional_properties: false,
    order: 30,
    handler: crate::mcp::tool_context,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::context::ContextArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
