//! Independent reviewer checks for the H13 command-folder split.
//!
//! These exercise contracts the submitted goldens do not cover:
//! 1. `run` help, examples and parser option names stay in sync, and every
//!    documented example still parses (restoring an existing guard that was
//!    dropped when `args.rs` was removed).
//! 2. Every MCP tool listed by `tools/list` actually dispatches through its
//!    declared handler on `tools/call`.
//! 3. Usage/parse errors keep the historical exit-2 contract and write only
//!    to stderr.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use slime_lsp::json::{parse_json, JsonValue};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_h13_contract_{label}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn run_help_lists_and_parses_every_option_and_example() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source =
        fs::read_to_string(manifest_dir.join("src/commands/run/mod.rs")).expect("read run module");
    let parser = source
        .split_once("fn parse_run(")
        .expect("run parser")
        .1
        .split_once("\n}")
        .expect("end of run parser")
        .0;
    let flags: BTreeSet<&str> = parser
        .split('"')
        .filter(|s| s.starts_with("--") && !s.contains(char::is_whitespace))
        .collect();
    assert!(!flags.is_empty());

    let help = Command::new(slime_bin())
        .args(["run", "--help"])
        .output()
        .expect("run help");
    assert!(help.status.success(), "run --help failed: {help:?}");
    assert!(help.stderr.is_empty(), "run --help wrote stderr");
    let help_text = String::from_utf8(help.stdout).expect("UTF-8 help");
    let (usage, examples) = help_text
        .split_once("    Examples\n")
        .expect("run examples");
    let listed: BTreeSet<&str> = usage
        .split_ascii_whitespace()
        .map(|word| word.trim_matches(['[', ']']))
        .filter(|word| word.starts_with("--"))
        .collect();

    let dir = temp_dir("run_help");
    let mut shown = BTreeSet::new();
    for example in examples
        .lines()
        .filter_map(|line| line.trim().strip_prefix("slime run "))
    {
        let args: Vec<&str> = example.split_ascii_whitespace().collect();
        let out = Command::new(slime_bin())
            .args(["run"])
            .args(&args)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|e| panic!("run example `{example}`: {e}"));
        // Parsing must accept the example. Every example names a source file
        // that does not exist in the empty temp dir, so execution fails with
        // the runtime exit code 1, never the usage exit code 2.
        assert_eq!(
            out.status.code(),
            Some(1),
            "example `{example}` did not parse/run as expected: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        shown.extend(
            example
                .split_ascii_whitespace()
                .filter(|word| word.starts_with("--")),
        );
    }
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(flags, listed, "run usage and parser disagree");
    assert_eq!(flags, shown, "run examples and parser disagree");
}

