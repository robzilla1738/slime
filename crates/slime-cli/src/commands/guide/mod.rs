//! `slime guide` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"guide"##,
    about: r##"Read embedded Slime Agent Guide (SKILL.md)"##,
    help: &[
        HelpBlock { order: 29, text: r##"  guide [--section TOPIC] [--list] [--json]      Read embedded Slime Agent Guide (SKILL.md)"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--section"##], value: Some(r##"TOPIC"##), help: r##"Read one guide section"## },
        OptionSpec { flags: &[r##"--list"##], value: None, help: r##"List guide sections"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,total_tokens,sections" },
    agent: Some(AgentToolSpec {
    name: r##"slime_guide"##,
    description: r##"Read the embedded Slime Agent Guide (SKILL.md), optionally filtered by section or --list."##,
    args: &[
        AgentArg { name: r##"section"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"list"##, kind: AgentArgType::Boolean, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 50,
    handler: crate::mcp::tool_guide,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::guide::GuideArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
