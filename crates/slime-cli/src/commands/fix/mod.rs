//! `slime fix` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"fix"##,
    about: r##"Apply safe, verified compiler quick-fixes"##,
    help: &[
        HelpBlock { order: 25, text: r##"  fix <file|pkg> [--plan] [--edition 0.4|0.5] [--json]
                                                 Apply safe, verified compiler quick-fixes"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--plan"##], value: None, help: r##"Dry-run without writing files"## },
        OptionSpec { flags: &[r##"--edition"##], value: Some(r##"EDITION"##), help: r##"Target edition 0.4 or 0.5"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,plan,edition,files" },
    agent: Some(AgentToolSpec {
    name: r##"slime_fix"##,
    description: r##"Apply verified non-overlapping safe autofixes (or dry-run with plan=true)."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"plan"##, kind: AgentArgType::Boolean, minimum: None, required: false },
        AgentArg { name: r##"edition"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"expect_sha256"##, kind: AgentArgType::String, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 20,
    handler: crate::mcp::tool_fix,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::fix::FixArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
