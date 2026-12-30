//! `slime prove` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"prove"##,
    about: r##"Verify a candidate offline against recorded inputs and contract"##,
    help: &[
        HelpBlock { order: 117, text: r##"  prove <file.slimerun> [--candidate PKG | --source FILE] [--original FILE] [--expect CONTRACT|T:V] [--emit-test PATH] [--continue sim] [--sims N] [--json]
                                                 Verify a candidate offline against recorded inputs and contract.
                                                 --sims N checks N alternative whole-task orders in the VM."## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--candidate"##], value: Some(r##"PKG"##), help: r##"Candidate package for SLMRUN02 proof"## },
        OptionSpec { flags: &[r##"--source"##], value: Some(r##"FILE"##), help: r##"Candidate source file"## },
        OptionSpec { flags: &[r##"--original"##], value: Some(r##"FILE"##), help: r##"Original source file"## },
        OptionSpec { flags: &[r##"--expect"##], value: Some(r##"CONTRACT|T:V"##), help: r##"Expected contract or value"## },
        OptionSpec { flags: &[r##"--emit-test"##], value: Some(r##"PATH"##), help: r##"Emit a companion test file"## },
        OptionSpec { flags: &[r##"--continue"##], value: Some(r##"sim"##), help: r##"Continue simulations"## },
        OptionSpec { flags: &[r##"--sims"##], value: Some(r##"N"##), help: r##"Alternative whole-task VM orders"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,verdict,detail,sim_runs_passed,original_sha256,candidate_sha256" },
    agent: Some(AgentToolSpec {
    name: r##"slime_prove"##,
    description: r##"Check a candidate offline against a .slimerun recording, retained .slimecase or generated .slime companion test. Refuses live I/O self-grants and contract edits."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"candidate"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"source"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"original"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"expect"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"emit_test"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"sims"##, kind: AgentArgType::Integer, minimum: Some(0), required: false },
        AgentArg { name: r##"continue_sim"##, kind: AgentArgType::Boolean, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 100,
    handler: crate::mcp::tool_prove,
}),
    run,
};

fn parse_prove(args: &[String]) -> Result<ProveArgs, String> {
    let mut path = None;
    let mut source = None;
    let mut original = None;
    let mut expect = None;
    let mut emit_test = None;
    let mut continue_sim = false;
    let mut sims = 0usize;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--original" => original = Some(next_arg(args, &mut i, "--original")?),
            "--expect" => expect = Some(next_arg(args, &mut i, "--expect")?),
            "--source" | "--candidate" => source = Some(next_arg(args, &mut i, "--candidate")?),
            "--emit-test" => emit_test = Some(next_arg(args, &mut i, "--emit-test")?),
            "--continue" => {
                let mode = next_arg(args, &mut i, "--continue")?;
                if mode != "sim" {
                    return Err(format!("unsupported `--continue` mode `{mode}` (expected `sim`)"));
                }
                continue_sim = true;
            }
            "--sims" => sims = parse_sims(args, &mut i)?,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime prove`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(ProveArgs {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime prove`".to_owned())?,
        source,
        original,
        expect,
        emit_test,
        continue_sim,
        sims,
        json,
    })
}

struct ProveArgs { path: String, source: Option<String>, original: Option<String>, expect: Option<String>,
                   emit_test: Option<String>, continue_sim: bool, sims: usize, json: bool }

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_prove(args).map_err(CliError::usage)?;
    if crate::v05_cli::request::is_slimerun02_file(&a.path) {
        match a.source.as_deref() {
            None => {
                let msg = "missing `--candidate <pkg>` for SLMRUN02 proof";
                if a.json {
                    println!(r#"{{"schema_version":3,"command":"prove","verdict":"inconclusive","error_code":"E_INCONCLUSIVE_MISSING_INPUT","exit_code":4,"detail":"{msg}","sim_runs_passed":0}}"#);
                } else {
                    eprintln!("error: {msg}");
                }
                Ok(4)
            }
            Some(candidate) => crate::v05_cli::request::prove_v007_render(
                &a.path, candidate, a.expect.as_deref(), a.emit_test.as_deref(), a.json,
            )
            .map(|(code, text)| { println!("{text}"); code })
            .map_err(CliError::runtime),
        }
    } else {
        let input = crate::v05_cli::ReplayInput {
            path: &a.path, source: a.source.as_deref(), original: a.original.as_deref(), expect: a.expect.as_deref(),
        };
        crate::v05_cli::prove_render(input, a.sims.max(usize::from(a.continue_sim)), a.json)
            .map(|(code, text)| { println!("{text}"); code })
            .map_err(CliError::runtime)
    }
}

