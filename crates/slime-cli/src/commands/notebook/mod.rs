//! `slime notebook` snapshot cell notebook stored as a normal `.slime` file (`Y08`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cap_providers::RunIoConfig;
use crate::cli::*;
use crate::commands::json_escape;
use crate::commands::shared::next_arg;
use crate::scripting::notebook::{
    parse_notebook, render_updated_cell, run_notebook, run_notebook_source, step_back,
    NotebookState,
};
use crate::scripting::{try_parse_grant_flag, validate_io_config};

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"notebook"##,
    about: r##"Run, replay, inspect, edit, or step back a snapshot-backed `.slime` notebook"##,
    help: &[HelpBlock {
        order: 142,
        text: r##"  notebook <run|replay|inspect|edit|step-back> <file.slime> [--state PATH] [--cell ID]
           [--code SRC] [--steps N] [--expect-digest HEX] [--use CAP]...
           [--grant-fs DIR [--grant-fs-ro]] [--grant-net SPEC] [--grant-db PATH]
           [--io-mode os|memory|recorded|failing] [--json]
                                                 Snapshot notebook stored as a normal Slime file"##,
    }],
    options: &[
        OptionSpec { flags: &[r##"--state"##], value: Some(r##"PATH"##), help: r##"Snapshot sidecar path (default <file>.nbstate)"## },
        OptionSpec { flags: &[r##"--cell"##], value: Some(r##"ID"##), help: r##"Target cell ID for `edit`"## },
        OptionSpec { flags: &[r##"--code"##], value: Some(r##"SRC"##), help: r##"Replacement Slime source for `edit`"## },
        OptionSpec { flags: &[r##"--steps"##], value: Some(r##"N"##), help: r##"Snapshots to revert for `step-back`"## },
        OptionSpec { flags: &[r##"--expect-digest"##], value: Some(r##"HEX"##), help: r##"Expected SHA-256 notebook digest for `replay`"## },
        OptionSpec { flags: &[r##"--use"##], value: Some(r##"CAP"##), help: r##"Declare an allowed capability (repeatable)"## },
        OptionSpec { flags: &[r##"--io-mode"##], value: Some(r##"os|memory|recorded|failing"##), help: r##"Provider I/O mode"## },
        OptionSpec { flags: &[r##"--grant-fs"##], value: Some(r##"DIR"##), help: r##"Read-write filesystem grant"## },
        OptionSpec { flags: &[r##"--grant-fs-ro"##], value: None, help: r##"Make preceding filesystem grant read-only"## },
        OptionSpec { flags: &[r##"--grant-net"##], value: Some(r##"SPEC"##), help: r##"Network grant (repeatable)"## },
        OptionSpec { flags: &[r##"--grant-db"##], value: Some(r##"PATH"##), help: r##"Database grant"## },
        OptionSpec { flags: &[r##"--record-io"##], value: Some(r##"PATH"##), help: r##"Record provider I/O transcript"## },
        OptionSpec { flags: &[r##"--replay-io"##], value: Some(r##"PATH"##), help: r##"Replay provider I/O transcript"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON notebook report"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "ok,action,file,notebook_digest,cells",
    },
    agent: None,
    run,
};

enum NbAction {
    Run,
    Replay,
    Inspect,
    Edit,
    StepBack,
}

struct NbArgs {
    action: NbAction,
    file: String,
    state: Option<PathBuf>,
    cell: Option<String>,
    code: Option<String>,
    steps: usize,
    expect_digest: Option<String>,
    caps: BTreeSet<String>,
    io_cfg: RunIoConfig,
    json: bool,
}

fn parse_args(raw: &[String]) -> Result<NbArgs, String> {
    let mut action_opt = None;
    let mut file_opt = None;
    let mut state = None;
    let mut cell = None;
    let mut code = None;
    let mut steps = 1usize;
    let mut expect_digest = None;
    let mut caps = BTreeSet::new();
    let mut io_cfg = RunIoConfig::default();
    let mut json = false;
    let mut i = 0;
    while i < raw.len() {
        if try_parse_grant_flag(raw, &mut i, &mut io_cfg)? {
            i += 1;
            continue;
        }
        match raw[i].as_str() {
            "--state" => state = Some(PathBuf::from(next_arg(raw, &mut i, "--state")?)),
            "--cell" => cell = Some(next_arg(raw, &mut i, "--cell")?),
            "--code" => code = Some(next_arg(raw, &mut i, "--code")?),
            "--steps" => {
                let s = next_arg(raw, &mut i, "--steps")?;
                steps = s.parse().map_err(|_| format!("invalid `--steps` `{s}`"))?;
            }
            "--expect-digest" => expect_digest = Some(next_arg(raw, &mut i, "--expect-digest")?),
            "--use" => {
                caps.insert(next_arg(raw, &mut i, "--use")?);
            }
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime notebook`"));
            }
            pos => {
                if action_opt.is_none() {
                    action_opt = Some(match pos {
                        "run" => NbAction::Run,
                        "replay" => NbAction::Replay,
                        "inspect" => NbAction::Inspect,
                        "edit" => NbAction::Edit,
                        "step-back" => NbAction::StepBack,
                        other => {
                            return Err(format!(
                                "unknown `slime notebook` action `{other}` (expected run|replay|inspect|edit|step-back)"
                            ));
                        }
                    });
                } else if file_opt.is_none() {
                    file_opt = Some(pos.to_owned());
                } else {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
            }
        }
        i += 1;
    }
    validate_io_config(&io_cfg)?;
    Ok(NbArgs {
        action: action_opt.ok_or_else(|| "missing action for `slime notebook`".to_owned())?,
        file: file_opt.ok_or_else(|| "missing <file.slime> for `slime notebook`".to_owned())?,
        state,
        cell,
        code,
        steps,
        expect_digest,
        caps,
        io_cfg,
        json,
    })
}

fn render_state(action: &str, file: &str, state: &NotebookState, json: bool) {
    if json {
        let cells: Vec<String> = state
            .cells
            .iter()
            .map(|c| {
                let opt_s = |o: Option<&str>| {
                    o.map(|s| format!("\"{}\"", json_escape(s)))
                        .unwrap_or_else(|| "null".to_owned())
                };
                format!(
                    r#"{{"id":"{}","type":"{}","value":"{}","stdout":"{}","digest":"{}","rerun":{},"elapsed_ms":{:.3},"view":"{}","table_text":{},"plot_ascii":{},"plot_svg":{}}}"#,
                    json_escape(&c.id),
                    json_escape(&c.ty_src),
                    json_escape(&c.value_text),
                    json_escape(&c.stdout),
                    json_escape(&c.digest),
                    c.rerun,
                    c.elapsed_ms,
                    c.view.as_str(),
                    opt_s(c.table_text.as_deref()),
                    opt_s(c.plot_ascii.as_deref()),
                    opt_s(c.plot_svg.as_deref())
                )
            })
            .collect();
        println!(
            r#"{{"ok":true,"action":"{action}","file":"{}","notebook_digest":"{}","history_depth":{},"cells":[{}]}}"#,
            json_escape(file),
            json_escape(&state.notebook_digest),
            state.history.len(),
            cells.join(",")
        );
        return;
    }
    println!(
        "notebook {} [digest {}]",
        file,
        &state.notebook_digest[..12.min(state.notebook_digest.len())]
    );
    for c in &state.cells {
        let tag = if c.rerun { "rerun" } else { "snapshot" };
        println!("--- cell {} ({tag}, {}) = {}", c.id, c.ty_src, c.value_text);
        if !c.stdout.is_empty() {
            print!("{}", c.stdout);
        }
        if let Some(tbl) = &c.table_text {
            println!("{tbl}");
        }
        if let Some(plot) = &c.plot_ascii {
            println!("{plot}");
        }
    }
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let args = parse_args(raw).map_err(CliError::usage)?;
    let nb_path = Path::new(&args.file);
    let state_path = args
        .state
        .unwrap_or_else(|| NotebookState::state_path_for(nb_path));

    match args.action {
        NbAction::Inspect => {
            let src = fs::read_to_string(nb_path)
                .map_err(|e| CliError::runtime(format!("failed to read `{}`: {e}", args.file)))?;
            let cells = parse_notebook(&src).map_err(CliError::runtime)?;
            if args.json {
                let items: Vec<String> = cells
                    .iter()
                    .map(|c| {
                        let defs: Vec<String> = c.defines.iter().map(|s| format!("\"{}\"", json_escape(s))).collect();
                        let deps: Vec<String> = c.deps.iter().map(|s| format!("\"{}\"", json_escape(s))).collect();
                        let title = c.title.as_deref().map(|s| format!("\"{}\"", json_escape(s))).unwrap_or_else(|| "null".to_owned());
                        format!(
                            r#"{{"id":"{}","title":{title},"view":"{}","defines":[{}],"deps":[{}],"start_line":{},"end_line":{}}}"#,
                            json_escape(&c.id),
                            c.view.as_str(),
                            defs.join(","),
                            deps.join(","),
                            c.start_line,
                            c.end_line
                        )
                    })
                    .collect();
                println!(
                    r#"{{"ok":true,"action":"inspect","file":"{}","cells":[{}]}}"#,
                    json_escape(&args.file),
                    items.join(",")
                );
            } else {
                for c in cells {
                    println!(
                        "cell {} [view={}] defines={:?} deps={:?}",
                        c.id,
                        c.view.as_str(),
                        c.defines,
                        c.deps
                    );
                }
            }
            Ok(0)
        }
        NbAction::Edit => {
            let cell = args
                .cell
                .as_deref()
                .ok_or_else(|| CliError::usage("`notebook edit` requires --cell <ID>"))?;
            let code = args
                .code
                .as_deref()
                .ok_or_else(|| CliError::usage("`notebook edit` requires --code <SRC>"))?;
            let prev = NotebookState::load(&state_path).ok();
            let updated_src = render_updated_cell(nb_path, cell, code).map_err(CliError::runtime)?;
            let (_, state) =
                run_notebook_source(&updated_src, prev.as_ref(), args.io_cfg, args.caps, false)
                    .map_err(CliError::runtime)?;
            std::fs::write(nb_path, updated_src).map_err(|e| {
                CliError::runtime(format!("failed to update notebook `{}`: {e}", nb_path.display()))
            })?;
            state.save(&state_path).map_err(CliError::runtime)?;
            render_state("edit", &args.file, &state, args.json);
            Ok(0)
        }
        NbAction::StepBack => {
            let mut state = NotebookState::load(&state_path).map_err(CliError::runtime)?;
            step_back(&mut state, args.steps).map_err(CliError::runtime)?;
            state.save(&state_path).map_err(CliError::runtime)?;
            render_state("step-back", &args.file, &state, args.json);
            Ok(0)
        }
        NbAction::Run => {
            let prev = NotebookState::load(&state_path).ok();
            let (_, state) = run_notebook(nb_path, prev.as_ref(), args.io_cfg, args.caps, false)
                .map_err(CliError::runtime)?;
            state.save(&state_path).map_err(CliError::runtime)?;
            render_state("run", &args.file, &state, args.json);
            Ok(0)
        }
        NbAction::Replay => {
            let (_, state) = run_notebook(nb_path, None, args.io_cfg, args.caps, true)
                .map_err(CliError::runtime)?;
            if let Some(expected) = args.expect_digest.as_deref() {
                if state.notebook_digest != expected {
                    return Err(CliError::runtime(format!(
                        "notebook replay digest mismatch: expected `{expected}`, got `{}`",
                        state.notebook_digest
                    )));
                }
            }
            render_state("replay", &args.file, &state, args.json);
            Ok(0)
        }
    }
}
