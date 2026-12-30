//! Baseline failing proofs and passing controls for T06 CLI/MCP unification.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn passing_control_check_and_query_stats_work() {
    let dir = std::env::temp_dir().join(format!("slime_t06_cli_ctrl_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("ok.slime");
    fs::write(&file, "pub fn main() -> i32 { 0 }\n").expect("write");
    let f = file.to_str().expect("utf8");

    let check = Command::new(slime_bin())
        .args(["check", f, "--json"])
        .output()
        .expect("run check");
    assert!(check.status.success());
    assert_eq!(String::from_utf8_lossy(&check.stdout).trim(), "[]");

    let stats = Command::new(slime_bin())
        .args(["query", f, "stats", "--json"])
        .output()
        .expect("run query stats");
    assert!(stats.status.success());
    assert!(String::from_utf8_lossy(&stats.stdout).contains("\"updates\":1"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fix_rejects_stale_expect_sha256_without_writing() {
    let dir = std::env::temp_dir().join(format!("slime_t06_stale_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("broken.slime");
    let orig = "enum M { A, B }\nfn f() -> M { M::A }\n";
    fs::write(&file, orig).expect("write");
    let f = file.to_str().expect("utf8");

    let out = Command::new(slime_bin())
        .args(["fix", f, "--expect-sha256", "0000000000000000000000000000000000000000000000000000000000000000", "--json"])
        .output()
        .expect("run slime fix --expect-sha256");
    let after = fs::read_to_string(&file).expect("read");
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "expected stale sha256 failure");
    assert_eq!(after, orig, "stale fix must not write");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("stale"),
        "expected stale-text rejection (not unknown option), got:\n{combined}"
    );
}

#[test]
fn query_cli_supports_unified_t06_queries() {
    let dir = std::env::temp_dir().join(format!("slime_t06_queries_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("q.slime");
    let src = "fn leaf() uses { Clock } { let _ = Clock.now() }\npub fn entry() uses { Clock } { leaf() }\ntest \"smoke\" { entry() }\n";
    fs::write(&file, src).expect("write");
    let f = file.to_str().expect("utf8");
    let off = src.find("leaf()").expect("call").to_string();

    for kind in [
        "diagnostics-grouped",
        "type-at-point",
        "expansion-origins",
        "legal-next-calls",
        "owner-chain",
        "capability-paths",
        "affected-tests",
        "snapshot",
    ] {
        let out = Command::new(slime_bin())
            .args(["query", f, kind, "--offset", &off, "--json"])
            .output()
            .expect("run query");
        assert!(
            out.status.success(),
            "slime query {kind} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_grouped_rename_stale_and_context_pack_schema_v2() {
    let dir = std::env::temp_dir().join(format!("slime_t06_cli_more_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("app.slime");
    let src = "fn helper(x: i32) -> i32 { x + 1 }\npub fn app_main() -> i32 { helper(41) }\ntest \"app_main_smoke\" { app_main() == 42 }\n";
    fs::write(&file, src).expect("write");
    let f = file.to_str().expect("utf8");

    // 1. `slime check --grouped --json` emits schema_version 2 with snapshot_digest and next_step.
    let grp = Command::new(slime_bin())
        .args(["check", f, "--grouped", "--json"])
        .output()
        .expect("check --grouped");
    assert!(grp.status.success());
    let grp_out = String::from_utf8_lossy(&grp.stdout);
    assert!(grp_out.contains("\"schema_version\":2"), "{grp_out}");
    assert!(grp_out.contains("\"snapshot_digest\":"), "{grp_out}");
    assert!(grp_out.contains("\"next_step\":"), "{grp_out}");

    // 2. Dry-run `rename` yields `file_sha256` used to guard `rename --apply`.
    let off = src.find("helper(").expect("helper").to_string();
    let plan = Command::new(slime_bin())
        .args(["query", f, "rename", "--offset", &off, "--name", "inc", "--json"])
        .output()
        .expect("plan rename");
    assert!(
        plan.status.success(),
        "plan rename failed: {}{}",
        String::from_utf8_lossy(&plan.stdout),
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan_val: slime_lsp::json::JsonValue =
        slime_lsp::json::parse_json(&String::from_utf8_lossy(&plan.stdout)).expect("parse plan");
    let digest = plan_val
        .get("file_sha256")
        .and_then(|m| m.get(f))
        .and_then(slime_lsp::json::JsonValue::as_str)
        .expect("file_sha256")
        .to_owned();

    let stale_ren = Command::new(slime_bin())
        .args([
            "query", f, "rename", "--offset", &off, "--name", "inc", "--expect-sha256",
            "0000000000000000000000000000000000000000000000000000000000000000", "--apply", "--json",
        ])
        .output()
        .expect("stale rename");
    assert!(!stale_ren.status.success());
    assert_eq!(fs::read_to_string(&file).expect("read"), src);

    let ok_ren = Command::new(slime_bin())
        .args([
            "query", f, "rename", "--offset", &off, "--name", "inc",
            "--expect-sha256", &digest, "--apply", "--json",
        ])
        .output()
        .expect("apply rename");
    assert!(
        ok_ren.status.success(),
        "rename --apply failed: {}{}",
        String::from_utf8_lossy(&ok_ren.stdout),
        String::from_utf8_lossy(&ok_ren.stderr)
    );
    let updated = fs::read_to_string(&file).expect("read updated");
    assert!(updated.contains("fn inc(x: i32)") && updated.contains("inc(41)"), "{updated}");

    // 3. `slime context --target native` includes T06 schema-2 enrichment fields.
    let ctx = Command::new(slime_bin())
        .args(["context", "app_main", "--path", f, "--target", "native", "--json"])
        .output()
        .expect("context native");
    assert!(
        ctx.status.success(),
        "context failed: {}{}",
        String::from_utf8_lossy(&ctx.stdout),
        String::from_utf8_lossy(&ctx.stderr)
    );
    let ctx_out = String::from_utf8_lossy(&ctx.stdout);
    for field in ["snapshot_digest", "affected_tests", "capability_paths", "owner_chain", "next_step"] {
        assert!(ctx_out.contains(field), "missing `{field}` in context pack:\n{ctx_out}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_slime_query_and_stale_slime_fix() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = std::env::temp_dir().join(format!("slime_t06_mcp_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("m.slime");
    let orig = "fn leaf() uses { Clock } { let _ = Clock.now() }\npub fn entry() uses { Clock } { leaf() }\n";
    fs::write(&file, orig).expect("write");
    let f = file.to_str().expect("utf8");
    let off = orig.find("leaf()").expect("call");

    let f_json = slime_lsp::json::JsonValue::String(f.to_owned()).to_json_string();
    let reqs = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"slime_query\",\"arguments\":{{\"path\":{f_json},\"kind\":\"diagnostics-grouped\"}}}}}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"slime_query\",\"arguments\":{{\"path\":{f_json},\"kind\":\"capability-paths\",\"offset\":{off}}}}}}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"slime_fix\",\"arguments\":{{\"path\":{f_json},\"expect_sha256\":\"0000000000000000000000000000000000000000000000000000000000000000\"}}}}}}\n"
    );
    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    child.stdin.take().expect("stdin").write_all(reqs.as_bytes()).expect("write reqs");
    let out = child.wait_with_output().expect("wait mcp");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "expected 3 MCP responses, got:\n{stdout}");
    assert!(lines[0].contains("schema_version") && lines[0].contains("snapshot_digest"), "{}", lines[0]);
    assert!(lines[1].contains("Clock"), "{}", lines[1]);
    assert!(lines[2].contains("stale") && lines[2].contains("\"isError\":true"), "{}", lines[2]);
    assert_eq!(fs::read_to_string(&file).expect("read"), orig);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn round2_pkg_grouped_digest_matches_query_and_affected_tests_honors_offset() {
    let dir = std::env::temp_dir().join(format!("slime_t06_r2_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"r2pkg\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let lib = dir.join("src/lib.slime");
    let src = "fn wrap(x: i32) -> i32 { x + 1 }\ntest \"t_wrap\" { wrap(1) == 2 }\ntest \"t_indep\" { 1 == 1 }\n";
    fs::write(&lib, src).expect("lib");
    let pkg = dir.to_str().expect("pkg");
    let f = lib.to_str().expect("file");

    let chk = Command::new(slime_bin())
        .args(["check", pkg, "--grouped", "--json"])
        .output()
        .expect("check pkg grouped");
    let qry = Command::new(slime_bin())
        .args(["query", pkg, "diagnostics-grouped", "--json"])
        .output()
        .expect("query pkg grouped");
    assert!(chk.status.success() && qry.status.success());
    let chk_val = slime_lsp::json::parse_json(&String::from_utf8_lossy(&chk.stdout)).expect("parse chk");
    let qry_val = slime_lsp::json::parse_json(&String::from_utf8_lossy(&qry.stdout)).expect("parse qry");
    let chk_digest = chk_val.get("snapshot_digest").and_then(slime_lsp::json::JsonValue::as_str);
    let qry_digest = qry_val.get("snapshot_digest").and_then(slime_lsp::json::JsonValue::as_str);
    assert!(chk_digest.is_some(), "pkg check --grouped missing snapshot_digest: {chk_val:?}");
    assert_eq!(chk_digest, qry_digest, "digest mismatch between check --grouped and query");

    let wrap_off = src.find("wrap(x").expect("wrap").to_string();
    let aff = Command::new(slime_bin())
        .args(["query", f, "affected-tests", "--offset", &wrap_off, "--json"])
        .output()
        .expect("affected-tests");
    assert!(aff.status.success());
    let aff_val = slime_lsp::json::parse_json(&String::from_utf8_lossy(&aff.stdout)).expect("parse aff");
    let tests: Vec<&str> = aff_val
        .get("affected_tests")
        .and_then(slime_lsp::json::JsonValue::as_array)
        .expect("affected_tests")
        .iter()
        .filter_map(slime_lsp::json::JsonValue::as_str)
        .collect();
    assert_eq!(tests, vec!["t_wrap"], "expected only t_wrap for offset in wrap: {aff_val:?}");

    let _ = fs::remove_dir_all(&dir);
}
