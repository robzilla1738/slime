//! `slime keep` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"keep"##,
    about: r##"Emit or verify a regression test from a run, tape or replay token"##,
    help: &[
        HelpBlock { order: 62, text: r##"  keep TEST.slimecase --out TEST.slime [--max-opens N]"## },
        HelpBlock { order: 102, text: r##"  keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--bundle] [--source FILE]... [--fixture FILE]... [--max-opens N] [--reduce-with BAD]"## },
        HelpBlock { order: 104, text: r##"  keep <orig> --tape T --candidate C --after N --out OUT.slime [--observe F]
                                                 Emit a runnable `.slime` regression test"## },
        HelpBlock { order: 106, text: r##"  keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]
                                                 Emit a `test "..."` snippet from a `forall` replay token"## },
        HelpBlock { order: 108, text: r##"  keep <file.slimerun> [--sims N] --name NAME --source FILE --expect T:V [--original FILE] [--out FILE] [--json]
                                                 Verify a scalar regression test against both revisions"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--bundle"##], value: None, help: r##"Emit self-contained SLMCASE2 bundle"## },
        OptionSpec { flags: &[r##"--fixture"##], value: Some(r##"FILE"##), help: r##"Embed fixture file in SLMCASE2 bundle (repeatable)"## },
        OptionSpec { flags: &[r##"--max-opens"##], value: Some(r##"N"##), help: r##"Limit opens for .slimecase retention"## },
        OptionSpec { flags: &[r##"--expect"##], value: Some(r##"CONTRACT|T:V"##), help: r##"Expected contract or value"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"FILE"##), help: r##"Output regression test file"## },
        OptionSpec { flags: &[r##"-o"##], value: Some(r##"FILE"##), help: r##"Alias for --out"## },
        OptionSpec { flags: &[r##"--reduce-with"##], value: Some(r##"BAD"##), help: r##"Shrink without candidate"## },
        OptionSpec { flags: &[r##"--replay"##], value: Some(r##"TOKEN"##), help: r##"Replay token from forall failure"## },
        OptionSpec { flags: &[r##"--file"##], value: Some(r##"PATH"##), help: r##"Source override for --replay"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"NAME"##), help: r##"Test name"## },
        OptionSpec { flags: &[r##"--stdout"##], value: None, help: r##"Print snippet to stdout"## },
        OptionSpec { flags: &[r##"--tape"##], value: Some(r##"T"##), help: r##"Recorded tape path"## },
        OptionSpec { flags: &[r##"--candidate"##], value: Some(r##"C"##), help: r##"Candidate edited source"## },
        OptionSpec { flags: &[r##"--after"##], value: Some(r##"N"##), help: r##"Branch point tick"## },
        OptionSpec { flags: &[r##"--init"##], value: Some(r##"FN"##), help: r##"Initializer fn"## },
        OptionSpec { flags: &[r##"--step"##], value: Some(r##"FN"##), help: r##"Step fn"## },
        OptionSpec { flags: &[r##"--params"##], value: Some(r##"FN"##), help: r##"Baseline params fn"## },
        OptionSpec { flags: &[r##"--candidate-params"##], value: Some(r##"FN"##), help: r##"Candidate params fn"## },
        OptionSpec { flags: &[r##"--observe"##], value: Some(r##"F"##), help: r##"Observed field"## },
        OptionSpec { flags: &[r##"--sims"##], value: Some(r##"N"##), help: r##"Alternative orders"## },
        OptionSpec { flags: &[r##"--source"##], value: Some(r##"FILE"##), help: r##"Candidate source"## },
        OptionSpec { flags: &[r##"--original"##], value: Some(r##"FILE"##), help: r##"Original source"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report (slimerun form)"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,name,verified,sim_runs_passed,original_sha256,candidate_sha256,out,source" },
    agent: Some(AgentToolSpec {
    name: r##"slime_keep"##,
    description: r##"Emit a scalar regression that fails on the original and passes on the candidate."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"name"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"source"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"original"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"expect"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"out"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"sims"##, kind: AgentArgType::Integer, minimum: Some(0), required: false },
        AgentArg { name: r##"continue_sim"##, kind: AgentArgType::Boolean, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 120,
    handler: crate::mcp::tool_keep,
}),
    run,
};

enum KeepArgs {
    Slimerun { sims: usize, path: String, source: String, original: Option<String>, expect: String, name: String, out: Option<String>, json: bool },
    Replay { token: String, file: Option<String>, name: Option<String>, out: Option<String> },
    Keep { orig: String, candidate: String, tape: String, after_tick: u32, out: String,
           init_fn: Option<String>, step_fn: Option<String>, params_fn: Option<String>,
           candidate_params_fn: Option<String>, observe: Option<String> },
}

fn parse_keep(args: &[String]) -> Result<KeepArgs, String> {
    if args.first().is_some_and(|a| a.ends_with(".slimerun")) {
        let path = args[0].clone();
        let mut source = None;
        let mut original = None;
        let mut expect = None;
        let mut name = None;
        let mut out = None;
        let mut sims = 0;
        let mut json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--sims" => sims = parse_sims(args, &mut i)?,
                "--source" => source = Some(next_arg(args, &mut i, "--source")?),
                "--original" => original = Some(next_arg(args, &mut i, "--original")?),
                "--expect" => expect = Some(next_arg(args, &mut i, "--expect")?),
                "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime keep <.slimerun>`"));
                }
                p => return Err(format!("unexpected extra argument `{p}`")),
            }
            i += 1;
        }
        return Ok(KeepArgs::Slimerun {
            sims,
            path,
            original,
            source: source.ok_or_else(|| "missing `--source FILE` for `slime keep`".to_owned())?,
            expect: expect.ok_or_else(|| "missing `--expect T:V` for `slime keep`".to_owned())?,
            name: name.ok_or_else(|| "missing `--name <test_name>` for `slime keep`".to_owned())?,
            out,
            json,
        });
    }
    if args.iter().any(|a| a == "--replay") {
        let mut token = None;
        let mut file = None;
        let mut name = None;
        let mut out = None;
        let mut stdout = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--replay" => token = Some(next_arg(args, &mut i, "--replay")?),
                "--file" => file = Some(next_arg(args, &mut i, "--file")?),
                "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
                "--stdout" => stdout = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime keep --replay`"));
                }
                pos => return Err(format!("unexpected extra argument `{pos}` for `slime keep --replay`")),
            }
            i += 1;
        }
        if stdout && out.is_some() {
            return Err("cannot pass both `--stdout` and `--out` to `slime keep --replay`".to_owned());
        }
        return Ok(KeepArgs::Replay {
            token: token.ok_or_else(|| "missing token after `--replay`".to_owned())?,
            file,
            name,
            out: if stdout { None } else { out },
        });
    }
    let mut orig = None;
    let mut candidate = None;
    let mut tape = None;
    let mut after_tick = None;
    let mut out = None;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut candidate_params_fn = None;
    let mut observe = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--candidate" => candidate = Some(next_arg(args, &mut i, "--candidate")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?);
            }
            "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime keep`")),
            pos => {
                if orig.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                orig = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(KeepArgs::Keep {
        orig: orig.ok_or_else(|| "missing <orig.slime> for `slime keep`".to_owned())?,
        candidate: candidate.ok_or_else(|| "missing `--candidate <edited.slime>` for `slime keep`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime keep`".to_owned())?,
        after_tick: after_tick.ok_or_else(|| "missing `--after <tick>` for `slime keep`".to_owned())?,
        out: out.ok_or_else(|| "missing `--out <path>` for `slime keep`".to_owned())?,
        init_fn,
        step_fn,
        params_fn,
        candidate_params_fn,
        observe,
    })
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    if raw.first().is_some_and(|p| p.ends_with(".slimecase")) {
        let (opts, limit) = match raw {
            [args @ .., flag, n] if flag == "--max-opens" =>
                (args, Some(n.parse::<u64>().map_err(|_| CliError::usage("expected unsigned --max-opens"))?)),
            _ => (raw, None),
        };
        return match opts {
            [path, flag, out] if flag == "--out" && out.ends_with(".slime") =>
                crate::portable_case::source::export(path, out, limit).map_err(CliError::runtime),
            _ => Err(CliError::usage("usage: slime keep TEST.slimecase --out TEST.slime [--max-opens N]")),
        };
    }
    if raw.windows(2).any(|p| p[0] == "--out" && p[1].ends_with(".slimecase")) {
        let mut input: Option<String> = None;
        let mut expect: Option<String> = None;
        let mut out: Option<String> = None;
        let mut reduce_with: Option<String> = None;
        let mut max_opens: Option<u64> = None;
        let mut sources: Vec<String> = Vec::new();
        let mut fixtures: Vec<String> = Vec::new();
        let mut use_bundle = false;
        let mut i = 0;
        while i < raw.len() {
            match raw[i].as_str() {
                "--expect" => expect = Some(next_arg(raw, &mut i, "--expect").map_err(CliError::usage)?),
                "--out" => out = Some(next_arg(raw, &mut i, "--out").map_err(CliError::usage)?),
                "--reduce-with" => reduce_with = Some(next_arg(raw, &mut i, "--reduce-with").map_err(CliError::usage)?),
                "--bundle" => use_bundle = true,
                "--source" => {
                    use_bundle = true;
                    sources.push(next_arg(raw, &mut i, "--source").map_err(CliError::usage)?);
                }
                "--fixture" => {
                    use_bundle = true;
                    fixtures.push(next_arg(raw, &mut i, "--fixture").map_err(CliError::usage)?);
                }
                "--max-opens" => {
                    use_bundle = true;
                    let n = next_arg(raw, &mut i, "--max-opens").map_err(CliError::usage)?;
                    max_opens = Some(n.parse::<u64>().map_err(|_| CliError::usage("expected unsigned --max-opens"))?);
                }
                f if f.starts_with('-') => {
                    return Err(CliError::usage(format!("unknown option `{f}` for `slime keep --out TEST.slimecase`")));
                }
                pos => {
                    if input.is_some() {
                        return Err(CliError::usage("usage: slime keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--bundle] [--source FILE]... [--fixture FILE]... [--max-opens N] [--reduce-with BAD]"));
                    }
                    input = Some(pos.to_owned());
                }
            }
            i += 1;
        }
        let (Some(path), Some(expect), Some(out)) = (input, expect, out) else {
            return Err(CliError::usage("usage: slime keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--bundle] [--source FILE]... [--fixture FILE]... [--max-opens N] [--reduce-with BAD]"));
        };
        if !path.ends_with(".slimerun") {
            return Err(CliError::usage("usage: slime keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--bundle] [--source FILE]... [--fixture FILE]... [--max-opens N] [--reduce-with BAD]"));
        }
        return if use_bundle {
            crate::portable_case::bundle::keep_bundle(crate::portable_case::bundle::BundleOptions {
                input: &path,
                expect: &expect,
                output: &out,
                sources: &sources,
                fixtures: &fixtures,
                max_opens,
                reduce_with: reduce_with.as_deref(),
            })
            .map_err(CliError::runtime)
        } else {
            crate::portable_case::keep(&path, &expect, &out, reduce_with.as_deref()).map_err(CliError::runtime)
        };
    }
    match parse_keep(raw).map_err(CliError::usage)? {
        KeepArgs::Slimerun { sims, path, source, original, expect, name, out, json } => {
            let input = crate::v05_cli::ReplayInput {
                path: &path, source: Some(&source), original: original.as_deref(), expect: Some(&expect),
            };
            crate::v05_cli::cmd_keep_slimerun(input, sims, &name, out.as_deref(), json).map_err(CliError::runtime)
        }
        KeepArgs::Replay { token, file, name, out } =>
            crate::prop_test::cmd_keep_replay(&token, file.as_deref(), name.as_deref(), out.as_deref()).map_err(CliError::runtime),
        KeepArgs::Keep { orig, candidate, tape, after_tick, out, init_fn, step_fn, params_fn, candidate_params_fn, observe } =>
            crate::replay::cmd_keep(crate::replay::KeepRequest {
                orig: &orig, candidate: &candidate, tape: &tape, after_tick, out: &out,
                init_fn: init_fn.as_deref(), step_fn: step_fn.as_deref(), params_fn: params_fn.as_deref(),
                candidate_params_fn: candidate_params_fn.as_deref(), observe: observe.as_deref(),
            }).map_err(CliError::runtime),
    }
}
