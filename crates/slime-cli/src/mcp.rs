//! Zero-dependency stdio MCP (Model Context Protocol) server (`slime mcp`).
//!
//! Supports both newline-delimited JSON-RPC 2.0 (standard MCP stdio framing)
//! and `Content-Length` framed JSON-RPC 2.0, replying in the same framing
//! detected on input.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};

use slime_lsp::json::{parse_json, JsonValue};
use slime_lsp::transport::write_message;
use slime_syntax::Edition;

use crate::commands::{fmt_path, json_escape, read_source, resolve_package_dir};
use crate::context::{gather_context, render_json as render_context_json};
use crate::explain::explain_query_json;
use crate::fix::{check_source_full, fix_path, render_json as render_fix_json};
use crate::guide::render_guide;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Ndjson,
    ContentLength,
}

type ToolHandler = fn(&JsonValue) -> Result<(String, bool), String>;

struct ToolSpec {
    name: &'static str,
    description: &'static str,
    schema_json: &'static str,
    handler: ToolHandler,
}

const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "slime_check",
        description: "Parse, resolve, type-check, and verify a Slime file or package.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
        handler: tool_check,
    },
    ToolSpec {
        name: "slime_fix",
        description: "Apply verified non-overlapping safe autofixes (or dry-run with plan=true).",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"plan":{"type":"boolean"},"edition":{"type":"string"}},"required":["path"]}"#,
        handler: tool_fix,
    },
    ToolSpec {
        name: "slime_context",
        description: "Return token-budgeted context for a built-in (Map, Vec.push, Fs.read_bytes, .split) or project symbol/file:line. Set compile_target for exact API facts.",
        schema_json: r#"{"type":"object","properties":{"target":{"type":"string"},"path":{"type":"string"},"tokens":{"type":"integer"},"compile_target":{"type":"string","enum":["native","web"]}},"required":["target"]}"#,
        handler: tool_context,
    },
    ToolSpec {
        name: "slime_explain",
        description: "Explain a Slime error code (failing + fixed examples) or language/stdlib topic.",
        schema_json: r#"{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}"#,
        handler: tool_explain,
    },
    ToolSpec {
        name: "slime_guide",
        description: "Read the embedded Slime Agent Guide (SKILL.md), optionally filtered by section or --list.",
        schema_json: r#"{"type":"object","properties":{"section":{"type":"string"},"list":{"type":"boolean"}}}"#,
        handler: tool_guide,
    },
    ToolSpec {
        name: "slime_fmt",
        description: "Format a Slime file, directory, or package canonically (or verify with check=true).",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"check":{"type":"boolean"}},"required":["path"]}"#,
        handler: tool_fmt,
    },
    ToolSpec {
        name: "slime_query",
        description: "Query a recorded .slimerun session (events, tasks, value, last-write).",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"kind":{"type":"string"},"at":{"type":"string"},"target":{"type":"string"}},"required":["path","kind"]}"#,
        handler: tool_query_slimerun,
    },
    ToolSpec {
        name: "slime_inspect_case",
        description: "Read .slimecase or SLMRUN02 provenance and event order without executing a candidate or exposing payloads.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}"#,
        handler: |args| Ok((crate::portable_case::inspect_json(req_str(args, "path")?)?,false)),
    },
    ToolSpec {
        name: "slime_rewind",
        description: "Rewind a recorded .slimerun session offline using checkpoint restore and step-back.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"request":{"type":"string"},"at":{"type":"string"},"step_back":{"type":"integer","minimum":0}},"required":["path"]}"#,
        handler: tool_rewind,
    },
    ToolSpec {
        name: "slime_prove",
        description: "Check a candidate offline against a .slimerun recording, retained .slimecase or generated .slime companion test. Refuses live I/O self-grants and contract edits.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"candidate":{"type":"string"},"source":{"type":"string"},"original":{"type":"string"},"expect":{"type":"string"},"emit_test":{"type":"string"},"sims":{"type":"integer","minimum":0},"continue_sim":{"type":"boolean"}},"required":["path"]}"#,
        handler: tool_prove,
    },
    ToolSpec {
        name: "slime_test_plan",
        description: "Run tests with dependency/reuse planning (`slime test --plan --json`).",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"offline":{"type":"boolean"}},"required":["path"]}"#,
        handler: tool_test_plan,
    },
    ToolSpec {
        name: "slime_keep",
        description: "Emit a scalar regression that fails on the original and passes on the candidate.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"},"name":{"type":"string"},"source":{"type":"string"},"original":{"type":"string"},"expect":{"type":"string"},"out":{"type":"string"},"sims":{"type":"integer","minimum":0},"continue_sim":{"type":"boolean"}},"required":["path","name","source","expect"]}"#,
        handler: tool_keep,
    },
    ToolSpec {
        name: "slime_gpu_cost",
        description: "Analyze static @gpu pass costs, bottleneck rankings, and occupancy estimates.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
        handler: tool_gpu_cost,
    },
    ToolSpec {
        name: "slime_diff",
        description: "Compare ordered VM observations across two Slime files or packages. Reports the first difference, unapproved changes and missing coverage.",
        schema_json: r#"{"type":"object","properties":{"base":{"type":"string"},"candidate":{"type":"string"},"case":{"type":"string"}},"required":["base","candidate","case"],"additionalProperties":false}"#,
        handler: tool_diff,
    },
    ToolSpec {
        name: "slime_ci_plan",
        description: "Preview CI checks for local changes since a Git revision. Always reports a shadow plan. Does not skip or run jobs.",
        schema_json: r#"{"type":"object","properties":{"base":{"type":"string"}},"required":["base"],"additionalProperties":false}"#,
        handler: tool_ci_plan,
    },
    ToolSpec {
        name: "slime_audit",
        description: "Audit trusted FFI packages, extern \"c\" symbols, raw pointers, and replay fidelity.",
        schema_json: r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
        handler: tool_audit,
    },
];

