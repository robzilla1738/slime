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
use crate::fix::{check_source_full, render_json as render_fix_json};
use crate::guide::render_guide;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Ndjson,
    ContentLength,
}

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
            let tools: Vec<String> = crate::cli::agent_tools()
                .into_iter()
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
            let Some(tool) = crate::cli::agent_tools().into_iter().find(|t| t.name == name) else {
                return Some(rpc_err(&id, -32602, &format!("unknown tool `{name}`")));
            };
            let (text, is_error) = match (tool.handler)(args) {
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

pub(crate) fn tool_check(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_fix(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let plan = opt_bool(args, "plan");
    let edition = match args.get("edition").and_then(JsonValue::as_str) {
        None | Some("") => None,
        Some(raw) => Some(Edition::parse(raw)?),
    };
    let expect_sha256 = args.get("expect_sha256").and_then(JsonValue::as_str);
    let reports = crate::fix::fix_path_checked(path, plan, edition, expect_sha256)?;
    let remaining: usize = reports.iter().map(|r| r.errors_after).sum();
    Ok((render_fix_json(&reports, plan, edition), remaining > 0))
}

pub(crate) fn tool_context(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_explain(args: &JsonValue) -> Result<(String, bool), String> {
    let query = req_str(args, "query")?;
    Ok((explain_query_json(query)?, false))
}

pub(crate) fn tool_guide(args: &JsonValue) -> Result<(String, bool), String> {
    let section = args.get("section").and_then(JsonValue::as_str);
    let list = opt_bool(args, "list");
    Ok((render_guide(section, list, true)?, false))
}

pub(crate) fn tool_fmt(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let check = opt_bool(args, "check");
    let rep = fmt_path(path, check)?;
    let is_err = rep.errors > 0 || (check && rep.changed > 0);
    Ok((rep.to_json(check), is_err))
}

pub(crate) fn tool_query_slimerun(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    let kind = req_str(args, "kind")?;
    if !path.ends_with(".slimerun") {
        let offset = args
            .get("offset")
            .and_then(JsonValue::as_usize)
            .map(|o| o as u32);
        let text_arg = args
            .get("name")
            .or_else(|| args.get("target"))
            .and_then(JsonValue::as_str);
        let expect_sha256 = args.get("expect_sha256").and_then(JsonValue::as_str);
        let apply = opt_bool(args, "apply");
        let out = crate::commands::query::run_code_query_json(
            path,
            kind,
            offset,
            text_arg,
            expect_sha256,
            apply,
        )?;
        return Ok((out, false));
    }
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

pub(crate) fn tool_rewind(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_prove(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_test_plan(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_keep(args: &JsonValue) -> Result<(String, bool), String> {
    let name = req_str(args, "name")?;
    let out = args.get("out").and_then(JsonValue::as_str);
    Ok((crate::v05_cli::keep_slimerun_render(replay_input(args)?, simulation_count(args)?, name, out, true)?, false))
}

pub(crate) fn tool_gpu_cost(args: &JsonValue) -> Result<(String, bool), String> {
    let path = req_str(args, "path")?;
    Ok((crate::v05_cli::gpu_cost_render(path, true)?, false))
}

pub(crate) fn tool_inspect_case(args: &JsonValue) -> Result<(String, bool), String> {
    Ok((crate::portable_case::inspect_json(req_str(args, "path")?)?, false))
}

pub(crate) fn tool_audit(args: &JsonValue) -> Result<(String, bool), String> {
    let path = args.get("path").and_then(JsonValue::as_str).unwrap_or(".");
    let report = crate::v05_cli::audit_target(path)?;
    Ok((slime_interop::audit::format_audit_json(&report), false))
}

pub(crate) fn tool_diff(args: &JsonValue) -> Result<(String, bool), String> {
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

pub(crate) fn tool_ci_plan(args: &JsonValue) -> Result<(String, bool), String> {
    let request = crate::ci::CiArgs::parse(&[
        "--plan".into(), "--base".into(), req_str(args, "base")?.into(), "--json".into(),
    ])?;
    Ok((request.render_json()?, false))
}
