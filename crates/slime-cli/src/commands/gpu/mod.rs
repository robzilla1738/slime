//! `slime gpu` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"gpu"##,
    about: r##"Estimate GPU pass costs, bottlenecks & savings"##,
    help: &[
        HelpBlock { order: 120, text: r##"  gpu cost <file|pkg> [--json]                   Estimate GPU pass costs, bottlenecks & savings"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON estimate"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "module,estimate,passes" },
    agent: Some(AgentToolSpec {
    name: r##"slime_gpu_cost"##,
    description: r##"Analyze static @gpu pass costs, bottleneck rankings, and occupancy estimates."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: false,
    order: 130,
    handler: crate::mcp::tool_gpu_cost,
}),
    run,
};
struct GpuArgs { target: String, json: bool }

fn parse_gpu(args: &[String]) -> Result<GpuArgs, String> {
    if args.first().map(String::as_str) != Some("cost") {
        return Err("usage: slime gpu cost <file|pkg> [--json]".to_owned());
    }
    let mut target = None;
    let mut json = false;
    for a in &args[1..] {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime gpu cost`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
    }
    Ok(GpuArgs { target: target.ok_or_else(|| "missing <file|pkg> for `slime gpu cost`".to_owned())?, json })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_gpu(args).map_err(CliError::usage)?;
    crate::v05_cli::cmd_gpu_cost(&a.target, a.json).map_err(CliError::runtime)
}
