//! End-to-end integration tests for unified v0.5 CLI subcommands & complete MCP tools:
//! `gpu cost`, `bind`, `audit`, `add`, `publish --dry-run`, 3-tier `.slimerun` crash capture
//! on `run`/`test`, `open`, `query <.slimerun>`, `dap`, `prove`, `keep <.slimerun>`, and `mcp`.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use slime_pkg::{hash_package_dir, Ed25519Keypair};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[test]
fn v05_unified_cli_and_mcp_work_end_to_end() {
    let dir = std::env::temp_dir().join(format!("slime_v05_cli_unify_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");

    // 1. `slime gpu cost <file> --json`
    let gpu_file = dir.join("kernel.slime");
    fs::write(
        &gpu_file,
        "@gpu(compute)\n@workgroup_size(64)\nfn scale(@builtin(global_invocation_id) gid: vec3u, @storage(read) inp: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) {\n    let i = gid.x\n    out[i] = inp[i] * 2.0f32\n}\n",
    )
    .expect("write kernel");
    let gpu_out = Command::new(slime_bin())
        .args(["gpu", "cost", p(&gpu_file), "--json"])
        .output()
        .expect("run gpu cost");
    let gpu_stdout = String::from_utf8_lossy(&gpu_out.stdout);
    assert!(gpu_out.status.success(), "{gpu_stdout} {}", String::from_utf8_lossy(&gpu_out.stderr));
    assert!(gpu_stdout.contains("\"estimate\":true") || gpu_stdout.contains("\"is_estimate\":true"), "{gpu_stdout}");
    assert!(gpu_stdout.contains("scale"), "{gpu_stdout}");

    // 2. `slime bind <header.h> --out <pkg>` + `slime audit <pkg> --json`
    let hdr_file = dir.join("demo.h");
    fs::write(
        &hdr_file,
        "typedef struct DemoCtx DemoCtx;\nDemoCtx *demo_open(void);\nint demo_add(int a, int b);\nvoid demo_close(DemoCtx *ctx);\n",
    )
    .expect("write header");
    let bound_dir = dir.join("demo_c");
    let bind_out = Command::new(slime_bin())
        .args(["bind", p(&hdr_file), "--out", p(&bound_dir), "--name", "demo_c", "--json"])
        .output()
        .expect("run bind");
    let bind_stdout = String::from_utf8_lossy(&bind_out.stdout);
    assert!(bind_out.status.success(), "{bind_stdout} {}", String::from_utf8_lossy(&bind_out.stderr));
    assert!(bind_stdout.contains("\"package\":\"demo_c\""), "{bind_stdout}");

    let audit_out = Command::new(slime_bin())
        .args(["audit", p(&bound_dir), "--json"])
        .output()
        .expect("run audit");
    let audit_stdout = String::from_utf8_lossy(&audit_out.stdout);
    assert!(audit_out.status.success(), "{audit_stdout} {}", String::from_utf8_lossy(&audit_out.stderr));
    assert!(audit_stdout.contains("demo_c"), "{audit_stdout}");

    // 3. `slime add` (signed static registry + TrustCard) & `slime publish --dry-run`
    let reg_dir = dir.join("registry");
    let v10_dir = reg_dir.join("packages/helper_pkg-1.0.0");
    let v11_dir = dir.join("helper_v11");
    fs::create_dir_all(&v10_dir).expect("mkdir v10");
    fs::create_dir_all(&v11_dir).expect("mkdir v11");
    fs::create_dir_all(reg_dir.join("index")).expect("mkdir index");
    fs::write(
        v10_dir.join("slime.toml"),
        "[package]\nname = \"helper_pkg\"\nversion = \"1.0.0\"\n",
    )
    .expect("write v10 manifest");
    fs::write(v10_dir.join("lib.slime"), "pub fn val() -> i32 { 7 }\n").expect("write v10 lib");
    let digest = hash_package_dir(&v10_dir).expect("hash v10");
    let kp = Ed25519Keypair::from_seed([5u8; 32]);
    let pk = kp.public_key_hex();
    let sig = kp.sign_package("helper_pkg", "1.0.0", &digest);
    fs::write(
        reg_dir.join("index/helper_pkg.json"),
        format!(
            r#"{{"name":"helper_pkg","versions":[{{"version":"1.0.0","path":"packages/helper_pkg-1.0.0","sha256":"{digest}","ed25519_pubkey":"{pk}","ed25519_sig":"{sig}"}}]}}"#
        ),
    )
    .expect("write registry index");

    fs::write(
        v11_dir.join("slime.toml"),
        "[package]\nname = \"helper_pkg\"\nversion = \"1.1.0\"\n",
    )
    .expect("write v11 manifest");
    fs::write(v11_dir.join("lib.slime"), "pub fn val() -> i32 uses { Net } { 7 }\n")
        .expect("write v11 lib");

    let app_dir = dir.join("app");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::write(app_dir.join("slime.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n")
        .expect("write app manifest");
    fs::write(app_dir.join("lib.slime"), "use helper_pkg.val\npub fn main() -> i32 { val() }\n")
        .expect("write app lib");

    let add_out = Command::new(slime_bin())
        .args([
            "add",
            "helper_pkg@1.0.0",
            "--path",
            p(&app_dir),
            "--registry",
            p(&reg_dir),
            "--pubkey",
            &pk,
            "--json",
        ])
        .output()
        .expect("run slime add");
    let add_stdout = String::from_utf8_lossy(&add_out.stdout);
    assert!(add_out.status.success(), "{add_stdout} {}", String::from_utf8_lossy(&add_out.stderr));
    assert!(add_stdout.contains("\"trust_card\":"), "{add_stdout}");

    // Breaking capability escalation on `publish --dry-run --baseline` must return exit code 3.
    let pub_out = Command::new(slime_bin())
        .args(["publish", p(&v11_dir), "--dry-run", "--baseline", p(&v10_dir), "--json"])
        .output()
        .expect("run slime publish --dry-run");
    let pub_stdout = String::from_utf8_lossy(&pub_out.stdout);
    assert_eq!(pub_out.status.code(), Some(3), "{pub_stdout} {}", String::from_utf8_lossy(&pub_out.stderr));
    assert!(pub_stdout.contains("\"breaking\":true"), "{pub_stdout}");

    // 4. 3-tier `.slimerun` crash capture on `run` -> `open` -> `query last-write` -> `prove` -> `keep`
    let buggy = dir.join("buggy.slime");
    let fixed = dir.join("fixed.slime");
    let run_path = dir.join("crash.slimerun");
    fs::write(&buggy, "pub fn main() -> i32 { assert false\n 0 }\n").expect("write buggy");
    fs::write(&fixed, "pub fn main() -> i32 { assert true\n 42 }\n").expect("write fixed");

    let run_out = Command::new(slime_bin())
        .args(["run", p(&buggy), "--save-run", p(&run_path)])
        .output()
        .expect("run buggy");
    assert!(!run_out.status.success(), "buggy run must trap");
    assert!(run_path.is_file(), "expected auto-saved crash.slimerun");

    let open_out = Command::new(slime_bin())
        .args(["open", p(&run_path), "--json"])
        .output()
        .expect("slime open");
    assert!(open_out.status.success(), "{}", String::from_utf8_lossy(&open_out.stderr));
    assert!(String::from_utf8_lossy(&open_out.stdout).contains("\"kind\":\"timeline\""));

    let q_out = Command::new(slime_bin())
        .args([
            "query",
            p(&run_path),
            "last-write",
            "--at",
            "crash",
            "--target",
            "result",
            "--json",
        ])
        .output()
        .expect("slime query last-write");
    let q_stdout = String::from_utf8_lossy(&q_out.stdout);
    assert!(q_out.status.success(), "{q_stdout} {}", String::from_utf8_lossy(&q_out.stderr));
    assert!(q_stdout.contains("\"kind\":\"last_write\""), "{q_stdout}");
    assert!(q_stdout.contains("\"func\":\"main\""), "{q_stdout}");

    let prove_bad = Command::new(slime_bin())
        .args(["prove", p(&run_path), "--source", p(&buggy), "--json"])
        .output()
        .expect("prove bad");
    assert_eq!(prove_bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&prove_bad.stdout).contains("\"verdict\":\"still_broken\""));

    let prove_ok = Command::new(slime_bin())
        .args(["prove", p(&run_path), "--source", p(&fixed), "--json"])
        .output()
        .expect("prove ok");
    let prove_ok_out = String::from_utf8_lossy(&prove_ok.stdout);
    assert!(prove_ok.status.success(), "{prove_ok_out} {}", String::from_utf8_lossy(&prove_ok.stderr));
    assert!(prove_ok_out.contains("\"verdict\":\"fixed\""), "{prove_ok_out}");

    let keep_out = Command::new(slime_bin())
        .args(["keep", p(&run_path), "--name", "repro_crash", "--json"])
        .output()
        .expect("keep slimerun");
    let keep_stdout = String::from_utf8_lossy(&keep_out.stdout);
    assert!(keep_out.status.success(), "{keep_stdout}");
    assert!(keep_stdout.contains("repro_crash"), "{keep_stdout}");

    // 5. `slime test` auto-saves `.slimerun` on failure.
    let fail_test = dir.join("fail_test.slime");
    let test_run_path = dir.join("test_fail.slimerun");
    fs::write(&fail_test, "test \"boom\" { assert 1 == 2 }\n").expect("write fail test");
    let test_out = Command::new(slime_bin())
        .args(["test", p(&fail_test), "--save-run", p(&test_run_path)])
        .output()
        .expect("slime test fail");
    assert!(!test_out.status.success());
    assert!(test_run_path.is_file(), "expected test failure .slimerun saved");

    // 6. `slime dap` Content-Length framed initialize/launch/disconnect.
    let dap_msgs = [
        r#"{"seq":1,"type":"request","command":"initialize","arguments":{}}"#,
        r#"{"seq":2,"type":"request","command":"launch","arguments":{}}"#,
        r#"{"seq":3,"type":"request","command":"disconnect","arguments":{}}"#,
    ];
    let mut dap_in = Vec::new();
    for m in dap_msgs {
        write!(dap_in, "Content-Length: {}\r\n\r\n{m}", m.len()).expect("write dap frame");
    }
    let mut dap = Command::new(slime_bin())
        .args(["dap", p(&run_path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn dap");
    dap.stdin.as_mut().expect("dap stdin").write_all(&dap_in).expect("send dap");
    drop(dap.stdin.take());
    let dap_out = dap.wait_with_output().expect("wait dap");
    let dap_stdout = String::from_utf8_lossy(&dap_out.stdout);
    assert!(dap_out.status.success(), "{dap_stdout}");
    assert!(dap_stdout.contains("supportsStepBack"), "{dap_stdout}");

    // 7. Complete MCP `tools/list` (11 tools) + calls to new tools.
    let esc = |path: &Path| p(path).replace('\\', "\\\\").replace('"', "\\\"");
    let mcp_reqs = [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#.to_owned(),
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"slime_query","arguments":{{"path":"{}","kind":"last-write","target":"result"}}}}}}"#,
            esc(&run_path)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"slime_prove","arguments":{{"path":"{}","source":"{}"}}}}}}"#,
            esc(&run_path),
            esc(&fixed)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"slime_keep","arguments":{{"path":"{}","name":"mcp_repro"}}}}}}"#,
            esc(&run_path)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"slime_gpu_cost","arguments":{{"path":"{}"}}}}}}"#,
            esc(&gpu_file)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"slime_audit","arguments":{{"path":"{}"}}}}}}"#,
            esc(&bound_dir)
        ),
    ];
    let mut mcp = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    {
        let stdin = mcp.stdin.as_mut().expect("mcp stdin");
        for r in &mcp_reqs {
            writeln!(stdin, "{r}").expect("write mcp req");
        }
    }
    let mcp_out = mcp.wait_with_output().expect("wait mcp");
    assert!(mcp_out.status.success());
    let lines: Vec<&str> = std::str::from_utf8(&mcp_out.stdout)
        .expect("utf-8 mcp output")
        .lines()
        .collect();
    assert_eq!(lines.len(), 6, "{lines:?}");
    for tool in [
        "slime_check",
        "slime_fix",
        "slime_context",
        "slime_explain",
        "slime_guide",
        "slime_fmt",
        "slime_query",
        "slime_prove",
        "slime_keep",
        "slime_gpu_cost",
        "slime_audit",
    ] {
        assert!(lines[0].contains(tool), "missing MCP tool {tool}: {}", lines[0]);
    }
    for reply in &lines[1..] {
        assert!(reply.contains("\"isError\":false"), "MCP tool error: {reply}");
    }

    let _ = fs::remove_dir_all(&dir);
}
