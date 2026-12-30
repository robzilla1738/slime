//! Independent blind adversarial tests for T06 (`slime` CLI + MCP + LSP parity).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_diagnostics::{apply_non_overlapping_edits, FileId, Span, Suggestion};
use slime_lsp::json::{parse_json, JsonValue};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn json_str(value: &str) -> String {
    JsonValue::String(value.to_owned()).to_json_string()
}

fn as_bool(v: &JsonValue) -> Option<bool> {
    match v {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(prefix: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn mcp_call(tool_name: &str, args_json: &str) -> JsonValue {
    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slime mcp");
    {
        let stdin = child.stdin.as_mut().expect("mcp stdin");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#).expect("unwrap");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"{tool_name}","arguments":{args_json}}}}}"#
        )
        .expect("unwrap");
    }
    let out = child.wait_with_output().expect("wait slime mcp");
    assert!(out.status.success(), "mcp stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let line = stdout.lines().nth(1).expect("second ndjson line");
    parse_json(line).expect("valid rpc json")
}

#[test]
fn cli_query_and_mcp_share_schema_positions_and_package_snapshot_digest() {
    let root = temp_dir("slime_t06_parity");
    let file = root.join("unicode.slime");
    let src = "// 日本語 😀\r\nenum Mode { A, B }\r\nfn main() -> i32 {\r\n    let _m = Mode::A\r\n    0\r\n}\r\n";
    fs::write(&file, src).expect("unwrap");
    let fstr = file.to_str().expect("unwrap");

    let chk = Command::new(slime_bin()).args(["check", fstr, "--json"]).output().expect("unwrap");
    assert!(!chk.status.success());
    let chk_json = parse_json(&String::from_utf8_lossy(&chk.stdout)).expect("check --json");

    let grp = Command::new(slime_bin()).args(["check", fstr, "--grouped", "--json"]).output().expect("unwrap");
    assert!(!grp.status.success());
    let grp_json = parse_json(&String::from_utf8_lossy(&grp.stdout)).expect("check --grouped --json");

    let q_grp = Command::new(slime_bin()).args(["query", fstr, "diagnostics-grouped", "--json"]).output().expect("unwrap");
    assert!(q_grp.status.success(), "stderr: {}", String::from_utf8_lossy(&q_grp.stderr));
    let q_grp_json = parse_json(&String::from_utf8_lossy(&q_grp.stdout)).expect("query diagnostics-grouped");

    let f_json = json_str(fstr);
    let mcp_res = mcp_call("slime_query", &format!(r#"{{"path":{f_json},"kind":"diagnostics-grouped"}}"#));
    assert_eq!(mcp_res.get("result").and_then(|r| r.get("isError")).and_then(as_bool), Some(false));
    let mcp_text = mcp_res
        .get("result")
        .and_then(|r| r.get("content"))
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("text"))
        .and_then(JsonValue::as_str)
        .expect("mcp text");
    let mcp_json = parse_json(mcp_text).expect("mcp grouped json");

    assert_eq!(grp_json.get("schema_version"), Some(&JsonValue::Number(2.0)));
    assert_eq!(grp_json, q_grp_json, "check --grouped and query diagnostics-grouped diverged");
    assert_eq!(q_grp_json, mcp_json, "query and mcp diagnostics-grouped diverged");

    let c0 = chk_json.as_array().expect("unwrap").first().expect("unwrap");
    let g0 = grp_json.get("diagnostics").and_then(JsonValue::as_array).expect("unwrap").first().expect("unwrap");
    assert_eq!(c0.get("code"), g0.get("code"));
    assert_eq!(c0.get("primary_span"), g0.get("primary_span"));

    // Package snapshot parity: `slime check <pkg> --grouped --json` vs `slime query <pkg> diagnostics-grouped`.
    let pkg_dir = root.join("pkg");
    fs::create_dir_all(pkg_dir.join("src")).expect("unwrap");
    fs::write(pkg_dir.join("slime.toml"), "[package]\nname = \"p\"\nversion = \"0.1.0\"\n").expect("unwrap");
    fs::write(pkg_dir.join("src/main.slime"), "pub fn main() -> i32 { 0 }\n").expect("unwrap");
    let pstr = pkg_dir.to_str().expect("unwrap");
    let pc = Command::new(slime_bin()).args(["check", pstr, "--grouped", "--json"]).output().expect("unwrap");
    assert!(pc.status.success(), "{}", String::from_utf8_lossy(&pc.stderr));
    let pc_json = parse_json(&String::from_utf8_lossy(&pc.stdout)).expect("unwrap");
    let pq = Command::new(slime_bin()).args(["query", pstr, "diagnostics-grouped", "--json"]).output().expect("unwrap");
    assert!(pq.status.success(), "{}", String::from_utf8_lossy(&pq.stderr));
    let pq_json = parse_json(&String::from_utf8_lossy(&pq.stdout)).expect("unwrap");
    assert_eq!(
        pc_json.get("snapshot_digest"),
        pq_json.get("snapshot_digest"),
        "package check --grouped returned null/different snapshot_digest vs query diagnostics-grouped"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stale_edit_refusal_never_writes_even_for_same_length_edit() {
    let root = temp_dir("slime_t06_stale");
    let file = root.join("target.slime");
    let v1 = "enum Mode { A, B }\nfn main() -> i32 {\n    let _m = Mode::A\n    0\n}\n";
    let v2 = "enum Mode { A, B }\nfn main() -> i32 {\n    let _m = Mode::A\n    1\n}\n";
    assert_eq!(v1.len(), v2.len());
    fs::write(&file, v1).expect("unwrap");
    let fstr = file.to_str().expect("unwrap");
    let sha_v1 = slime_pkg::sha256_hex(v1.as_bytes());

    // Plan succeeds on v1 without writing.
    let plan = Command::new(slime_bin()).args(["fix", fstr, "--plan", "--json"]).output().expect("unwrap");
    assert!(plan.status.success());
    assert_eq!(fs::read_to_string(&file).expect("unwrap"), v1);

    // Same-length mutation to v2!
    fs::write(&file, v2).expect("unwrap");

    // CLI fix with stale hash refuses without writing.
    let stale_fix = Command::new(slime_bin())
        .args(["fix", fstr, "--expect-sha256", &sha_v1, "--json"])
        .output()
        .expect("unwrap");
    assert!(!stale_fix.status.success(), "stale fix should fail");
    assert_eq!(fs::read_to_string(&file).expect("unwrap"), v2, "stale fix mutated file");

    let f_json = json_str(fstr);
    // MCP slime_fix with stale hash refuses without writing.
    let mcp_fix = mcp_call(
        "slime_fix",
        &format!(r#"{{"path":{f_json},"expect_sha256":"{sha_v1}"}}"#),
    );
    assert_eq!(
        mcp_fix.get("result").and_then(|r| r.get("isError")).and_then(as_bool),
        Some(true),
        "mcp stale fix should set isError=true: {mcp_fix:?}"
    );
    assert_eq!(fs::read_to_string(&file).expect("unwrap"), v2, "mcp stale fix mutated file");

    // CLI query rename --apply with stale hash refuses without writing.
    let off = v2.find("_m").expect("unwrap").to_string();
    let stale_ren = Command::new(slime_bin())
        .args(["query", fstr, "rename", "--offset", &off, "--name", "_n", "--expect-sha256", &sha_v1, "--apply"])
        .output()
        .expect("unwrap");
    assert!(!stale_ren.status.success(), "stale rename should fail");
    assert_eq!(fs::read_to_string(&file).expect("unwrap"), v2, "stale rename mutated file");

    // MCP slime_query rename apply=true with stale hash refuses without writing.
    let mcp_ren = mcp_call(
        "slime_query",
        &format!(r#"{{"path":{f_json},"kind":"rename","offset":{off},"name":"_n","expect_sha256":"{sha_v1}","apply":true}}"#),
    );
    assert_eq!(
        mcp_ren.get("result").and_then(|r| r.get("isError")).and_then(as_bool),
        Some(true),
        "mcp stale rename should set isError=true: {mcp_ren:?}"
    );
    assert_eq!(fs::read_to_string(&file).expect("unwrap"), v2, "mcp stale rename mutated file");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn every_safe_fix_offered_compiles_and_comments_format_stay_untouched() {
    let root = temp_dir("slime_t06_safe_fixes");
    let cases = [
        ("sep.slime", "enum Mode { A, B }\n// Mode::A stays\nfn main() -> i32 { let _m = Mode::A; 0 }\n"),
        ("mut_arg.slime", "fn bump(mut x: i32) { x += 1 }\nfn main() -> i32 { let mut n = 0; bump(n); n }\n"),
        ("bool_case.slime", "fn main() -> i32 { let ok = True; if ok { 1 } else { 0 } }\n"),
        ("vec_alias.slime", "fn main() -> i32 { let mut v: Vec<i32> = Vec.new(); v.append(1); v.len().to_i32() }\n"),
        ("binop_rhs.slime", "fn f(a: i32, b: i64) -> i32 { a + b }\nfn main() -> i32 { f(1, 2i64) }\n"),
        ("binop_lhs.slime", "fn f(a: i64, b: i32) -> i32 { a + b }\nfn main() -> i32 { f(1i64, 2) }\n"),
        ("xtan.slime", "fn main() -> i32 { let _a = xtan(0.5); 0 }\n"),
        ("csin.slime", "fn main() -> i32 { let _a = csin(0.5); 0 }\n"),
        ("comment_and_str.slime", "// Mode::A\nfn main() -> i32 { let s = \"Mode::A {{x}}\"; let _ = r\"{y}\"; println(\"{s}\"); 0 }\n"),
    ];

    for (idx, (name, src)) in cases.iter().enumerate() {
        let p = root.join(name);
        fs::write(&p, src).expect("unwrap");
        let pstr = p.to_str().expect("unwrap");

        let chk = Command::new(slime_bin()).args(["check", pstr, "--json"]).output().expect("unwrap");
        let parsed = parse_json(&String::from_utf8_lossy(&chk.stdout)).expect("valid check json");
        let arr = parsed.as_array().expect("diag array");
        for diag in arr {
            let suggs = diag.get("suggestions").and_then(JsonValue::as_array).map(<[JsonValue]>::to_vec).unwrap_or_default();
            for sugg in suggs {
                if sugg.get("safe").and_then(as_bool) != Some(true) {
                    continue;
                }
                let br = sugg.get("byte_range").and_then(JsonValue::as_array).expect("unwrap");
                let start = br[0].as_u64().expect("unwrap") as u32;
                let end = br[1].as_u64().expect("unwrap") as u32;
                let repl = sugg.get("replacement").and_then(JsonValue::as_str).expect("unwrap");
                let (patched, accepted) = apply_non_overlapping_edits(
                    src,
                    &[Suggestion::safe("s", Span::new(FileId(0), start, end), repl)],
                );
                assert_eq!(accepted.len(), 1, "safe suggestion could not apply in {name}");
                let check_file = root.join(format!("patched_{idx}_{name}"));
                fs::write(&check_file, &patched).expect("unwrap");
                let recheck = Command::new(slime_bin())
                    .args(["check", check_file.to_str().expect("unwrap"), "--json"])
                    .output()
                    .expect("unwrap");
                assert!(
                    recheck.status.success(),
                    "safe-marked suggestion on `{name}` did not compile!\norig:\n{src}\npatched:\n{patched}\nrecheck:\n{}",
                    String::from_utf8_lossy(&recheck.stdout)
                );
            }
        }
        // Ambiguous typos xtan/csin and valid comment/string fixture must stay byte-identical under `slime fix`.
        if matches!(*name, "xtan.slime" | "csin.slime" | "comment_and_str.slime") {
            let _ = Command::new(slime_bin()).args(["fix", pstr]).output().expect("unwrap");
            assert_eq!(
                fs::read_to_string(&p).expect("unwrap"),
                *src,
                "`slime fix` unexpectedly mutated `{name}`"
            );
        }
        // Comment `// Mode::A stays` survives `slime fix` in sep.slime.
        if *name == "sep.slime" {
            let fx = Command::new(slime_bin()).args(["fix", pstr]).output().expect("unwrap");
            assert!(fx.status.success());
            let after = fs::read_to_string(&p).expect("unwrap");
            assert!(after.contains("// Mode::A stays"), "comment mutated: {after}");
            assert!(after.contains("Mode.A"), "missing fix: {after}");
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn generic_expansion_origin_affected_tests_and_mcp_refusals() {
    let root = temp_dir("slime_t06_queries");
    let file = root.join("gen.slime");
    let src = concat!(
        "fn wrap<T>(x: T) -> T { x }\n",
        "fn indep() -> i32 { 7 }\n",
        "fn main() -> i32 { wrap(42) }\n",
        "test \"t_wrap\" { assert wrap(1) == 1 }\n",
        "test \"t_indep\" { assert indep() == 7 }\n",
    );
    fs::write(&file, src).expect("unwrap");
    let fstr = file.to_str().expect("unwrap");

    let call_off = src.find("wrap(42)").expect("unwrap").to_string();
    let exp = Command::new(slime_bin())
        .args(["query", fstr, "expansion-origins", "--offset", &call_off, "--json"])
        .output()
        .expect("unwrap");
    assert!(exp.status.success(), "{}", String::from_utf8_lossy(&exp.stderr));
    let exp_json = parse_json(&String::from_utf8_lossy(&exp.stdout)).expect("unwrap");
    assert_eq!(exp_json.get("schema_version"), Some(&JsonValue::Number(2.0)));
    assert!(
        exp_json.get("generic_params").and_then(JsonValue::as_array).is_some_and(|a| !a.is_empty()),
        "expected generic_params in expansion-origins: {exp_json:?}"
    );

    // MCP refusal guards remain intact.
    let f_json = json_str(fstr);
    for flag in ["grant_live", "enable_network", "enable_fs", "modify_contract", "update_expected"] {
        let refused = mcp_call("slime_prove", &format!(r#"{{"path":{f_json},"candidate":{f_json},"{flag}":true}}"#));
        assert_eq!(
            refused.get("result").and_then(|r| r.get("isError")).and_then(as_bool),
            Some(true),
            "MCP must refuse {flag}: {refused:?}"
        );
    }

    // Schema-2 context pack includes snapshot_digest, affected_tests, capability_paths, owner_chain, next_step.
    let ctx = Command::new(slime_bin())
        .args(["context", "main", "--path", fstr, "--target", "native", "--json"])
        .output()
        .expect("unwrap");
    assert!(ctx.status.success(), "{}", String::from_utf8_lossy(&ctx.stderr));
    let ctx_json = parse_json(&String::from_utf8_lossy(&ctx.stdout)).expect("unwrap");
    let api = ctx_json.get("api").expect("api schema-2 object");
    for key in ["snapshot_digest", "affected_tests", "capability_paths", "owner_chain", "next_step"] {
        assert!(api.get(key).is_some(), "schema-2 context missing `{key}`: {api:?}");
    }

    let _ = fs::remove_dir_all(&root);
}