#[test]
fn mcp_tools_call_dispatches_every_declared_handler() {
    let dir = temp_dir("mcp_dispatch");
    fs::write(dir.join("ok.slime"), "pub fn main() -> i32 { 0 }\n").expect("write source");

    let tools = [
        ("slime_check", Some("path")),
        ("slime_fix", Some("path")),
        ("slime_context", Some("target")),
        ("slime_explain", Some("query")),
        ("slime_guide", None),
        ("slime_fmt", Some("path")),
        ("slime_query", Some("path")),
        ("slime_inspect_case", Some("path")),
        ("slime_rewind", Some("path")),
        ("slime_prove", Some("path")),
        ("slime_test_plan", Some("path")),
        ("slime_keep", Some("name")),
        ("slime_gpu_cost", Some("path")),
        ("slime_diff", Some("base")),
        ("slime_ci_plan", Some("base")),
        ("slime_audit", None),
    ];
    let mut input = String::new();
    for (index, (name, _)) in tools.iter().enumerate() {
        let arguments = if *name == "slime_audit" {
            r#"{"path":"ok.slime"}"#
        } else {
            "{}"
        };
        input.push_str(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}\n",
            index + 1
        ));
    }
    input.push_str(
        "{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":{\"name\":\"no_such_tool\",\"arguments\":{}}}\n",
    );

    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slime mcp");
    child
        .stdin
        .take()
        .expect("mcp stdin")
        .write_all(input.as_bytes())
        .expect("write mcp requests");
    let output = child.wait_with_output().expect("wait slime mcp");
    let _ = fs::remove_dir_all(&dir);
    assert!(output.status.success(), "mcp failed: {output:?}");
    assert!(output.stderr.is_empty(), "mcp wrote stderr: {:?}", output.stderr);

    let stdout = String::from_utf8(output.stdout).expect("UTF-8 mcp stdout");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), tools.len() + 1, "unexpected MCP replies: {stdout}");

    for (index, (name, missing)) in tools.iter().enumerate() {
        let reply = parse_json(lines[index]).unwrap_or_else(|e| panic!("{name}: bad JSON: {e}"));
        assert_eq!(
            reply.get("id").and_then(JsonValue::as_u64),
            Some(index as u64 + 1),
            "{name}: wrong id in {lines:?}"
        );
        let result = reply
            .get("result")
            .unwrap_or_else(|| panic!("{name}: missing result: {}", lines[index]));
        let text = result
            .get("content")
            .and_then(JsonValue::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(JsonValue::as_str)
            .unwrap_or_else(|| panic!("{name}: missing result text: {}", lines[index]));
        match missing {
            Some(arg) => {
                assert_eq!(
                    result.get("isError"),
                    Some(&JsonValue::Bool(true)),
                    "{name}: expected missing-argument error: {text}"
                );
                assert!(
                    text.contains(&format!("missing string argument `{arg}`")),
                    "{name}: wrong handler answered: {text}"
                );
            }
            None => {
                assert_eq!(
                    result.get("isError"),
                    Some(&JsonValue::Bool(false)),
                    "{name}: handler returned error: {text}"
                );
                if *name == "slime_audit" {
                    assert!(text.contains("\"overall_fidelity\""), "{text}");
                } else {
                    assert!(text.contains("\"schema_version\""), "{text}");
                }
            }
        }
    }
    let unknown = parse_json(lines[tools.len()]).expect("unknown-tool reply JSON");
    let error = unknown
        .get("error")
        .unwrap_or_else(|| panic!("missing error object: {}", lines[tools.len()]));
    assert_eq!(error.get("code"), Some(&JsonValue::Number(-32602.0)));
    assert!(
        error
            .get("message")
            .and_then(JsonValue::as_str)
            .is_some_and(|message| message.contains("unknown tool `no_such_tool`")),
        "unexpected unknown-tool reply: {}",
        lines[tools.len()]
    );
}

#[test]
fn usage_errors_exit_two_on_stderr_only() {
    let dir = temp_dir("usage_errors");
    let commands_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut checked = 0;
    for entry in fs::read_dir(&commands_dir).expect("read src/commands") {
        let entry = entry.expect("command entry");
        if !entry.path().is_dir() || !entry.path().join("mod.rs").is_file() {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().into_owned();
        // `lsp` historically ignores extra args and `restore` accepts any single
        // token as a registry package name; both reach runtime instead of usage.
        if matches!(folder.as_str(), "lsp" | "restore") {
            continue;
        }
        let cli_name = folder.replace('_', "-");
        let out = Command::new(slime_bin())
            .args([cli_name.as_str(), "--definitely-not-a-flag"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|e| panic!("run {cli_name}: {e}"));
        assert_eq!(
            out.status.code(),
            Some(2),
            "{cli_name} unknown option exit: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "{cli_name} wrote usage error to stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with("error: "),
            "{cli_name} usage error missing stderr prefix: {stderr}"
        );
        checked += 1;
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(checked >= 35, "expected to check every command folder, checked {checked}");

    let unknown = Command::new(slime_bin())
        .arg("no-such-subcommand")
        .output()
        .expect("run unknown subcommand");
    assert_eq!(unknown.status.code(), Some(2));
    assert!(unknown.stdout.is_empty());
    assert!(String::from_utf8_lossy(&unknown.stderr).starts_with("error: "));
}
