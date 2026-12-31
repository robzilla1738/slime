//! Blind adversarial B04 CLI tests for VM/JIT/cached/clean/native parity,
//! effect-aware test skipping soundness, cache corruption/symlink defense,
//! duplicate test names, GPU oracle preservation, and 1,000-test parallel isolation.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_lsp::json::{parse_json, JsonValue};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_b04_rev_{tag}_{}_{nanos}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn slime_cmd(cache_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .env("SLIME_CACHE_DIR", cache_dir)
        .args(args)
        .output()
        .expect("run slime")
}

fn parse_report(out: &Output) -> JsonValue {
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_json(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "invalid JSON stdout ({e}):\nstatus={:?}\nstdout={stdout}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn get_i64(v: &JsonValue, key: &str) -> i64 {
    match v.get(key) {
        Some(JsonValue::Number(n)) => *n as i64,
        other => panic!("expected number for `{key}`, got {other:?}"),
    }
}

fn get_tests(v: &JsonValue) -> &[JsonValue] {
    match v.get("tests") {
        Some(JsonValue::Array(items)) => items.as_slice(),
        other => panic!("expected tests array, got {other:?}"),
    }
}

fn test_passed(t: &JsonValue) -> bool {
    match t.get("passed") {
        Some(JsonValue::Bool(b)) => *b,
        other => panic!("expected bool passed, got {other:?}"),
    }
}

fn test_reused(t: &JsonValue) -> bool {
    matches!(t.get("reused"), Some(JsonValue::Bool(true)))
}

fn test_name(t: &JsonValue) -> &str {
    match t.get("name") {
        Some(JsonValue::String(s)) => s.as_str(),
        other => panic!("expected string name, got {other:?}"),
    }
}

#[test]
fn vm_jit_cached_clean_and_native_parity() {
    let dir = unique_dir("parity");
    let cache = dir.join("cache");
    let src_file = dir.join("parity.slime");
    let test_src = r#"
fn fib(n: i32) -> i32 {
    if n <= 1 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

fn compute(a: i32, b: i32) -> i32 {
    let mut acc = 0
    for i in 0..a {
        acc = acc + (i * b) - (i / 2)
    }
    return acc + fib(10)
}

test "compute_and_print" {
    let r = compute(12, 7)
    println("res={r}")
    assert r == 487, "wrong compute"
}

test "signed_zero_sign" {
    let p = 0.0f64
    let n = -0.0f64
    let inv_p = 1.0f64 / p
    let inv_n = 1.0f64 / n
    assert inv_p > 0.0f64, "pos inf"
    assert inv_n < 0.0f64, "neg inf"
}

test "expected_div_zero_trap" {
    let z = 0
    let x = 10 / z
    assert x == 0
}
"#;
    fs::write(&src_file, test_src).expect("write test src");
    let p = src_file.to_str().expect("utf8");

    // 1. Clean VM
    let vm_clean = slime_cmd(&cache, &["test", p, "--backend", "vm", "--all", "--no-record", "--json"]);
    let vm_clean_j = parse_report(&vm_clean);
    assert_eq!(get_i64(&vm_clean_j, "passed"), 2);
    assert_eq!(get_i64(&vm_clean_j, "failed"), 1);

    // 2. Cached VM (cold then warm)
    let vm_cold = slime_cmd(&cache, &["test", p, "--backend", "vm", "--reuse", "--no-record", "--json"]);
    let vm_cold_j = parse_report(&vm_cold);
    assert_eq!(get_i64(&vm_cold_j, "reused"), 0);
    assert_eq!(get_i64(&vm_cold_j, "passed"), 2);
    assert_eq!(get_i64(&vm_cold_j, "failed"), 1);

    let vm_warm = slime_cmd(&cache, &["test", p, "--backend", "vm", "--reuse", "--no-record", "--json"]);
    let vm_warm_j = parse_report(&vm_warm);
    assert_eq!(get_i64(&vm_warm_j, "passed"), 2);
    assert_eq!(get_i64(&vm_warm_j, "failed"), 1);
    for t in get_tests(&vm_warm_j) {
        if test_name(t) == "expected_div_zero_trap" {
            assert!(!test_passed(t) && !test_reused(t), "failing test must rerun");
        }
    }

    // 3. JIT parallel and JIT verified
    let jit_par = slime_cmd(&cache, &["test", p, "--backend", "jit", "--jobs", "3", "--no-record", "--json"]);
    let jit_par_j = parse_report(&jit_par);
    assert_eq!(get_i64(&jit_par_j, "passed"), 2);
    assert_eq!(get_i64(&jit_par_j, "failed"), 1);

    let jit_ver = slime_cmd(&cache, &["test", p, "--backend", "jit", "--jit-verify", "--no-record", "--json"]);
    let jit_ver_j = parse_report(&jit_ver);
    assert_eq!(get_i64(&jit_ver_j, "passed"), 2);
    assert_eq!(get_i64(&jit_ver_j, "failed"), 1);

    // 4. Tiered and Native LLVM parity
    let main_file = dir.join("native_main.slime");
    let main_src = r#"
fn fib(n: i32) -> i32 {
    if n <= 1 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

fn compute(a: i32, b: i32) -> i32 {
    let mut acc = 0
    for i in 0..a {
        acc = acc + (i * b) - (i / 2)
    }
    return acc + fib(10)
}

fn main() {
    let r = compute(12, 7)
    println("res={r}")
    assert r == 487, "wrong compute"
    let p = 0.0f64
    let n = -0.0f64
    assert (1.0f64 / p) > 0.0f64, "pos inf"
    assert (1.0f64 / n) < 0.0f64, "neg inf"
}
"#;
    fs::write(&main_file, main_src).expect("write native main");
    let mp = main_file.to_str().expect("utf8");
    for backend in ["tiered", "native"] {
        let run = slime_cmd(&cache, &["run", mp, "--backend", backend, "--no-record", "--json"]);
        let j = parse_report(&run);
        assert!(
            run.status.success(),
            "run --backend {backend} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            j.get("stdout"),
            Some(&JsonValue::String("res=487\n".to_owned())),
            "stdout mismatch on {backend}: {j:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_plan_reuse_invalidates_transitive_callee_assertion_msg_and_prev_failure() {
    let dir = unique_dir("reuse_inval");
    let cache = dir.join("cache");
    let file = dir.join("suite.slime");
    let p = file.to_str().expect("utf8");

    let make = |lead: &str, leaf: i32, msg: &str| {
        format!(
            r#"{lead}fn leaf() -> i32 {{ {leaf} }}
fn mid() -> i32 {{ leaf() + 1 }}
fn untouched() -> i32 {{ 99 }}

test "ok_untouched" {{ assert untouched() == 99, "u" }}
test "hits_leaf" {{ assert leaf() == 10, "l" }}
test "hits_mid" {{ assert mid() == 11, "m" }}
test "hits_msg" {{ assert untouched() == 99, "{msg}" }}
test "prev_fail" {{ assert untouched() == 100, "always fail" }}
"#
        )
    };

    // Cold run
    fs::write(&file, make("", 10, "alpha")).expect("write v1");
    let r1 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r1, "passed"), 4);
    assert_eq!(get_i64(&r1, "failed"), 1);
    assert_eq!(get_i64(&r1, "reused"), 0);

    // Warm run with no edits: 4 reused, prev_fail MUST rerun and fail
    let r2 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r2, "passed"), 4);
    assert_eq!(get_i64(&r2, "failed"), 1);
    assert_eq!(get_i64(&r2, "reused"), 4);
    let pf = get_tests(&r2)
        .iter()
        .find(|t| test_name(t) == "prev_fail")
        .expect("prev_fail");
    assert!(!test_passed(pf) && !test_reused(pf));

    // Break leaf: hits_leaf and hits_mid MUST rerun and fail; ok_untouched stays reused
    fs::write(&file, make("", 11, "alpha")).expect("write v2");
    let r3 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r3, "passed"), 2);
    assert_eq!(get_i64(&r3, "failed"), 3);
    for t in get_tests(&r3) {
        match test_name(t) {
            "hits_leaf" | "hits_mid" | "prev_fail" => {
                assert!(!test_passed(t) && !test_reused(t), "missed invalidation on {t:?}");
            }
            "ok_untouched" | "hits_msg" => {
                assert!(test_passed(t), "unexpected failure on {t:?}");
            }
            _ => {}
        }
    }

    // Fix leaf, shift offsets with leading comment, change assertion message text ONLY
    fs::write(&file, make("// offset shift comment\n", 10, "bravo")).expect("write v3");
    let r4 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r4, "passed"), 4);
    assert_eq!(get_i64(&r4, "failed"), 1);
    let hm = get_tests(&r4)
        .iter()
        .find(|t| test_name(t) == "hits_msg")
        .expect("hits_msg");
    assert!(!test_reused(hm), "assertion message edit must invalidate hits_msg");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_plan_reuse_duplicate_test_names_and_swapped_bodies_never_miss_failure() {
    let dir = unique_dir("dup_names");
    let cache = dir.join("cache");
    let file = dir.join("dup.slime");
    let p = file.to_str().expect("utf8");

    fs::write(
        &file,
        r#"
test "dup" { assert 1 == 1, "pass" }
test "dup" { assert 1 == 2, "fail" }
"#,
    )
    .expect("write dup");

    let r1 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r1, "passed"), 1);
    assert_eq!(get_i64(&r1, "failed"), 1);

    let r2 = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&r2, "passed"), 1);
    assert_eq!(get_i64(&r2, "failed"), 1);

    // Swap two distinct passing/failing tests so old names point to opposite bodies.
    let swap_file = dir.join("swap.slime");
    let sp = swap_file.to_str().expect("utf8");
    fs::write(
        &swap_file,
        r#"
test "a" { assert 1 == 1, "ok" }
test "b" { assert 2 == 2, "ok" }
"#,
    )
    .expect("write swap v1");
    let _ = parse_report(&slime_cmd(&cache, &["test", sp, "--reuse", "--no-record", "--json"]));
    fs::write(
        &swap_file,
        r#"
test "a" { assert 1 == 2, "now fails" }
test "b" { assert 2 == 2, "still ok" }
"#,
    )
    .expect("write swap v2");
    let rs = parse_report(&slime_cmd(&cache, &["test", sp, "--reuse", "--no-record", "--json"]));
    assert_eq!(get_i64(&rs, "passed"), 1);
    assert_eq!(get_i64(&rs, "failed"), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_plan_reuse_randomized_edits_match_full_runs_zero_missed_failures() {
    let dir = unique_dir("rand_edits");
    let cache = dir.join("cache");
    let file = dir.join("rand.slime");
    let p = file.to_str().expect("utf8");

    let mut state: u64 = 0x5EED_B04A_CAFE_BABEu64;
    let mut next_u64 = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        state
    };

    for step in 0..40usize {
        let leaf_a = if (next_u64() & 1) == 0 { 1 } else { 2 };
        let leaf_b = if (next_u64() & 1) == 0 { 10 } else { 20 };
        let leaf_c = if (next_u64() & 1) == 0 { 100 } else { 200 };
        let use_a = (next_u64() & 1) == 0;
        let pad = if (next_u64() & 1) == 0 { "// shift\n" } else { "" };
        let msg = if (next_u64() & 1) == 0 { "m1" } else { "m2" };
        let chosen = if use_a { "leaf_a()" } else { "leaf_b()" };
        let src = format!(
            r#"{pad}fn leaf_a() -> i32 {{ {leaf_a} }}
fn leaf_b() -> i32 {{ {leaf_b} }}
fn leaf_c() -> i32 {{ {leaf_c} }}
fn mid_ab() -> i32 {{ leaf_a() + leaf_b() }}
fn pick() -> i32 {{ {chosen} }}

test "ta" {{ assert leaf_a() == 1, "{msg}" }}
test "tb" {{ assert leaf_b() == 10, "b" }}
test "tc" {{ assert leaf_c() == 100, "c" }}
test "tm" {{ assert mid_ab() == 11, "m" }}
test "tp" {{ assert pick() == 1, "p" }}
test "tconst" {{ assert 7 == 7, "const" }}
"#
        );
        fs::write(&file, &src).expect("write edit");
        let reuse_j = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
        let full_j = parse_report(&slime_cmd(&cache, &["test", p, "--all", "--no-record", "--json"]));
        assert_eq!(
            get_i64(&reuse_j, "passed"),
            get_i64(&full_j, "passed"),
            "passed mismatch at edit {step}"
        );
        assert_eq!(
            get_i64(&reuse_j, "failed"),
            get_i64(&full_j, "failed"),
            "failed mismatch at edit {step}"
        );
        let rt = get_tests(&reuse_j);
        let ft = get_tests(&full_j);
        assert_eq!(rt.len(), ft.len(), "test count mismatch at edit {step}");
        for (a, b) in rt.iter().zip(ft.iter()) {
            assert_eq!(test_name(a), test_name(b));
            assert_eq!(
                test_passed(a),
                test_passed(b),
                "MISSED OR WRONG VERDICT for {} at edit {step}",
                test_name(a)
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_plan_reuse_corrupt_truncated_and_symlink_cache_never_skip() {
    let dir = unique_dir("corrupt_cache");
    let cache = dir.join("cache");
    let file = dir.join("fail.slime");
    let p = file.to_str().expect("utf8");

    fs::write(&file, "test \"must_fail\" { assert 1 == 2, \"boom\" }\n").expect("write");
    let _ = slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]);

    let v2 = cache.join("tests-v2");
    if v2.exists() {
        for entry in fs::read_dir(&v2).expect("read tests-v2") {
            let path = entry.expect("entry").path();
            // Truncated
            fs::write(&path, b"truncated").expect("corrupt");
            let r = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
            assert_eq!(get_i64(&r, "failed"), 1);
            assert_eq!(get_i64(&r, "reused"), 0);

            // Symlink
            #[cfg(unix)]
            {
                let decoy = dir.join("decoy");
                fs::write(&decoy, b"bogus").expect("write decoy");
                let _ = fs::remove_file(&path);
                std::os::unix::fs::symlink(&decoy, &path).expect("symlink");
                let r = parse_report(&slime_cmd(&cache, &["test", p, "--reuse", "--no-record", "--json"]));
                assert_eq!(get_i64(&r, "failed"), 1);
                assert_eq!(get_i64(&r, "reused"), 0);
                let _ = fs::remove_file(&path);
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gpu_oracle_mode_preserved_under_jit_and_reuse_flags() {
    let dir = unique_dir("gpu_oracle");
    let cache = dir.join("cache");
    let file = dir.join("oracle.slime");
    let p = file.to_str().expect("utf8");

    let source = r#"
@gpu(compute)
@workgroup_size(1)
fn bad_kernel(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) out: gpu_buf<i32>,
) {
    out[99999u32] = 1
}

test "cpu_ok" {
    assert 2 + 2 == 4, "math"
}
"#;
    // A constant output index races across invocations. The checker must
    // reject it before execution, even with the oracle and cache enabled.
    fs::write(&file, source).expect("write racing kernel");
    let out = slime_cmd(&cache, &["test", p, "--gpu-oracle", "--reuse", "--no-record", "--json"]);
    assert!(!out.status.success());
    let JsonValue::Array(diags) = parse_report(&out) else {
        panic!("expected compile diagnostics");
    };
    assert!(diags.iter().any(|d| matches!(d.get("code"), Some(JsonValue::String(code)) if code == "E_GPU_DATA_RACE")));

    // Keep the same invalid address at lane zero, but give each invocation
    // its own slot so the oracle must actually execute the bad write.
    fs::write(&file, source.replace("out[99999u32]", "out[gid.x + 99999u32]"))
        .expect("write disjoint kernel");

    for extra in [
        &["test", p, "--backend", "vm", "--gpu-oracle", "--reuse", "--no-record", "--json"][..],
        &["test", p, "--backend", "vm", "--gpu-oracle", "--reuse", "--no-record", "--json"][..],
        &["test", p, "--backend", "jit", "--gpu-oracle", "--no-record", "--json"][..],
    ] {
        let out = slime_cmd(&cache, extra);
        let j = parse_report(&out);
        assert!(
            get_i64(&j, "failed") >= 1,
            "gpu oracle failure swallowed under {extra:?}: {j:?}"
        );
        let has_oracle = get_tests(&j)
            .iter()
            .any(|t| {
                test_name(t) == "gpu_oracle::bad_kernel"
                    && !test_passed(t)
                    && matches!(t.get("error"), Some(JsonValue::String(msg)) if msg.contains("bounds error") && msg.contains("99999"))
            });
        assert!(
            has_oracle,
            "expected failing gpu_oracle entry under {extra:?}: {j:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn thousand_test_suite_jit_parallel_isolation_and_order() {
    let dir = unique_dir("suite_1000");
    let cache = dir.join("cache");
    let file = dir.join("suite1000.slime");
    let p = file.to_str().expect("utf8");

    let mut src = String::from(
        "fn priv_a(x: i32) -> i32 { x * 3 + 7 }\nfn priv_b(x: i32) -> i32 { x * 5 + 11 }\n",
    );
    for i in 0..1000i32 {
        if i < 50 {
            let expected = i * 3 + 7;
            let _ = writeln!(src, "test \"t_{i:04}\" {{ assert priv_a({i}) == {expected}, \"a\" }}");
        } else {
            let expected = i * 5 + 11;
            let _ = writeln!(src, "test \"t_{i:04}\" {{ assert priv_b({i}) == {expected}, \"b\" }}");
        }
    }
    fs::write(&file, &src).expect("write 1000 tests");

    let jit_j = parse_report(&slime_cmd(
        &cache,
        &["test", p, "--backend", "jit", "--jobs", "4", "--no-record", "--json"],
    ));
    assert_eq!(get_i64(&jit_j, "passed"), 1000);
    assert_eq!(get_i64(&jit_j, "failed"), 0);
    for (i, t) in get_tests(&jit_j).iter().enumerate() {
        assert_eq!(test_name(t), format!("t_{i:04}"), "discovery order broken at {i}");
    }

    // Mutate only priv_a: exact 50 tests (t_0000..t_0049) fail, remaining 950 pass.
    let broken = src.replacen("x * 3 + 7", "x * 3 + 8", 1);
    fs::write(&file, &broken).expect("write broken priv_a");
    let jit_b = parse_report(&slime_cmd(
        &cache,
        &["test", p, "--backend", "jit", "--jobs", "4", "--no-record", "--json"],
    ));
    assert_eq!(get_i64(&jit_b, "passed"), 950);
    assert_eq!(get_i64(&jit_b, "failed"), 50);
    for (i, t) in get_tests(&jit_b).iter().enumerate() {
        assert_eq!(test_passed(t), i >= 50, "wrong verdict for t_{i:04}");
    }

    let _ = fs::remove_dir_all(&dir);
}
