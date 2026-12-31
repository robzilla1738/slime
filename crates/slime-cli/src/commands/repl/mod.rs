//! `slime repl` checked interactive prompt (`Y08`).

use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};
use std::path::Path;

use crate::cap_providers::RunIoConfig;
use crate::cli::*;
use crate::commands::json_escape;
use crate::commands::shared::next_arg;
use crate::scripting::session::{delimiter_balance, ReplSession};
use crate::scripting::{grants_to_json, try_parse_grant_flag, validate_io_config};

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"repl"##,
    about: r##"Run a checked interactive Slime prompt with explicit effects and snapshots"##,
    help: &[HelpBlock {
        order: 140,
        text: r##"  repl [--use CAP]... [--grant-fs DIR [--grant-fs-ro]] [--grant-net SPEC] [--grant-db PATH]
       [--io-mode os|memory|recorded|failing] [--strict] [--json]
                                                 Checked interactive prompt with snapshots and grants"##,
    }],
    options: &[
        OptionSpec { flags: &[r##"--use"##], value: Some(r##"CAP"##), help: r##"Declare an allowed capability in the session (repeatable)"## },
        OptionSpec { flags: &[r##"--io-mode"##], value: Some(r##"os|memory|recorded|failing"##), help: r##"Provider I/O mode"## },
        OptionSpec { flags: &[r##"--grant-fs"##], value: Some(r##"DIR"##), help: r##"Read-write filesystem grant"## },
        OptionSpec { flags: &[r##"--grant-fs-ro"##], value: None, help: r##"Make preceding filesystem grant read-only"## },
        OptionSpec { flags: &[r##"--grant-net"##], value: Some(r##"SPEC"##), help: r##"Network grant (repeatable)"## },
        OptionSpec { flags: &[r##"--grant-db"##], value: Some(r##"PATH"##), help: r##"Database grant"## },
        OptionSpec { flags: &[r##"--record-io"##], value: Some(r##"PATH"##), help: r##"Record provider I/O transcript"## },
        OptionSpec { flags: &[r##"--replay-io"##], value: Some(r##"PATH"##), help: r##"Replay provider I/O transcript"## },
        OptionSpec { flags: &[r##"--strict"##], value: None, help: r##"Exit 1 if any evaluated cell fails"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit one JSON line per evaluated cell"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "ok,type,value,stdout,effects,grants,digest,elapsed_ms",
    },
    agent: None,
    run,
};

struct ReplArgs {
    io_cfg: RunIoConfig,
    caps: BTreeSet<String>,
    strict: bool,
    json: bool,
}

fn parse_args(args: &[String]) -> Result<ReplArgs, String> {
    let mut io_cfg = RunIoConfig::default();
    let mut caps = BTreeSet::new();
    let mut strict = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        if try_parse_grant_flag(args, &mut i, &mut io_cfg)? {
            i += 1;
            continue;
        }
        match args[i].as_str() {
            "--use" => {
                caps.insert(next_arg(args, &mut i, "--use")?);
            }
            "--strict" => strict = true,
            "--json" => json = true,
            other => return Err(format!("unknown option `{other}` for `slime repl`")),
        }
        i += 1;
    }
    validate_io_config(&io_cfg)?;
    Ok(ReplArgs {
        io_cfg,
        caps,
        strict,
        json,
    })
}

fn print_help() {
    println!(
        "Slime REPL commands:\n\
         \x20 :help                 Show this help\n\
         \x20 :type <expr>          Infer type and effects without executing\n\
         \x20 :effects              Show declared effects and active runtime grants\n\
         \x20 :use <Cap>            Allow capability in cell `uses {{ ... }}`\n\
         \x20 :unuse <Cap>          Remove capability from cell `uses {{ ... }}`\n\
         \x20 :grant fs <dir> [ro]  Set filesystem grant\n\
         \x20 :grant net <spec>     Add network grant\n\
         \x20 :grant db <path>      Set database grant\n\
         \x20 :bindings             List live bindings and types\n\
         \x20 :history              List cell snapshots\n\
         \x20 :undo                 Step back to previous snapshot\n\
         \x20 :reset                Clear items, bindings, and snapshots\n\
         \x20 :load <file.slime>    Load item definitions from file\n\
         \x20 :save <file.slime>    Save session as a runnable Slime notebook\n\
         \x20 :quit | :q            Exit cleanly"
    );
}

fn handle_meta(session: &mut ReplSession, cmd: &str, json: bool) -> Result<bool, String> {
    let mut parts = cmd.split_whitespace();
    let verb = parts.next().unwrap_or("");
    let rest = cmd[verb.len()..].trim();
    match verb {
        ":quit" | ":q" => return Ok(true),
        ":help" | ":h" => {
            if json {
                println!(r#"{{"ok":true,"command":"help"}}"#);
            } else {
                print_help();
            }
        }
        ":type" => {
            if rest.is_empty() {
                return Err("usage: :type <expr>".into());
            }
            let (ty, effects) = session.type_of(rest)?;
            if json {
                let eff: Vec<String> = effects
                    .iter()
                    .map(|e| format!("\"{}\"", json_escape(e)))
                    .collect();
                println!(
                    r#"{{"ok":true,"command":"type","type":"{}","effects":[{}]}}"#,
                    json_escape(&ty),
                    eff.join(",")
                );
            } else {
                println!("{ty}  (effects: {})", if effects.is_empty() { "pure".to_owned() } else { effects.join(", ") });
            }
        }
        ":effects" => {
            if json {
                let caps: Vec<String> = session
                    .declared_caps
                    .iter()
                    .map(|c| format!("\"{}\"", json_escape(c)))
                    .collect();
                println!(
                    r#"{{"ok":true,"command":"effects","declared_caps":[{}],"grants":{}}}"#,
                    caps.join(","),
                    grants_to_json(&session.io_cfg)
                );
            } else {
                let caps: Vec<&str> = session.declared_caps.iter().map(String::as_str).collect();
                let caps_str = if caps.is_empty() {
                    "none".to_owned()
                } else {
                    caps.join(", ")
                };
                println!(
                    "declared caps: {caps_str}\ngrants: {}",
                    grants_to_json(&session.io_cfg)
                );
            }
        }
        ":use" => {
            if rest.is_empty() {
                return Err("usage: :use <Capability>".into());
            }
            session.declared_caps.insert(rest.to_owned());
            if json {
                println!(r#"{{"ok":true,"command":"use","cap":"{}"}}"#, json_escape(rest));
            } else {
                println!("enabled capability `{rest}`");
            }
        }
        ":unuse" => {
            session.declared_caps.remove(rest);
            if json {
                println!(r#"{{"ok":true,"command":"unuse","cap":"{}"}}"#, json_escape(rest));
            } else {
                println!("removed capability `{rest}`");
            }
        }
        ":grant" => {
            if let Some(fs_rest) = rest.strip_prefix("fs ") {
                let (dir, ro) = parse_grant_fs(fs_rest)?;
                session.io_cfg.fs_root = Some((Path::new(&dir).to_path_buf(), ro));
                session.declared_caps.insert("Fs".to_owned());
            } else if let Some(spec) = rest.strip_prefix("net ").map(str::trim).filter(|s| !s.is_empty()) {
                session.io_cfg.net_grant.push(spec.to_owned());
                validate_io_config(&session.io_cfg)?;
                session.declared_caps.insert("Net".to_owned());
            } else if let Some(path) = rest.strip_prefix("db ").map(str::trim).filter(|s| !s.is_empty()) {
                session.io_cfg.db_grant = Some(unquote_repl_arg(path)?);
                session.declared_caps.insert("Db".to_owned());
            } else {
                return Err("usage: :grant fs <dir> [ro] | net <spec> | db <path>".into());
            }
            if json {
                println!(
                    r#"{{"ok":true,"command":"grant","grants":{}}}"#,
                    grants_to_json(&session.io_cfg)
                );
            } else {
                println!("updated grants: {}", grants_to_json(&session.io_cfg));
            }
        }
        ":bindings" => {
            if json {
                let items: Vec<String> = session
                    .bindings
                    .iter()
                    .map(|b| {
                        format!(
                            r#"{{"name":"{}","type":"{}","value":"{}","digest":"{}"}}"#,
                            json_escape(&b.name),
                            json_escape(&b.ty_src),
                            json_escape(&b.value.display()),
                            json_escape(&b.digest)
                        )
                    })
                    .collect();
                println!(r#"{{"ok":true,"command":"bindings","bindings":[{}]}}"#, items.join(","));
            } else if session.bindings.is_empty() {
                println!("(no bindings)");
            } else {
                for b in &session.bindings {
                    println!("{}: {} = {}", b.name, b.ty_src, b.value.display());
                }
            }
        }
        ":history" => {
            if json {
                let items: Vec<String> = session
                    .history
                    .iter()
                    .enumerate()
                    .map(|(idx, s)| {
                        format!(
                            r#"{{"step":{},"value":"{}","digest":"{}"}}"#,
                            idx + 1,
                            json_escape(&s.value_text),
                            json_escape(&s.digest)
                        )
                    })
                    .collect();
                println!(r#"{{"ok":true,"command":"history","history":[{}]}}"#, items.join(","));
            } else {
                for (idx, s) in session.history.iter().enumerate() {
                    println!("#{:<2} {}  [{}]", idx + 1, s.value_text, &s.digest[..8.min(s.digest.len())]);
                }
            }
        }
        ":undo" => match session.undo() {
            Some(popped) => {
                if json {
                    println!(
                        r#"{{"ok":true,"command":"undo","reverted":"{}"}}"#,
                        json_escape(&popped.value_text)
                    );
                } else {
                    println!("reverted snapshot ({})", popped.value_text);
                }
            }
            None => return Err("nothing to undo".into()),
        },
        ":reset" => {
            session.reset();
            if json {
                println!(r#"{{"ok":true,"command":"reset"}}"#);
            } else {
                println!("session reset");
            }
        }
        ":load" => {
            if rest.is_empty() {
                return Err("usage: :load <file.slime>".into());
            }
            let src = std::fs::read_to_string(rest)
                .map_err(|e| format!("failed to read `{rest}`: {e}"))?;
            let out = session.eval(&src)?;
            if json {
                println!(
                    r#"{{"ok":true,"command":"load","file":"{}","digest":"{}"}}"#,
                    json_escape(rest),
                    json_escape(&out.digest)
                );
            } else {
                println!("loaded `{rest}`");
            }
        }
        ":save" => {
            if rest.is_empty() {
                return Err("usage: :save <file.slime>".into());
            }
            std::fs::write(rest, session.export_slime())
                .map_err(|e| format!("failed to write `{rest}`: {e}"))?;
            if json {
                println!(r#"{{"ok":true,"command":"save","file":"{}"}}"#, json_escape(rest));
            } else {
                println!("saved `{rest}`");
            }
        }
        other => return Err(format!("unknown REPL command `{other}` (try :help)")),
    }
    Ok(false)
}

fn unquote_repl_arg(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if let Some(after_open) = t.strip_prefix('"') {
        let inner = after_open
            .strip_suffix('"')
            .ok_or_else(|| "unclosed quote in REPL command".to_owned())?;
        Ok(inner.to_owned())
    } else {
        Ok(t.to_owned())
    }
}

fn parse_grant_fs(raw: &str) -> Result<(String, bool), String> {
    let t = raw.trim();
    if let Some(after_open) = t.strip_prefix('"') {
        let end = after_open
            .find('"')
            .ok_or_else(|| "unclosed quote in :grant fs path".to_owned())?;
        let dir = after_open[..end].to_owned();
        let tail = after_open[end + 1..].trim();
        let ro = match tail {
            "" => false,
            "ro" => true,
            _ => return Err("usage: :grant fs <dir> [ro]".into()),
        };
        if dir.is_empty() {
            return Err("usage: :grant fs <dir> [ro]".into());
        }
        return Ok((dir, ro));
    }
    let (dir, ro) = match t.strip_suffix(" ro") {
        Some(before) => (before.trim(), true),
        None => (t, false),
    };
    if dir.is_empty() {
        return Err("usage: :grant fs <dir> [ro]".into());
    }
    Ok((dir.to_owned(), ro))
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let args = parse_args(raw).map_err(CliError::usage)?;
    let mut session = ReplSession::new(args.io_cfg, args.caps);
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    let mut pending = String::new();
    let mut had_error = false;
    let interactive = io::IsTerminal::is_terminal(&stdin);

    loop {
        if interactive {
            let prompt = if pending.is_empty() { "slime> " } else { "  ...> " };
            print!("{prompt}");
            let _ = io::stdout().flush();
        }
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| CliError::runtime(format!("stdin read failed: {e}")))?;
        if n == 0 {
            if !pending.trim().is_empty() {
                had_error = true;
                let msg = "unterminated input at EOF (unclosed delimiter)";
                if args.json {
                    println!(r#"{{"ok":false,"error":"{msg}"}}"#);
                } else {
                    eprintln!("error: {msg}");
                }
            }
            break;
        }
        let trimmed = line.trim();
        if pending.is_empty() && trimmed.is_empty() {
            continue;
        }
        if pending.is_empty() && trimmed.starts_with(':') {
            match handle_meta(&mut session, trimmed, args.json) {
                Ok(true) => break,
                Ok(false) => {}
                Err(msg) => {
                    had_error = true;
                    if args.json {
                        println!(r#"{{"ok":false,"error":"{}"}}"#, json_escape(&msg));
                    } else {
                        eprintln!("error: {msg}");
                    }
                }
            }
            continue;
        }
        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(line.trim_end_matches(['\r', '\n']));
        if delimiter_balance(&pending) > 0 {
            continue;
        }
        let cell = std::mem::take(&mut pending);
        match session.eval(&cell) {
            Ok(out) => {
                if args.json {
                    let eff: Vec<String> = out
                        .effects
                        .iter()
                        .map(|e| format!("\"{}\"", json_escape(e)))
                        .collect();
                    println!(
                        r#"{{"ok":true,"type":"{}","value":"{}","stdout":"{}","effects":[{}],"grants":{},"digest":"{}","elapsed_ms":{:.3}}}"#,
                        json_escape(&out.ty_src),
                        json_escape(&out.value_text),
                        json_escape(&out.stdout),
                        eff.join(","),
                        grants_to_json(&session.io_cfg),
                        json_escape(&out.digest),
                        out.elapsed_ms
                    );
                } else {
                    if !out.stdout.is_empty() {
                        print!("{}", out.stdout);
                    }
                    if let Some(bname) = out.bound_name {
                        println!("{bname}: {} = {}", out.ty_src, out.value_text);
                    } else {
                        println!("{} : {}", out.value_text, out.ty_src);
                    }
                }
            }
            Err(msg) => {
                had_error = true;
                if args.json {
                    println!(r#"{{"ok":false,"error":"{}"}}"#, json_escape(&msg));
                } else {
                    eprint!("{msg}");
                    if !msg.ends_with('\n') {
                        eprintln!();
                    }
                }
            }
        }
    }
    crate::child_scope::cancel_all_scopes(50);
    if args.strict && had_error {
        Ok(1)
    } else {
        Ok(0)
    }
}
