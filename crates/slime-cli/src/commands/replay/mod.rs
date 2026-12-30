//! `slime replay` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"replay"##,
    about: r##"Replay a recorded `.tape` and inspect tick N"##,
    help: &[
        HelpBlock { order: 96, text: r##"  replay <file> --tape T [--tick N] [--init F] [--step F] [--params F] [--json]
                                                 Replay a recorded `.tape` and inspect tick N"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--tape"##], value: Some(r##"FILE"##), help: r##"Tape file path"## },
        OptionSpec { flags: &[r##"--tick"##], value: Some(r##"N"##), help: r##"Tick to inspect"## },
        OptionSpec { flags: &[r##"--init"##], value: Some(r##"FN"##), help: r##"Initializer fn"## },
        OptionSpec { flags: &[r##"--step"##], value: Some(r##"FN"##), help: r##"Step fn"## },
        OptionSpec { flags: &[r##"--params"##], value: Some(r##"FN"##), help: r##"Params fn"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "file,tape,total_ticks,tick,checkpoints,state" },
    agent: None,
    run,
};

fn parse_replay(args: &[String]) -> Result<ReplayArgs, String> {
    let mut file = None;
    let mut tape = None;
    let mut tick = None;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--tick" => {
                let raw = next_arg(args, &mut i, "--tick")?;
                tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--tick` `{raw}`"))?);
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime replay`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(ReplayArgs {
        file: file.ok_or_else(|| "missing <file> for `slime replay`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime replay`".to_owned())?,
        tick,
        init_fn,
        step_fn,
        params_fn,
        json,
    })
}

struct ReplayArgs { file: String, tape: String, tick: Option<u32>, init_fn: Option<String>, step_fn: Option<String>, params_fn: Option<String>, json: bool }

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_replay(args).map_err(CliError::usage)?;
    crate::replay::cmd_replay(crate::replay::ReplayRequest {
        file: &a.file, tape: &a.tape, tick: a.tick,
        init_fn: a.init_fn.as_deref(), step_fn: a.step_fn.as_deref(),
        params_fn: a.params_fn.as_deref(), json: a.json,
    }).map_err(CliError::runtime)
}

