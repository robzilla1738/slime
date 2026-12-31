//! Blind adversarial review tests for PR #505 (`slime verify-contracts` & C05 eval rendering).
//! Covers CLI argument/exit-code discipline, `--allow-bounded` vs `--no-solver`,
//! `old(s)[i]` snapshot non-aliasing in emitted counterexample tests, nested blocks/calls/loops,
//! absence of `assert(false)` fallback, and coexistence with L13 `slime verify`.

use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime-c05-review-birch-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

#[test]
fn cli_usage_errors_and_exit_codes_fail_closed() {
    let dir = temp_dir("usage");
    let empty_file = dir.join("empty.slime");
    fs::write(&empty_file, "// no functions here\n").expect("write empty");

    for args in [
        vec!["verify-contracts"],
        vec!["verify-contracts", "bogus"],
        vec!["verify-contracts", "check"],
        vec!["verify-contracts", "check", "--bogus"],
        vec!["verify-contracts", "check", "--timeout-ms", "nope", "a.slime"],
        vec!["verify-contracts", "check", "--max-random", "-1", "a.slime"],
        vec!["verify-contracts", "check", "/no/such/file_c05_birch.slime"],
        vec!["verify-contracts", "check", empty_file.to_str().expect("utf8")],
        vec!["verify-contracts", "check", "--fn", "missing_fn", empty_file.to_str().expect("utf8")],
        vec!["verify-contracts", "targets", "--dump-smt", "no_such_target_id"],
        vec!["verify-contracts", "targets", "extra_pos"],
    ] {
        let out = slime().args(&args).output().expect("run slime");
        assert!(
            !out.status.success(),
            "expected failure for {args:?}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // L13 `slime verify --help` must remain intact and distinct from `verify-contracts`.
    let l13 = slime().args(["verify", "--help"]).output().expect("run verify --help");
    assert!(l13.status.success(), "verify --help failed: {l13:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_distinguishes_proved_bounded_pass_and_counterexample_with_valid_json() {
    let dir = temp_dir("codes");
    let src = dir.join("contracts.slime");
    fs::write(
        &src,
        r#"
pub fn inc_pos(x: u32) -> u32
    requires x < 1000u32
    ensures |out| out > x
{
    x + 1u32
}

pub fn broken_id(x: u32) -> u32
    requires x < 1000u32
    ensures |out| out > x
{
    x
}
"#,
    )
    .expect("write contracts.slime");

    // `--no-solver` must NOT exit 0 without `--allow-bounded`.
    let bounded_strict = slime()
        .args([
            "verify-contracts",
            "check",
            src.to_str().expect("utf8"),
            "--fn",
            "inc_pos",
            "--no-solver",
            "--json",
        ])
        .output()
        .expect("run bounded strict");
    assert_eq!(bounded_strict.status.code(), Some(2), "{bounded_strict:?}");
    let report = parse_json(std::str::from_utf8(&bounded_strict.stdout).expect("utf8"))
        .expect("valid json");
    assert_eq!(report.get("verdict").and_then(JsonValue::as_str), Some("bounded_pass"));

    // `--no-solver --allow-bounded` exits 0.
    let bounded_ok = slime()
        .args([
            "verify-contracts",
            "check",
            src.to_str().expect("utf8"),
            "--fn",
            "inc_pos",
            "--no-solver",
            "--allow-bounded",
        ])
        .output()
        .expect("run bounded ok");
    assert_eq!(bounded_ok.status.code(), Some(0), "{bounded_ok:?}");

    // Full proof exits 0.
    let proved = slime()
        .args([
            "verify-contracts",
            "check",
            src.to_str().expect("utf8"),
            "--fn",
            "inc_pos",
            "--json",
        ])
        .output()
        .expect("run proved");
    assert_eq!(proved.status.code(), Some(0), "{proved:?}");
    let proved_json = parse_json(std::str::from_utf8(&proved.stdout).expect("utf8"))
        .expect("valid json");
    assert_eq!(proved_json.get("verdict").and_then(JsonValue::as_str), Some("proved"));

    // Multi-function check with one failing function exits 1 and writes per-fn counterexample in nested dir.
    let emit_dest = dir.join("nested").join("ce.slime");
    let multi = slime()
        .args([
            "verify-contracts",
            "check",
            src.to_str().expect("utf8"),
            "--emit-test",
            emit_dest.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run multi");
    assert_eq!(multi.status.code(), Some(1), "{multi:?}");
    let multi_json = parse_json(std::str::from_utf8(&multi.stdout).expect("utf8"))
        .expect("valid json array");
    assert_eq!(multi_json.as_array().expect("array").len(), 2);

    let broken_test = dir.join("nested").join("ce_broken_id.slime");
    assert!(broken_test.exists(), "expected {broken_test:?} to be emitted");
    let body = fs::read_to_string(&broken_test).expect("read emitted test");
    assert!(!body.contains("assert(false"), "fallback assert(false) leaked:\n{body}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn emitted_old_slice_mutation_test_is_runnable_and_fails_without_assert_false() {
    let dir = temp_dir("old_slice");
    let src_text = r#"
pub fn overwrite_first(mut s: [u32]) -> u32
    requires s.len() >= 1usize
    ensures |out| out == old(s)[0usize]
{
    let mut i = 0usize
    if i < s.len() {
        let prev = s[i]
        s[i] = prev.wrapping_add(1u32)
    }
    s[0usize]
}
"#;
    let src = dir.join("mut_slice.slime");
    let emitted = dir.join("ce_overwrite.slime");
    fs::write(&src, src_text).expect("write mut_slice.slime");

    let out = slime()
        .args([
            "verify-contracts",
            "check",
            src.to_str().expect("utf8"),
            "--fn",
            "overwrite_first",
            "--emit-test",
            emitted.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run verify-contracts check");
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected counterexample exit 1\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let test_code = fs::read_to_string(&emitted).expect("read emitted test");
    assert!(
        !test_code.contains("assert(false"),
        "unexpected assert(false) fallback:\n{test_code}"
    );
    assert!(
        test_code.contains("assert "),
        "expected concrete assertion in emitted test:\n{test_code}"
    );

    // Combine source + emitted regression test and run via `slime test` (must fail assert, NOT parse/type error).
    let combined = dir.join("combined.slime");
    fs::write(&combined, format!("{src_text}\n{test_code}\n")).expect("write combined");
    let test_run = slime()
        .args(["test", combined.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime test");
    assert!(
        !test_run.status.success(),
        "emitted counterexample test should FAIL on buggy overwrite_first:\n{test_code}\nstdout:\n{}",
        String::from_utf8_lossy(&test_run.stdout)
    );
    let stdout = String::from_utf8_lossy(&test_run.stdout);
    let stderr = String::from_utf8_lossy(&test_run.stderr);
    assert!(
        stdout.contains("AssertFailed") || stdout.contains("\"status\":\"failed\""),
        "expected assertion failure, not compile error:\ntest_code:\n{test_code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dump_smt_emits_real_query_for_valid_target() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().expect("crates").parent().expect("repo");
    let out = slime()
        .args([
            "verify-contracts",
            "targets",
            "--repo",
            repo_root.to_str().expect("utf8"),
            "--dump-smt",
            "control_fail.ring_head_plus_count_overflow",
        ])
        .output()
        .expect("run dump-smt");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let smt = String::from_utf8_lossy(&out.stdout);
    assert!(smt.contains("check-sat"), "expected SMT query:\n{smt}");
}
