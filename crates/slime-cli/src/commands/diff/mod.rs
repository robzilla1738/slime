//! `slime diff` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"diff"##,
    about: r##"Compare ordered VM observations"##,
    help: &[
        HelpBlock { order: 113, text: r##"  diff BASE CANDIDATE --case FILE [--prefix FILE | --reduce FILE | --keep-baseline FILE] [--json]
                                                 Compare ordered VM observations"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--case"##], value: Some(r##"FILE"##), help: r##"Case description file"## },
        OptionSpec { flags: &[r##"--prefix"##], value: Some(r##"FILE"##), help: r##"Write a reduced prefix case"## },
        OptionSpec { flags: &[r##"--reduce"##], value: Some(r##"FILE"##), help: r##"Reduce a failing case"## },
        OptionSpec { flags: &[r##"--keep-baseline"##], value: Some(r##"FILE"##), help: r##"Preserve baseline case"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,verdict,case,first_difference,differences,steps_compared,impact" },
    agent: Some(AgentToolSpec {
    name: r##"slime_diff"##,
    description: r##"Compare ordered VM observations across two Slime files or packages. Reports the first difference, unapproved changes and missing coverage."##,
    args: &[
        AgentArg { name: r##"base"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"candidate"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"case"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: true,
    order: 140,
    handler: crate::mcp::tool_diff,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::behavior_diff::DiffArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