/// Runs the `slime mcp` stdio server until EOF.
pub(crate) fn cmd_mcp() -> Result<i32, String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    serve_stdio(&mut reader, &mut writer).map(|()| 0)
}

pub(crate) fn serve_stdio<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    while let Some((framing, payload)) = read_framed(reader)? {
        if let Some(reply) = handle_message(&payload) {
            write_framed(writer, framing, &reply)?;
        }
    }
    Ok(())
}

fn read_framed<R: BufRead>(reader: &mut R) -> Result<Option<(Framing, String)>, String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("MCP stdin read error: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, rest)) = trimmed
            .split_once(':')
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        {
            let len: usize = rest
                .trim()
                .parse()
                .map_err(|_| format!("invalid Content-Length header: `{trimmed}`"))?;
            if len > 16 * 1024 * 1024 {
                return Err("MCP message exceeds 16 MiB limit".to_owned());
            }
            // Drain remaining header lines until blank separator line.
            loop {
                line.clear();
                let h = reader
                    .read_line(&mut line)
                    .map_err(|e| format!("MCP header read error: {e}"))?;
                if h == 0 {
                    return Err("unexpected EOF in MCP headers".to_owned());
                }
                if line.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("MCP body read error: {e}"))?;
            let text =
                String::from_utf8(buf).map_err(|e| format!("MCP body is not UTF-8: {e}"))?;
            return Ok(Some((Framing::ContentLength, text)));
        }
        return Ok(Some((Framing::Ndjson, trimmed.to_owned())));
    }
}

fn write_framed<W: Write>(writer: &mut W, framing: Framing, payload: &str) -> Result<(), String> {
    match framing {
        Framing::ContentLength => write_message(writer, payload)
            .map_err(|e| format!("MCP stdout write error: {e}")),
        Framing::Ndjson => {
            writer
                .write_all(payload.as_bytes())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| format!("MCP stdout write error: {e}"))
        }
    }
}

fn json_id(msg: &JsonValue) -> String {
    match msg.get("id") {
        Some(v) => v.to_json_string(),
        None => "null".to_owned(),
    }
}

fn rpc_ok(id: &str, result_json: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result_json}}}"#)
}

