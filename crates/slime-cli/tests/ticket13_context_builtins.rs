//! Verifies Ticket 13: `slime context` and `slime mcp` answer built-in queries
//! (`Map`, `Vec.push`, `Fs.read_bytes`, `.split`, and every entry in `ALL_BUILTINS`)
//! directly from the unified table in < 50 ms and < 300 tokens with zero bogus names.

use std::collections::BTreeSet;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use slime_diagnostics::builtins::{BuiltinKind, ALL_BUILTINS};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn estimate_tokens(text: &str) -> usize {
    // Same ceiling heuristic as `crates/slime-cli/src/guide.rs`: bytes / 3.5 + 1.
    (text.len().saturating_mul(2)).div_ceil(7)
}

#[test]
fn context_cli_answers_every_builtin_fast_and_under_300_tokens() {
    // Warm OS/dyld cache once so process-launch scanning of a freshly linked debug binary isn't measured.
    let _ = Command::new(slime_bin()).args(["context", "Map"]).output();

    // Required flagship queries from Ticket 13.
    for (q, must_contain) in [
        ("Vec.push", &["Vec<T>.push", "targets:", "grant: none", "related:"][..]),
        ("Fs.read_bytes", &["Fs.read_bytes", "--grant-fs", "targets:", "Idiomatic snippet:"][..]),
        ("Map", &["Map:", "insert", "get", "targets:", "grant: none"][..]),
        (".split", &["String", "str", ".split(", "targets:"][..]),
    ] {
        let start = Instant::now();
        let out = Command::new(slime_bin())
            .args(["context", q])
            .output()
            .expect("run slime context");
        let elapsed = start.elapsed();
        assert!(
            out.status.success(),
            "slime context {q} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let budget_ms = if cfg!(debug_assertions) { 150 } else { 50 };
        assert!(
            elapsed.as_millis() < budget_ms,
            "slime context {q} took {:?} (budget {budget_ms}ms)",
            elapsed
        );
        let text = String::from_utf8_lossy(&out.stdout);
        let tokens = estimate_tokens(&text);
        assert!(
            tokens < 300,
            "slime context {q} used ~{tokens} tokens (budget 300):\n{text}"
        );
        for needle in must_contain {
            assert!(
                text.contains(needle),
                "slime context {q} missing `{needle}`:\n{text}"
            );
        }
    }

    // Every unique built-in query name (exact type, Type.method, free fn, ctor, .method).
    let mut queries = BTreeSet::new();
    for e in ALL_BUILTINS {
        if matches!(e.kind, BuiltinKind::Free | BuiltinKind::Ctor) {
            queries.insert(e.method.to_owned());
        } else {
            queries.insert(e.receiver.to_owned());
            queries.insert(format!("{}.{}", e.receiver, e.method));
            queries.insert(format!(".{}", e.method));
        }
    }
    let valid_names: BTreeSet<String> = ALL_BUILTINS
        .iter()
        .flat_map(|e| {
            let mut v = vec![e.receiver.to_owned(), e.method.to_owned()];
            v.push(format!("{}.{}", e.receiver, e.method));
            v
        })
        .collect();

    for q in &queries {
        let start = Instant::now();
        let out = Command::new(slime_bin())
            .args(["context", q, "--json"])
            .output()
            .expect("run slime context --json");
        let elapsed = start.elapsed();
        assert!(
            out.status.success(),
            "slime context {q} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let budget_ms = if cfg!(debug_assertions) { 150 } else { 50 };
        assert!(
            elapsed.as_millis() < budget_ms,
            "slime context {q} took {:?} (budget {budget_ms}ms)",
            elapsed
        );
        let raw = String::from_utf8_lossy(&out.stdout);
        let parsed = slime_lsp::json::parse_json(&raw).expect("valid JSON");
        let api = parsed.get("api").expect("builtin api object");
        assert_eq!(api.get("kind").and_then(|v| v.as_str()), Some("builtin"));
        let tokens = parsed
            .get("estimated_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(999);
        assert!(
            tokens < 300,
            "slime context {q} reported {tokens} tokens (budget 300): {raw}"
        );
        if let Some(rels) = api.get("relatives").and_then(|v| v.as_array()) {
            for r in rels {
                let name = r.as_str().expect("relative string");
                assert!(
                    valid_names.contains(name),
                    "slime context {q} returned bogus relative `{name}`"
                );
            }
        }
    }
    assert!(queries.len() >= 300, "expected >= 300 unique queries, got {}", queries.len());
}

#[test]
fn mcp_slime_context_returns_exact_builtin_answers() {
    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn slime mcp");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let msgs = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"slime_context","arguments":{"target":"Vec.push"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"slime_context","arguments":{"target":"Fs.read_bytes"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"slime_context","arguments":{"target":"Map"}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"slime_context","arguments":{"target":".split"}}}"#,
        ];
        for m in msgs {
            writeln!(stdin, "{m}").expect("write mcp msg");
        }
    }
    let out = child.wait_with_output().expect("wait slime mcp");
    assert!(out.status.success(), "mcp exited {:?}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 5, "expected 5 MCP replies, got:\n{stdout}");
    for (idx, needle) in [
        (1, "Vec<T>.push"),
        (2, "--grant-fs"),
        (3, "Map:"),
        (4, ".split("),
    ] {
        assert!(
            lines[idx].contains(r#""isError":false"#) && lines[idx].contains(needle),
            "MCP reply {idx} missing `{needle}`:\n{}",
            lines[idx]
        );
    }
}
