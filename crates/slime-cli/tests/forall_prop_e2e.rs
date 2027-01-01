#![allow(clippy::unwrap_used)]

//! End-to-end tests for Ticket 06 Part 2:
//! - `test "name" (forall x: T, ...) { ... }` parsing, checking, lowering, VM execution
//! - Coverage-guided edge scheduling and automatic shrinking (< 500 ms)
//! - `slime keep --replay <token>` standalone regression emission & `i32::MIN`/`i64::MIN`
//! - Seeded bug injection across `stream_parser`, `priority_queue`, and `order_policy`
//! - Byte-for-byte identical `--release --target web` `.wasm` hashes with/without `forall` & `std/verify.slime`

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime binary")
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import json,sys; d=json.loads(sys.argv[1]); k=sys.argv[2]; v=d['tests'][0].get(k); print('' if v is None else v)",
            json,
            key,
        ])
        .output()
        .expect("python3");
    assert!(out.status.success(), "{out:?}\njson: {json}");
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target);
        } else {
            fs::copy(&p, &target).expect("copy");
        }
    }
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path).expect("read file for sha256");
    slime_pkg::sha256_hex(&bytes)
}

#[test]
fn forall_supports_all_value_types_and_coverage_edges() {
    let dir = unique_tmp_dir("slime_forall_types");
    let src_path = dir.join("types.slime");
    let src = r#"
@copy
struct Pair {
    a: i32,
    b: u32,
}

enum Op {
    Zero,
    Add(i32),
}

fn branchy(x: i32) -> i32 {
    if x < 0 {
        -1
    } else if x == 0 {
        0
    } else {
        1
    }
}

test "all types" (forall
    flag: bool,
    i: i32,
    j: i64,
    u: u32,
    v: u64,
    fx: f32,
    fy: f64,
    s: String,
    xs: Vec<i32>,
    arr: [i32; 3],
    p: Pair,
    op: Op,
) {
    let _ = flag
    let _ = branchy(i)
    let _ = j
    let _ = u
    let _ = v
    let _ = fx == fx
    let _ = fy == fy
    assert s.len() >= 0usize
    assert xs.len() >= 0usize
    assert arr.len() == 3usize
    assert p.a == p.a
    assert p.b == p.b
    let _ = match op {
        Op.Zero => 0,
        Op.Add(n) => n,
    }
}
"#;
    fs::write(&src_path, src).expect("write");
    let out = run_slime(&["test", src_path.to_str().unwrap(), "--fuzz-cases", "64", "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("\"forall\":true"), "{stdout}");
    assert!(stdout.contains("\"cases\":64"), "{stdout}");
    let edges: usize = extract_json_str(&stdout, "edges").unwrap().parse().unwrap();
    assert!(edges > 0, "expected branch-edge coverage > 0, got {stdout}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn forall_rejects_unsupported_param_type_with_e0332() {
    let dir = unique_tmp_dir("slime_forall_bad_ty");
    let src_path = dir.join("bad.slime");
    let src = r#"
@linear
struct Token {
    v: i32,
}

test "bad" (forall t: Token) {
    let _ = t.v
}
"#;
    fs::write(&src_path, src).expect("write");
    let out = run_slime(&["check", src_path.to_str().unwrap()]);
    assert!(!out.status.success(), "expected E0332 error");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("E0332"), "expected E0332, got: {combined}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn keep_replay_handles_i32_min_and_i64_min_cleanly() {
    let dir = unique_tmp_dir("slime_forall_min_ints");
    let file = dir.join("min_ints.slime");
    let src = r#"
fn safe_i32(x: i32) -> bool {
    x != (-2147483647i32 - 1i32)
}

fn safe_i64(y: i64) -> bool {
    y != (-9223372036854775807i64 - 1i64)
}

test "no min i32" (forall x: i32) {
    assert safe_i32(x)
}

test "no min i64" (forall y: i64) {
    assert safe_i64(y)
}
"#;
    fs::write(&file, src).expect("write");

    for (filter, name) in [("no min i32", "min32_reg"), ("no min i64", "min64_reg")] {
        let out = run_slime(&[
            "test",
            file.to_str().unwrap(),
            "--filter",
            filter,
            "--fuzz-cases",
            "64",
            "--seed",
            "0",
            "--json",
        ]);
        assert!(!out.status.success(), "expected failure for {filter}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let token = extract_json_str(&stdout, "replay_token").expect("replay token");
        assert!(token.starts_with("slime-replay-v1:"), "{token}");

        let keep = run_slime(&[
            "keep",
            "--replay",
            &token,
            "--file",
            file.to_str().unwrap(),
            "--name",
            name,
            "--stdout",
        ]);
        assert!(keep.status.success(), "{keep:?}");
        let rendered = String::from_utf8_lossy(&keep.stdout).into_owned();
        if filter == "no min i32" {
            assert!(rendered.contains("(-2147483647i32 - 1i32)"), "{rendered}");
        } else {
            assert!(rendered.contains("(-9223372036854775807i64 - 1i64)"), "{rendered}");
        }
        // Appending the generated regression test must parse, typecheck, and reproduce the failure!
        let repro_file = dir.join(format!("{name}.slime"));
        fs::write(&repro_file, format!("{src}\n{rendered}\n")).expect("write repro");
        let rerun = run_slime(&["test", repro_file.to_str().unwrap(), "--filter", name]);
        let r_out = String::from_utf8_lossy(&rerun.stdout);
        let r_err = String::from_utf8_lossy(&rerun.stderr);
        assert!(!rerun.status.success(), "regression must fail on buggy code\n{r_out}\n{r_err}");
        assert!(r_out.contains("FAILED"), "expected test FAILED (not compile error)\n{r_out}\n{r_err}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn exit_gate_shrink_and_keep_replay_for_stream_parser_priority_queue_and_order_policy() {
    let dir = unique_tmp_dir("slime_ticket06_gate");
    let root = repo_root();

    // 1. stream_parser (temp copy with injected chunk-split bug)
    let sp_dir = dir.join("stream_parser");
    copy_dir_recursive(&root.join("packages/stream_parser"), &sp_dir);
    let sp_toml = sp_dir.join("slime.toml");
    let std_path = root.join("std");
    let sp_toml_src = fs::read_to_string(&sp_toml)
        .unwrap()
        .replace("../../std", &std_path.to_string_lossy().replace('\\', "/"));
    fs::write(&sp_toml, sp_toml_src).unwrap();
    let _ = fs::remove_file(sp_dir.join("slime.lock"));
    let sp_lib = sp_dir.join("lib.slime");
    let sp_clean = fs::read_to_string(&sp_lib).unwrap();
    let sp_bug = format!(
        "{}\n\ntest \"prop_split_invariant\" (forall raw_split: usize) {{\n    let data = \"{{\\\"k\\\":1}}\"\n    let split = raw_split % (data.len() + 2usize)\n    let whole = count_events(data.as_bytes(), 99usize)\n    let part = count_events(data.as_bytes(), split)\n    assert part == whole\n}}\n",
        sp_clean.replace(
            "let n = feed_json_chunk(mut parser, data[0usize..split], mut events, 0usize)?",
            "let n = if split >= 3usize && split < data.len() { 0usize } else { feed_json_chunk(mut parser, data[0usize..split], mut events, 0usize)? }",
        )
    );
    fs::write(&sp_lib, &sp_bug).unwrap();
    let t0 = Instant::now();
    let sp_out = run_slime(&[
        "test",
        sp_dir.to_str().unwrap(),
        "--fuzz-cases",
        "128",
        "--seed",
        "0",
        "--json",
    ]);
    let sp_elapsed = t0.elapsed();
    let sp_stdout = String::from_utf8_lossy(&sp_out.stdout);
    let sp_stderr = String::from_utf8_lossy(&sp_out.stderr);
    assert!(!sp_out.status.success(), "stream_parser bug must fail\n{sp_stdout}\n{sp_stderr}");
    assert!(!sp_stdout.trim().is_empty(), "expected JSON test report, stderr: {sp_stderr}");
    let enforce_timing =
        !cfg!(debug_assertions) && std::env::var("SLIME_ENFORCE_TIMING").as_deref() != Ok("0");
    if enforce_timing {
        assert!(sp_elapsed.as_millis() < 2000, "stream_parser took {sp_elapsed:?}");
    }
    let report = slime_lsp::json::parse_json(&sp_stdout).expect("stream parser report");
    let tests = report.get("tests").unwrap().as_array().unwrap();
    for name in [
        "count_events matches split and unsplit valid json and rejects invalid",
        "prop_split_invariant",
    ] {
        let mut hits = tests.iter().filter(|row| row.get("name").and_then(|v| v.as_str()) == Some(name));
        let row = hits.next().expect("missing parser test");
        assert!(hits.next().is_none(), "duplicate {name}");
        assert_eq!(row.get("passed"), Some(&slime_lsp::json::JsonValue::Bool(false)), "{name}");
    }
    let sp_ms: f64 = extract_json_str(&sp_stdout, "elapsed_ms").unwrap().parse().unwrap();
    if enforce_timing {
        assert!(
            sp_ms < 500.0,
            "expected shrink+run < 500 ms, got {sp_ms} ms ({sp_stdout})"
        );
    }
    let sp_tok = extract_json_str(&sp_stdout, "replay_token").expect("stream_parser replay_token");
    let sp_min = extract_json_str(&sp_stdout, "counterexample").expect("stream_parser counterexample");
    assert!(sp_min.contains("Usize(3)"), "expected shrunk split=3, got {sp_min}");
    let sp_keep = run_slime(&[
        "keep",
        "--replay",
        &sp_tok,
        "--file",
        sp_dir.to_str().unwrap(),
        "--name",
        "sp_reg",
        "--stdout",
    ]);
    assert!(sp_keep.status.success(), "{sp_keep:?}");
    let sp_reg = String::from_utf8_lossy(&sp_keep.stdout).into_owned();
    // Reproduces on buggy copy, passes on clean copy!
    fs::write(&sp_lib, format!("{sp_bug}\n{sp_reg}\n")).unwrap();
    assert!(!run_slime(&["test", sp_dir.to_str().unwrap(), "--filter", "sp_reg"]).status.success());
    fs::write(&sp_lib, format!("{sp_clean}\n{sp_reg}\n")).unwrap();
    assert!(run_slime(&["test", sp_dir.to_str().unwrap(), "--filter", "sp_reg"]).status.success());

    // 2. priority_queue (temp copy with injected sift-up bug)
    let pq_dir = dir.join("priority_queue");
    copy_dir_recursive(&root.join("packages/priority_queue"), &pq_dir);
    let pq_lib = pq_dir.join("src/lib.slime");
    let pq_clean = fs::read_to_string(&pq_lib).unwrap();
    let pq_prop = r#"
test "prop_min_heap" (forall a: i32, b: i32) {
    let mut heap = [0usize; 2]
    let mut pos = [0usize; 2]
    let mut keys = [0i32; 2]
    let mut size = 0usize
    let r1 = decrease(mut heap, mut pos, mut keys, mut size, 0usize, a)
    assert match r1 { Ok(_) => true, Err(_) => false }
    let r2 = decrease(mut heap, mut pos, mut keys, mut size, 1usize, b)
    assert match r2 { Ok(_) => true, Err(_) => false }
    let top_res = pop_min(mut heap, mut pos, keys, mut size)
    let expect = if b < a { 1usize } else { 0usize }
    assert match top_res { Ok(top) => top == expect, Err(_) => false }
}
"#;
    let pq_bug = format!(
        "{}\n{pq_prop}",
        pq_clean.replace("keys[a] < keys[b]", "keys[a] > keys[b]")
    );
    fs::write(&pq_lib, &pq_bug).unwrap();
    let pq_out = run_slime(&[
        "test",
        pq_dir.to_str().unwrap(),
        "--filter",
        "prop_min_heap",
        "--fuzz-cases",
        "64",
        "--seed",
        "0",
        "--json",
    ]);
    let pq_stdout = String::from_utf8_lossy(&pq_out.stdout);
    let pq_stderr = String::from_utf8_lossy(&pq_out.stderr);
    assert!(!pq_out.status.success(), "priority_queue bug must fail\n{pq_stdout}\n{pq_stderr}");
    assert!(!pq_stdout.trim().is_empty(), "priority_queue compile error:\n{pq_stderr}");
    let pq_ms: f64 = extract_json_str(&pq_stdout, "elapsed_ms").unwrap().parse().unwrap();
    if enforce_timing {
        assert!(pq_ms < 500.0, "expected priority_queue < 500 ms, got {pq_ms} ms");
    }
    let pq_tok = extract_json_str(&pq_stdout, "replay_token").expect("pq token");
    let pq_keep = run_slime(&[
        "keep",
        "--replay",
        &pq_tok,
        "--file",
        pq_dir.to_str().unwrap(),
        "--name",
        "pq_reg",
        "--stdout",
    ]);
    assert!(pq_keep.status.success(), "{pq_keep:?}");
    let pq_reg = String::from_utf8_lossy(&pq_keep.stdout).into_owned();
    fs::write(&pq_lib, format!("{pq_bug}\n{pq_reg}\n")).unwrap();
    assert!(!run_slime(&["test", pq_dir.to_str().unwrap(), "--filter", "pq_reg"]).status.success());
    fs::write(&pq_lib, format!("{pq_clean}\n{pq_reg}\n")).unwrap();
    assert!(run_slime(&["test", pq_dir.to_str().unwrap(), "--filter", "pq_reg"]).status.success());

    // 3. order_policy (backing library for order_service, temp copy with injected negative-cents bug)
    let op_dir = dir.join("order_policy");
    copy_dir_recursive(&root.join("packages/order_policy"), &op_dir);
    let op_lib = op_dir.join("src/lib.slime");
    let op_clean = fs::read_to_string(&op_lib).unwrap();
    let op_prop = r#"
test "prop_reject_negative" (forall cents: i64) {
    let row = Order { id: 1u64, cents: cents }
    let res = decide(row, None)
    if cents < 0i64 {
        assert match res { Decision.RejectNegative => true, _ => false }
    } else {
        assert match res { Decision.Insert(_) => true, _ => false }
    }
}
"#;
    let op_bug = format!(
        "{}\n{op_prop}",
        op_clean.replace("if row.cents < 0i64 {", "if row.cents < -10i64 {")
    );
    fs::write(&op_lib, &op_bug).unwrap();
    let op_out = run_slime(&[
        "test",
        op_dir.to_str().unwrap(),
        "--filter",
        "prop_reject_negative",
        "--fuzz-cases",
        "64",
        "--seed",
        "0",
        "--json",
    ]);
    let op_stdout = String::from_utf8_lossy(&op_out.stdout);
    let op_stderr = String::from_utf8_lossy(&op_out.stderr);
    assert!(!op_out.status.success(), "order_policy bug must fail\n{op_stdout}\n{op_stderr}");
    assert!(!op_stdout.trim().is_empty(), "order_policy compile error:\n{op_stderr}");
    let op_ms: f64 = extract_json_str(&op_stdout, "elapsed_ms").unwrap().parse().unwrap();
    assert!(op_ms < 500.0, "expected order_policy < 500 ms, got {op_ms} ms");
    let op_tok = extract_json_str(&op_stdout, "replay_token").expect("op token");
    let op_min = extract_json_str(&op_stdout, "counterexample").expect("op min");
    assert!(op_min.contains("-1"), "expected shrunk minimal negative cents, got {op_min}");
    let op_keep = run_slime(&[
        "keep",
        "--replay",
        &op_tok,
        "--file",
        op_dir.to_str().unwrap(),
        "--name",
        "op_reg",
        "--stdout",
    ]);
    assert!(op_keep.status.success(), "{op_keep:?}");
    let op_reg = String::from_utf8_lossy(&op_keep.stdout).into_owned();
    fs::write(&op_lib, format!("{op_bug}\n{op_reg}\n")).unwrap();
    assert!(!run_slime(&["test", op_dir.to_str().unwrap(), "--filter", "op_reg"]).status.success());
    fs::write(&op_lib, format!("{op_clean}\n{op_reg}\n")).unwrap();
    assert!(run_slime(&["test", op_dir.to_str().unwrap(), "--filter", "op_reg"]).status.success());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn release_wasm_bytes_identical_with_forall_and_verify_tests() {
    let dir = unique_tmp_dir("slime_forall_release_hash");
    let base_file = dir.join("base.slime");
    let with_tests_file = dir.join("with_tests.slime");
    let base_src = r#"
@export("add_checked")
@no_alloc
pub fn add_checked(a: i32, b: i32) -> i32 {
    a.wrapping_add(b)
}
"#;
    let extra_tests = r#"
test "commutes" (forall a: i32, b: i32, xs: Vec<i32>, label: String) {
    assert add_checked(a, b) == add_checked(b, a)
    assert xs.len() >= 0usize
    assert label.len() >= 0usize
}
"#;
    fs::write(&base_file, base_src).unwrap();
    fs::write(&with_tests_file, format!("{base_src}\n{extra_tests}")).unwrap();

    let out_base = dir.join("out_base");
    let out_with = dir.join("out_with");
    let b1 = run_slime(&[
        "build",
        base_file.to_str().unwrap(),
        "--lib",
        "--release",
        "--target",
        "web",
        "--out",
        out_base.to_str().unwrap(),
    ]);
    assert!(b1.status.success(), "{b1:?}");
    let b2 = run_slime(&[
        "build",
        with_tests_file.to_str().unwrap(),
        "--lib",
        "--release",
        "--target",
        "web",
        "--out",
        out_with.to_str().unwrap(),
    ]);
    assert!(b2.status.success(), "{b2:?}");
    let find_wasm = |d: &Path| {
        fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
            .expect("emitted .wasm")
    };
    assert_eq!(
        sha256_file(&find_wasm(&out_base)),
        sha256_file(&find_wasm(&out_with)),
        "release .wasm bytes must be identical with and without forall tests"
    );

    // std/verify.slime tests pass including updated LinearizeResult.truncated!
    let v_out = run_slime(&["test", repo_root().join("std/verify.slime").to_str().unwrap()]);
    assert!(
        v_out.status.success(),
        "std/verify.slime tests failed:\n{}\n{}",
        String::from_utf8_lossy(&v_out.stdout),
        String::from_utf8_lossy(&v_out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