fn rpc_err(id: &str, code: i32, message: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":"{}"}}}}"#,
        json_escape(message)
    )
}

fn handle_message(raw: &str) -> Option<String> {
    let msg = match parse_json(raw) {
        Ok(v) => v,
        Err(e) => return Some(rpc_err("null", -32700, &format!("Parse error: {e}"))),
    };
    let method = msg.get("method").and_then(JsonValue::as_str).unwrap_or("");
    let has_id = msg.get("id").is_some();
    let id = json_id(&msg);

    // Notifications carry no `id` and expect no reply.
    if !has_id || method.starts_with("notifications/") {
        return None;
    }

    let params = msg.get("params");
    match method {
        "initialize" => Some(rpc_ok(
            &id,
            concat!(
                r#"{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"slime-mcp","version":""#,
                env!("CARGO_PKG_VERSION"),
                r#""}}"#
            ),
        )),
        "ping" => Some(rpc_ok(&id, "{}")),
        "tools/list" => {
            let tools: Vec<String> = TOOLS
                .iter()
                .map(|t| {
                    format!(
                        r#"{{"name":"{}","description":"{}","inputSchema":{}}}"#,
                        t.name,
                        json_escape(t.description),
                        t.schema_json
                    )
                })
                .collect();
            Some(rpc_ok(&id, &format!(r#"{{"tools":[{}]}}"#, tools.join(","))))
        }
        "tools/call" => {
            let Some(p) = params else {
                return Some(rpc_err(&id, -32602, "missing params for tools/call"));
            };
            let Some(name) = p.get("name").and_then(JsonValue::as_str) else {
                return Some(rpc_err(&id, -32602, "missing tool name"));
            };
            let empty_args = JsonValue::Object(BTreeMap::new());
            let args = p.get("arguments").unwrap_or(&empty_args);
            let Some(spec) = TOOLS.iter().find(|t| t.name == name) else {
                return Some(rpc_err(&id, -32602, &format!("unknown tool `{name}`")));
            };
            let (text, is_error) = match (spec.handler)(args) {
                Ok(res) => res,
                Err(msg) => (format!(r#"{{"error":"{}"}}"#, json_escape(&msg)), true),
            };
            Some(rpc_ok(
                &id,
                &format!(
                    r#"{{"content":[{{"type":"text","text":"{}"}}],"isError":{is_error}}}"#,
                    json_escape(&text)
                ),
            ))
        }
        _ => Some(rpc_err(&id, -32601, &format!("method not found: `{method}`"))),
    }
}

fn req_str<'a>(args: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("missing string argument `{key}`"))
}

fn opt_bool(args: &JsonValue, key: &str) -> bool {
    matches!(args.get(key), Some(JsonValue::Bool(true)))
}

fn tool_check(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = slime_diagnostics::SourceMap::new();
        let opts = slime_pkg::CompilePkgOptions {
            target: slime_pkg::TargetKind::Native,
            profile: slime_lower::BuildProfile::Dev,
            locked: false,
            offline: false,
            ..Default::default()
        };
        return match slime_pkg::compile_package_with_sources(&pkg_dir, &opts, &mut sources) {
            Ok(pkg) => Ok((
                crate::commands::PackageCheck::new(&pkg).render(&sources, true),
                false,
            )),
            Err(diags) => Ok((
                crate::commands::render_mapped_diags(&sources, &diags, true),
                true,
            )),
        };
    }
    let src = read_source(path)?;
    let (sources, diags) = check_source_full(path, &src);
    let has_errors = diags
        .iter()
        .any(|d| d.severity == slime_diagnostics::Severity::Error);
    if diags.is_empty() {
        Ok((format!(r#"{{"ok":true,"file":"{}"}}"#, json_escape(path)), false))
    } else {
        Ok((
            crate::commands::render_mapped_diags(&sources, &diags, true),
            has_errors,
        ))
    }
}

fn tool_fix(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let plan = opt_bool(args, "plan");
    let edition = match args.get("edition").and_then(JsonValue::as_str) {
        None | Some("") => None,
        Some(raw) => Some(Edition::parse(raw)?),
    };
    let reports = fix_path(path, plan, edition)?;
    let remaining: usize = reports.iter().map(|r| r.errors_after).sum();
    Ok((render_fix_json(&reports, plan, edition), remaining > 0))
}

fn tool_context(args: &JsonValue) -> Result<(String, bool), String> {
    let target = req_str(args, "target")?;
    let path = args.get("path").and_then(JsonValue::as_str);
    let tokens = args
        .get("tokens")
        .and_then(JsonValue::as_usize)
        .unwrap_or(2000);
    let compile_target = args.get("compile_target")
        .map(|v| crate::context::parse_target(v.as_str().ok_or("compile_target must be a string")?))
        .transpose()?;
    let report = gather_context(target, path, tokens, compile_target)?;
    Ok((render_context_json(&report), false))
}

fn tool_explain(args: &JsonValue) -> Result<(String, bool), String> {
    let query = req_str(args, "query")?;
    Ok((explain_query_json(query)?, false))
}

fn tool_guide(args: &JsonValue) -> Result<(String, bool), String> {
    let section = args.get("section").and_then(JsonValue::as_str);
    let list = opt_bool(args, "list");
    Ok((render_guide(section, list, true)?, false))
}

fn tool_fmt(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let check = opt_bool(args, "check");
    let rep = fmt_path(path, check)?;
    let is_err = rep.errors > 0 || (check && rep.changed > 0);
    Ok((rep.to_json(check), is_err))
}

fn tool_query_slimerun(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let kind = req_str(args, "kind")?;
    let at = args.get("at").and_then(JsonValue::as_str);
    let target = args.get("target").and_then(JsonValue::as_str);
    Ok((
        crate::v05_cli::query_slimerun_render(path, kind, at, target, true)?,
        false,
    ))
}

fn replay_input(args: &JsonValue) -> Result<crate::v05_cli::ReplayInput<'_>, String> {
    Ok(crate::v05_cli::ReplayInput {
        path: req_str(args, "path")?,
        source: args.get("source").and_then(JsonValue::as_str),
        original: args.get("original").and_then(JsonValue::as_str),
        expect: args.get("expect").and_then(JsonValue::as_str),
    })
}

fn simulation_count(args: &JsonValue) -> Result<usize, String> {
    let sims = match args.get("sims") {
        None => 0,
        Some(value) => value.as_usize().ok_or("sims must be a non-negative integer")?,
    };
    let sim = match args.get("continue_sim") {
        None | Some(JsonValue::Bool(false)) => sims,
        Some(JsonValue::Bool(true)) => sims.max(1),
        _ => return Err("continue_sim must be a boolean".into()),
    };
    Ok(sim)
}

fn check_mcp_refusals(args: &JsonValue) -> Option<(String, bool)> {
    let is_forbidden_flag_set = |key: &str| {
        matches!(
            args.get(key),
            Some(v) if !matches!(v, JsonValue::Bool(false) | JsonValue::Null)
        )
    };
    for key in ["grant_live", "allow_live_io", "live_access", "enable_network", "enable_fs"] {
        if is_forbidden_flag_set(key) {
            return Some((
                format!(
                    r#"{{"schema_version":3,"verdict":"fail","error_code":"E_REFUSED_LIVE_GRANT","exit_code":1,"refused":true,"detail":"MCP refused self-granting live capability flag `{key}`"}}"#
                ),
                true,
            ));
        }
    }
    for key in ["modify_contract", "update_expected", "approve_expected", "overwrite_contract"] {
        if is_forbidden_flag_set(key) {
            return Some((
                format!(
                    r#"{{"schema_version":3,"verdict":"fail","error_code":"E_REFUSED_CONTRACT_MUTATION","exit_code":1,"refused":true,"detail":"MCP refused expected-contract mutation flag `{key}`"}}"#
                ),
                true,
            ));
        }
    }
    None
}

fn tool_rewind(args: &JsonValue) -> Result<(String, bool), String> {
    if let Some(refused) = check_mcp_refusals(args) {
        return Ok(refused);
    }
    let path = req_str(args, "path")?;
    let request = args.get("request").and_then(JsonValue::as_str);
    let at = args.get("at").and_then(JsonValue::as_str);
    let step_back = args.get("step_back").and_then(JsonValue::as_usize).unwrap_or(0);
    let (code, text) = crate::v05_cli::request::rewind_render(path, request, at, step_back, true)?;
    Ok((text, code != 0))
}

fn tool_prove(args: &JsonValue) -> Result<(String, bool), String> {
    if let Some(refused) = check_mcp_refusals(args) {
        return Ok(refused);
    }
    let path = req_str(args, "path")?;
    if path.ends_with(".slimecase") || path.ends_with(".slime") {
        let candidate = req_str(args, "candidate")?;
        if args.get("expect").is_some() || args.get("emit_test").is_some() {
            return Err("a retained case already contains its contract".into());
        }
        let (code, text) = if path.ends_with(".slime") {
            crate::portable_case::source::run(path, candidate, true)?
        } else {
            crate::v05_cli::request::prove_v007_render(path, candidate, None, None, true)?
        };
        return Ok((text, code != 0));
    }
    if crate::v05_cli::request::is_slimerun02_file(path) {
        let candidate = args
            .get("candidate")
            .or_else(|| args.get("source"))
            .and_then(JsonValue::as_str)
            .unwrap_or(path);
        let expect = args.get("expect").and_then(JsonValue::as_str);
        let emit_test = args.get("emit_test").and_then(JsonValue::as_str);
        let (code, text) =
            crate::v05_cli::request::prove_v007_render(path, candidate, expect, emit_test, true)?;
        return Ok((text, code != 0));
    }
    let input = crate::v05_cli::ReplayInput {
        path,
        source: args
            .get("candidate")
            .or_else(|| args.get("source"))
            .and_then(JsonValue::as_str),
        original: args.get("original").and_then(JsonValue::as_str),
        expect: args.get("expect").and_then(JsonValue::as_str),
    };
    let (code, text) = crate::v05_cli::prove_render(input, simulation_count(args)?, true)?;
    Ok((text, code != 0))
}

fn tool_test_plan(args: &JsonValue) -> Result<(String, bool), String> {
    if let Some(refused) = check_mcp_refusals(args) {
        return Ok(refused);
    }
    let path = req_str(args, "path")?;
    let offline = match args.get("offline") {
        Some(JsonValue::Bool(b)) => *b,
        _ => true,
    };
    let (code, text) = crate::commands::test_plan_render(path, offline)?;
    Ok((text, code != 0))
}

fn tool_keep(args: &JsonValue) -> Result<(String, bool), String> {
    let name = req_str(args, "name")?;
    let out = args.get("out").and_then(JsonValue::as_str);
    Ok((crate::v05_cli::keep_slimerun_render(replay_input(args)?, simulation_count(args)?, name, out, true)?, false))
}

fn tool_gpu_cost(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    Ok((crate::v05_cli::gpu_cost_render(path, true)?, false))
}

fn tool_audit(args: &JsonValue) -> Result<(String, bool), String> {
    let path = args.get("path").and_then(JsonValue::as_str).unwrap_or(".");
    let report = crate::v05_cli::audit_target(path)?;
    Ok((slime_interop::audit::format_audit_json(&report), false))
}

fn tool_diff(args: &JsonValue) -> Result<(String, bool), String> {
    let request = crate::behavior_diff::DiffArgs::parse(&[
        req_str(args, "base")?.into(),
        req_str(args, "candidate")?.into(),
        "--case".into(),
        req_str(args, "case")?.into(),
        "--json".into(),
    ])?;
    let (code, report) = request.render()?;
    Ok((report, code != 0))
}

fn tool_ci_plan(args: &JsonValue) -> Result<(String, bool), String> {
    let request = crate::ci::CiArgs::parse(&[
        "--plan".into(), "--base".into(), req_str(args, "base")?.into(), "--json".into(),
    ])?;
    Ok((request.render_json()?, false))
}
