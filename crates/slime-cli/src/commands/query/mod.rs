//! `slime query` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"query"##,
    about: r##"Incremental DB query for IDE/agent tooling"##,
    help: &[
        HelpBlock { order: 91, text: r##"  query <file|pkg> explain-allocation [--fn NAME] [--offset N] [--json]"## },
        HelpBlock { order: 93, text: r##"  query <file> <kind> [--offset N] [--json]      Incremental DB query for IDE/agent tooling"## },
        HelpBlock { order: 111, text: r##"  query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC] [--json]"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"NAME"##), help: r##"Function for explain-allocation"## },
        OptionSpec { flags: &[r##"--explain-allocation"##], value: None, help: r##"Explain reachable allocations"## },
        OptionSpec { flags: &[r##"--offset"##], value: Some(r##"N"##), help: r##"Byte offset for cursor queries"## },
        OptionSpec { flags: &[r##"--at"##], value: Some(r##"STEP|crash"##), help: r##"Timeline position for .slimerun queries"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"SPEC"##), help: r##"Target scope for .slimerun queries"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Always { schema: "updates,cache_hits,checks_run | diagnostics/hover/definition/symbols JSON | query slimerun JSON | allocation JSON" },
    agent: Some(AgentToolSpec {
    name: r##"slime_query"##,
    description: r##"Query a recorded .slimerun session (events, tasks, value, last-write)."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"kind"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"at"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"target"##, kind: AgentArgType::String, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 70,
    handler: crate::mcp::tool_query_slimerun,
}),
    run,
};

/// `slime query <file> <kind> [--offset N] [--json]`
pub fn cmd_query(file: &str, query: &str, offset: Option<u32>, _json: bool) -> Result<i32, String> {
    let source = read_source(file)?;
    let mut db = SlimeDb::new();
    let report = db.set_file_with_edition(file, &source, TargetKind::Native, Manifest::source_edition(Path::new(file))?);
    let out = db
        .query_json(query, report.file, offset)
        .map_err(|e| format!("query failed: {e:?}"))?;
    println!("{out}");
    Ok(0)
}

enum QueryArgs {
    Slimerun { path: String, kind: String, at: Option<String>, target: Option<String>, json: bool },
    Allocation { file: String, func: Option<String>, offset: Option<u32>, json: bool },
    Query { file: String, query: String, offset: Option<u32>, json: bool },
}

fn parse_query(args: &[String]) -> Result<QueryArgs, String> {
    if args.first().is_some_and(|a| a.ends_with(".slimerun")) {
        let path = args[0].clone();
        let mut kind = None;
        let mut at = None;
        let mut target = None;
        let mut json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--at" => at = Some(next_arg(args, &mut i, "--at")?),
                "--target" => target = Some(next_arg(args, &mut i, "--target")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime query <.slimerun>`"));
                }
                p => {
                    if kind.is_some() {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    kind = Some(p.to_owned());
                }
            }
            i += 1;
        }
        return Ok(QueryArgs::Slimerun {
            path,
            kind: kind.ok_or_else(|| "missing query kind (events|tasks|value|last-write)".to_owned())?,
            at,
            target,
            json,
        });
    }
    let mut pos = Vec::new();
    let mut offset = None;
    let mut json = false;
    let mut func=None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn"=>func=Some(next_arg(args,&mut i,"--fn")?),
            "--explain-allocation"=>pos.push("explain-allocation".to_owned()),
            "--offset" => {
                let raw = next_arg(args, &mut i, "--offset")?;
                let v: u32 = raw
                    .parse()
                    .map_err(|_| format!("invalid `--offset` value `{raw}`"))?;
                offset = Some(v);
            }
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime query`"));
            }
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime query <file> <diagnostics|hover|definition|symbols|completions|references|stats> [--offset N] [--json]".to_owned());
    }
    if pos[1]=="explain-allocation" {
        return Ok(QueryArgs::Allocation{file:pos[0].clone(),func,offset,json});
    }
    if func.is_some() {return Err("--fn requires explain-allocation".into());}
    Ok(QueryArgs::Query {
        file: pos[0].clone(),
        query: pos[1].clone(),
        offset,
        json:true,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    use slime_db::costs::Program;
    match parse_query(args).map_err(CliError::usage)? {
        QueryArgs::Slimerun { path, kind, at, target, json } =>
            crate::v05_cli::cmd_query_slimerun(&path, &kind, at.as_deref(), target.as_deref(), json).map_err(CliError::runtime),
        QueryArgs::Allocation { file, func, offset, json } => Program::load(&file, None, "native")
            .and_then(|p| p.allocations(func.as_deref(), offset, json))
            .map(|report| { println!("{report}"); 0 })
            .map_err(CliError::runtime),
        QueryArgs::Query { file, query, offset, json } => cmd_query(&file, &query, offset, json).map_err(CliError::runtime),
    }
}
