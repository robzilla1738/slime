//! `slime explain` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"explain"##,
    about: r##"Explain a compiler error code or language topic"##,
    help: &[
        HelpBlock { order: 15, text: r##"  explain <E0xxx|E_*|topic> [--json]             Explain a compiler error code or language topic"## },
        HelpBlock { order: 16, text: r##"  explain --list [--json]                        List all error codes and documentation topics"## },
        HelpBlock { order: 17, text: r##"  explain codegen <file|pkg> --fn NAME [--target native|web|gpu] [--opt speed|size|none]
                  [--target-cpu generic|x86-64-v3|apple-m1|native]
                  [--simd128|--no-simd128] [--json]
                                                 Explain MIR, traps, allocs, SIMD, bytes, and GPU bindings"## },
        HelpBlock { order: 18, text: r##"  explain perf <file|pkg|recording.slimerun|trace.json> [--fn NAME] [--view all|time|alloc|cache|lock|gpu]
               [--trace FILE] [--compare AFTER] [--expect-cause CAUSE] [--budget KEY=LIMIT]...
               [--independent-counters FILE] [--artifact FILE] [--run] [--json]
                                                 Explain performance, transfers, readbacks, and slow spots"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--list"##], value: None, help: r##"List all error codes and documentation topics"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"NAME"##), help: r##"Function for codegen or perf explanation"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"TARGET"##), help: r##"Codegen or perf target native|web|gpu"## },
        OptionSpec { flags: &[r##"--opt"##], value: Some(r##"LEVEL"##), help: r##"Optimization speed|size|none"## },
        OptionSpec { flags: &[r##"--target-cpu"##], value: Some(r##"CPU"##), help: r##"Target CPU for codegen or perf explanation"## },
        OptionSpec { flags: &[r##"--simd128"##], value: None, help: r##"Enable SIMD128 in codegen or perf explanation"## },
        OptionSpec { flags: &[r##"--no-simd128"##], value: None, help: r##"Disable SIMD128 in codegen or perf explanation"## },
        OptionSpec { flags: &[r##"--view"##], value: Some(r##"VIEW"##), help: r##"Perf view all|time|alloc|cache|lock|gpu"## },
        OptionSpec { flags: &[r##"--trace"##], value: Some(r##"FILE"##), help: r##"Perf trace or recording file"## },
        OptionSpec { flags: &[r##"--compare"##], value: Some(r##"AFTER"##), help: r##"Compare perf against a candidate file or recording"## },
        OptionSpec { flags: &[r##"--expect-cause"##], value: Some(r##"CAUSE"##), help: r##"Assert the top ranked perf cause"## },
        OptionSpec { flags: &[r##"--budget"##], value: Some(r##"KEY=LIMIT"##), help: r##"Enforce a perf budget"## },
        OptionSpec { flags: &[r##"--independent-counters"##], value: Some(r##"FILE"##), help: r##"Cross-check transfers against independent counters JSON"## },
        OptionSpec { flags: &[r##"--artifact"##], value: Some(r##"FILE"##), help: r##"Built artifact path to inspect in perf explanation"## },
        OptionSpec { flags: &[r##"--run"##], value: None, help: r##"Execute the target program to collect measured perf counters"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,kind,code|topic,summary,fix,failing,fixed|body" },
    agent: Some(AgentToolSpec {
    name: r##"slime_explain"##,
    description: r##"Explain a Slime error code (failing + fixed examples) or language/stdlib topic."##,
    args: &[
        AgentArg { name: r##"query"##, kind: AgentArgType::String, minimum: None, required: true },
    ],
    additional_properties: false,
    order: 40,
    handler: crate::mcp::tool_explain,
}),
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::explain::ExplainArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
