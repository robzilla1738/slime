//! `slime ci` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"ci"##,
    about: r##"Report affected jobs and prerequisites in shadow mode"##,
    help: &[
        HelpBlock { order: 24, text: r##"  ci --plan --base REV [--json]                  Report affected jobs and prerequisites in shadow mode"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--plan"##], value: None, help: r##"Produce a shadow CI plan"## },
        OptionSpec { flags: &[r##"--base"##], value: Some(r##"REV"##), help: r##"Base Git revision"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON plan"## },
        OptionSpec { flags: &[r##"--shadow-tip"##], value: Some(r##"REV"##), help: r##"Historical projection tip"## },
        OptionSpec { flags: &[r##"--assume-changed"##], value: Some(r##"PATH"##), help: r##"Assume a path changed (repeatable)"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "assumed_changed,base,base_requested,candidate,changed,dirty,fallback_reasons,full,historical_projection,jobs,required,schema_version,shadow_only,summary_required" },
    agent: Some(AgentToolSpec {
    name: r##"slime_ci_plan"##,
    description: r##"Preview CI checks for local changes since a Git revision. Always reports a shadow plan. Does not skip or run jobs."##,
    args: &[
        AgentArg { name: r##"base"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: true,
    order: 150,
    handler: crate::mcp::tool_ci_plan,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::ci::CiArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
