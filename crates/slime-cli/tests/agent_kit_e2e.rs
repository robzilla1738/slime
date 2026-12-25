//! End-to-end tests for T24 Phase A Agent Kit: `context`, `guide`, package `fmt`, `fix <pkg>`, and `mcp`.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn agent_kit_context_guide_fmt_pkg_fix_and_mcp() {
    let dir = std::env::temp_dir().join(format!("slime_agent_kit_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir).expect("create src dir");

    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"demo_kit\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");

    let lib_path = src_dir.join("lib.slime");
    let lib_src = "\
@copy
pub struct Point {
    pub x: i32,
    pub y: i32,
}

fn helper(p: Point) -> i32 {
    p.x + p.y
}

pub fn entry(a: i32, b: i32) -> i32 {
    let p = Point { x: a, y: b }
    helper(p)
}
";
    fs::write(&lib_path, lib_src).expect("write lib.slime");

    // Second unformatted file inside `src/` to exercise package-wide `slime fmt`.
    let extra_path = src_dir.join("extra.slime");
    fs::write(&extra_path, "fn   messy( x:i32 )->i32{x+1}\n").expect("write extra.slime");

    // Broken file to exercise `slime_fix` via MCP.
    let broken_path = dir.join("broken.slime");
    fs::write(
        &broken_path,
        "enum Mode { A, B }\nfn f() -> Mode { Mode::A }\n",
    )
    .expect("write broken.slime");

    let dir_str = dir.to_str().expect("utf8 dir");
    let lib_str = lib_path.to_str().expect("utf8 lib");
    let broken_str = broken_path.to_str().expect("utf8 broken");

    // 1. `slime context` by symbol + --json.
    let ctx = Command::new(slime_bin())
        .args(["context", "helper", "--path", dir_str, "--json"])
        .output()
        .expect("run slime context symbol");
    let ctx_out = String::from_utf8_lossy(&ctx.stdout);
    assert!(ctx.status.success(), "context failed: {ctx_out} {}", String::from_utf8_lossy(&ctx.stderr));
    assert!(ctx_out.contains("\"target\":\"helper\""), "{ctx_out}");
    assert!(ctx_out.contains("struct Point"), "expected referenced Point type: {ctx_out}");
    assert!(ctx_out.contains("entry"), "expected caller entry: {ctx_out}");

    // 2. `slime context` by file:line and strict --tokens truncation.
    let ctx_line = Command::new(slime_bin())
        .args([
            "context",
            &format!("{lib_str}:8"),
            "--tokens",
            "40",
            "--json",
        ])
        .output()
        .expect("run slime context file:line");
    let ctx_line_out = String::from_utf8_lossy(&ctx_line.stdout);
    assert!(ctx_line.status.success(), "{ctx_line_out}");
    assert!(ctx_line_out.contains("\"token_budget\":40"), "{ctx_line_out}");
    assert!(ctx_line_out.contains("\"truncated\":true"), "{ctx_line_out}");

    // 3. `slime guide` (--list, --section, full token budget < 6000).
    let guide_list = Command::new(slime_bin())
        .args(["guide", "--list", "--json"])
        .output()
        .expect("run slime guide --list");
    let guide_list_out = String::from_utf8_lossy(&guide_list.stdout);
    assert!(guide_list.status.success(), "{guide_list_out}");
    assert!(guide_list_out.contains("\"slug\":\"law-of-exclusivity-e0404\""), "{guide_list_out}");

    let guide_sec = Command::new(slime_bin())
        .args(["guide", "--section", "exclusivity"])
        .output()
        .expect("run slime guide --section");
    assert!(guide_sec.status.success());
    assert!(String::from_utf8_lossy(&guide_sec.stdout).contains("E0404"));

    // 4. Package-wide `slime fmt --check --json` detects `extra.slime`, then `slime fmt` fixes it idempotently.
    let fmt_check = Command::new(slime_bin())
        .args(["fmt", dir_str, "--check", "--json"])
        .output()
        .expect("run slime fmt --check");
    assert!(!fmt_check.status.success(), "expected unformatted exit code 1");
    let fmt_check_out = String::from_utf8_lossy(&fmt_check.stdout);
    assert!(fmt_check_out.contains("\"changed\":1"), "{fmt_check_out}");
    assert!(fmt_check_out.contains("extra.slime"), "{fmt_check_out}");

    let fmt_apply = Command::new(slime_bin())
        .args(["fmt", dir_str, "--json"])
        .output()
        .expect("run slime fmt");
    assert!(fmt_apply.status.success(), "{}", String::from_utf8_lossy(&fmt_apply.stderr));

    let fmt_recheck = Command::new(slime_bin())
        .args(["fmt", dir_str, "--check", "--json"])
        .output()
        .expect("run slime fmt --check again");
    assert!(fmt_recheck.status.success(), "{}", String::from_utf8_lossy(&fmt_recheck.stdout));

    // 5. `slime fix <pkg> --plan --json` loads package context cleanly.
    let fix_pkg = Command::new(slime_bin())
        .args(["fix", dir_str, "--plan", "--json"])
        .output()
        .expect("run slime fix pkg");
    assert!(fix_pkg.status.success(), "{}", String::from_utf8_lossy(&fix_pkg.stderr));
    let fix_pkg_out = String::from_utf8_lossy(&fix_pkg.stdout);
    assert!(fix_pkg_out.contains("\"errors_after\":0"), "{fix_pkg_out}");

    // 6. Full stdio `slime mcp` NDJSON session calling all 6 tools.
    let escaped_dir = dir_str.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_lib = lib_str.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_broken = broken_str.replace('\\', "\\\\").replace('"', "\\\"");
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#.to_owned(),
        format!(r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"slime_check","arguments":{{"path":"{escaped_lib}"}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"slime_fix","arguments":{{"path":"{escaped_broken}","plan":true}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"slime_context","arguments":{{"target":"helper","path":"{escaped_dir}","tokens":1000}}}}}}"#),
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"slime_explain","arguments":{"query":"E0406"}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"slime_guide","arguments":{"section":"exclusivity"}}}"#.to_owned(),
        format!(r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"slime_fmt","arguments":{{"path":"{escaped_dir}","check":true}}}}}}"#),
    ];
    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn slime mcp");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for req in &requests {
            writeln!(stdin, "{req}").expect("write mcp req");
        }
    }
    let out = child.wait_with_output().expect("wait slime mcp");
    assert!(out.status.success(), "mcp exited non-zero: {}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
        .expect("utf8 stdout")
        .lines()
        .collect();
    assert_eq!(lines.len(), 9, "expected 9 JSON-RPC replies (no reply for notification), got {}: {lines:?}", lines.len());
    assert!(lines[0].contains("\"slime-mcp\""), "{}", lines[0]);
    assert!(lines[1].contains("\"id\":2"), "{}", lines[1]);
    for tool in ["slime_check", "slime_fix", "slime_context", "slime_explain", "slime_guide", "slime_fmt"] {
        assert!(lines[2].contains(tool), "missing tool {tool} in {}", lines[2]);
    }
    for reply in &lines[3..] {
        assert!(reply.contains("\"isError\":false"), "tool returned error: {reply}");
    }

    // 7. Also verify Content-Length framing on `slime mcp`.
    let cl_body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let cl_req = format!("Content-Length: {}\r\n\r\n{cl_body}", cl_body.len());
    let mut child2 = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn slime mcp (content-length)");
    child2
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(cl_req.as_bytes())
        .expect("write framed req");
    drop(child2.stdin.take());
    let out2 = child2.wait_with_output().expect("wait slime mcp cl");
    assert!(out2.status.success());
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout2.starts_with("Content-Length: "), "{stdout2}");
    assert!(stdout2.contains("\"id\":1"), "{stdout2}");

    let _ = fs::remove_dir_all(&dir);
}
