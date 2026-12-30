//! `slime branch` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"branch"##,
    about: r##"Branch from tick N onto edited code & trace diff"##,
    help: &[
        HelpBlock { order: 98, text: r##"  branch <orig> --tape T --after N --candidate C [--observe F] [--json]
                                                 Branch from tick N onto edited code & trace diff"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--tape"##], value: Some(r##"FILE"##), help: r##"Tape file path"## },
        OptionSpec { flags: &[r##"--candidate"##], value: Some(r##"FILE"##), help: r##"Candidate edited source file"## },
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

struct BranchArgs { orig: String, candidate: String, tape: String, after_tick: u32, init_fn: Option<String>, step_fn: Option<String>, params_fn: Option<String>, candidate_params_fn: Option<String>, observe: Option<String>, json: bool }

fn parse_branch(args: &[String]) -> Result<BranchArgs, String> {
    let mut orig = None;
    let mut candidate = None;
    let mut tape = None;
    let mut after_tick = None;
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
            "--candidate" => candidate = Some(next_arg(args, &mut i, "--candidate")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?);
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime branch`")),
            pos => {
                if orig.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                orig = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(BranchArgs {
        orig: orig.ok_or_else(|| "missing <orig.slime> for `slime branch`".to_owned())?,
        candidate: candidate.ok_or_else(|| "missing `--candidate <edited.slime>` for `slime branch`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime branch`".to_owned())?,
        after_tick: after_tick.ok_or_else(|| "missing `--after <tick>` for `slime branch`".to_owned())?,
        init_fn, step_fn, params_fn, candidate_params_fn, observe, json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_branch(args).map_err(CliError::usage)?;
    crate::replay::cmd_branch_or_compare(crate::replay::BranchRequest {
        orig: &a.orig, candidate: &a.candidate, tape: &a.tape, after_tick: a.after_tick,
        init_fn: a.init_fn.as_deref(), step_fn: a.step_fn.as_deref(), params_fn: a.params_fn.as_deref(),
        candidate_params_fn: a.candidate_params_fn.as_deref(), observe: a.observe.as_deref(), json: a.json,
    }, "branch").map_err(CliError::runtime)
}
