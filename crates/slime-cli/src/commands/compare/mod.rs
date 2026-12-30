//! `slime compare` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"compare"##,
    about: r##"Diff baseline vs edited outcome over a `.tape`"##,
    help: &[
        HelpBlock { order: 100, text: r##"  compare <orig> <edited> --tape T [--after N] [--observe F] [--json]
                                                 Diff baseline vs edited outcome over a `.tape`"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--tape"##], value: Some(r##"FILE"##), help: r##"Tape file path"## },
        OptionSpec { flags: &[r##"--after"##], value: Some(r##"N"##), help: r##"Branch point tick"## },
        OptionSpec { flags: &[r##"--init"##], value: Some(r##"FN"##), help: r##"Initializer fn"## },
        OptionSpec { flags: &[r##"--step"##], value: Some(r##"FN"##), help: r##"Step fn"## },
        OptionSpec { flags: &[r##"--params"##], value: Some(r##"FN"##), help: r##"Baseline params fn"## },
        OptionSpec { flags: &[r##"--candidate-params"##], value: Some(r##"FN"##), help: r##"Candidate params fn"## },
        OptionSpec { flags: &[r##"--observe"##], value: Some(r##"FIELD"##), help: r##"Observed field"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "command,after_tick,total_ticks,observe,diff_count,first_diff,baseline_final,candidate_final" },
    agent: None,
    run,
};

struct CompareArgs { orig: String, candidate: String, tape: String, after_tick: u32, init_fn: Option<String>, step_fn: Option<String>, params_fn: Option<String>, candidate_params_fn: Option<String>, observe: Option<String>, json: bool }

fn parse_compare(args: &[String]) -> Result<CompareArgs, String> {
    let mut pos = Vec::new();
    let mut tape = None;
    let mut after_tick = 0u32;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut candidate_params_fn = None;
    let mut observe = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?;
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime compare`")),
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime compare <orig.slime> <edited.slime> --tape <tape> [--after N] [--observe FIELD] [--json]".to_owned());
    }
    Ok(CompareArgs {
        orig: pos[0].clone(),
        candidate: pos[1].clone(),
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime compare`".to_owned())?,
        after_tick, init_fn, step_fn, params_fn, candidate_params_fn, observe, json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_compare(args).map_err(CliError::usage)?;
    crate::replay::cmd_branch_or_compare(crate::replay::BranchRequest {
        orig: &a.orig, candidate: &a.candidate, tape: &a.tape, after_tick: a.after_tick,
        init_fn: a.init_fn.as_deref(), step_fn: a.step_fn.as_deref(), params_fn: a.params_fn.as_deref(),
        candidate_params_fn: a.candidate_params_fn.as_deref(), observe: a.observe.as_deref(), json: a.json,
    }, "compare").map_err(CliError::runtime)
}
