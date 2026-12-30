#![allow(clippy::unwrap_used, missing_docs)]
//! End-to-end B04 CLI proof:
//! - effect-aware `--reuse` on both `--backend vm` and `--backend jit` with separate cache slots
//! - cold -> warm -> comment shift -> private helper edit -> planted failure -> never skip failure
//! - VM / JIT / tiered / native output agreement
//! - largest app (`apps/slime_shop`) one-function edit affected-test run `< 200 ms`

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use slime_lsp::json::{parse_json, JsonValue};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slime_b04_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn run_slime(cache_dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_slime"))
        .env("SLIME_CACHE_DIR", cache_dir)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn reuse_isolates_vm_and_jit_caches_and_never_skips_failures() {
    let dir = TempDir::new("reuse_iso");
    let cache = dir.0.join("cache");
    let file = dir.0.join("suite.slime");
    let render = |prefix: &str, bonus: i32| {
        format!(
            r#"{prefix}fn helper_a(x: i32) -> i32 {{ x + {bonus} }}
fn helper_b(x: i32) -> i32 {{ x * 2 }}
test "t_a" {{
    assert helper_a(5) == 15
}}
test "t_b" {{
    assert helper_b(6) == 12
}}
test "t_c" {{
    assert 3 + 4 == 7
}}
"#
        )
    };
    fs::write(&file, render("", 10)).unwrap();
    let f = file.to_str().unwrap();

    // Cold VM run: 0 reused, 3 executed.
    let (code, out, err) = run_slime(&cache, &["test", f, "--backend", "vm", "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let j = parse_json(&out).unwrap();
    assert_eq!(j.get("executed").and_then(JsonValue::as_u64), Some(3));
    assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(0));

    // Warm VM run: 3 reused, 0 executed.
    let (code, out, err) = run_slime(&cache, &["test", f, "--backend", "vm", "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let j = parse_json(&out).unwrap();
    assert_eq!(j.get("executed").and_then(JsonValue::as_u64), Some(0));
    assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(3));

    // Pure comment shift: still 3 reused!
    fs::write(&file, render("// shifted comment\n", 10)).unwrap();
    let (code, out, err) = run_slime(&cache, &["test", f, "--backend", "vm", "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let j = parse_json(&out).unwrap();
    assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(3));

    // JIT cache MUST NOT reuse VM passes (cold miss on JIT).
    let (code, out, err) = run_slime(&cache, &["test", f, "--backend", "jit", "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let j = parse_json(&out).unwrap();
    assert_eq!(j.get("executed").and_then(JsonValue::as_u64), Some(3));
    assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(0));

    // Warm JIT run: 3 reused.
    let (code, out, err) = run_slime(&cache, &["test", f, "--backend", "jit", "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let j = parse_json(&out).unwrap();
    assert_eq!(j.get("executed").and_then(JsonValue::as_u64), Some(0));
    assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(3));

    // Break helper_a: ONLY t_a must re-run and fail (t_b and t_c stay reused).
    fs::write(&file, render("// shifted comment\n", 99)).unwrap();
    for backend in ["vm", "jit"] {
        let (code, out, err) = run_slime(&cache, &["test", f, "--backend", backend, "--reuse", "--no-record", "--json"]);
        assert_eq!(code, 1, "backend={backend} missed failure: {out}\n{err}");
        let j = parse_json(&out).unwrap();
        assert_eq!(j.get("failed").and_then(JsonValue::as_u64), Some(1), "backend={backend} {j:?}");
        assert_eq!(j.get("executed").and_then(JsonValue::as_u64), Some(1), "backend={backend} {j:?}");
        assert_eq!(j.get("reused").and_then(JsonValue::as_u64), Some(2), "backend={backend} {j:?}");

        // Re-running with zero edits MUST NOT skip the failed test!
        let (code2, out2, err2) = run_slime(&cache, &["test", f, "--backend", backend, "--reuse", "--no-record", "--json"]);
        assert_eq!(code2, 1, "backend={backend} skipped failure: {out2}\n{err2}");
        let j2 = parse_json(&out2).unwrap();
        assert_eq!(j2.get("failed").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(j2.get("executed").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(j2.get("reused").and_then(JsonValue::as_u64), Some(2));
    }
}

#[test]
fn vm_jit_tiered_and_native_agree_with_globals_and_loops() {
    let dir = TempDir::new("parity");
    let cache = dir.0.join("cache");
    let file = dir.0.join("prog.slime");
    fs::write(
        &file,
        r#"
fn step_calc(x: i64, y: i64) -> i64 {
    x + y * 3i64
}
pub fn main() -> i64 {
    let mut i: i64 = 0i64
    let mut acc: i64 = 7i64
    while i < 200i64 {
        acc = step_calc(acc, i)
        i = i + 1i64
    }
    acc
}
"#,
    )
    .unwrap();
    let f = file.to_str().unwrap();
    let mut results = Vec::new();
    for backend in ["vm", "jit", "tiered", "native"] {
        let (code, out, err) = run_slime(&cache, &["run", f, "--backend", backend, "--json"]);
        assert_eq!(code, 0, "backend={backend} failed: {out}\n{err}");
        let j = parse_json(&out).unwrap();
        let val = j.get("result").and_then(JsonValue::as_u64).unwrap_or_else(|| {
            panic!("backend={backend} unexpected json: {out}")
        });
        results.push((backend, val));
    }
    // Analytical: 7 + 3 * (0 + 1 + ... + 199) = 7 + 3 * 19900 = 59707
    for (backend, val) in results {
        assert_eq!(val, 59_707, "backend={backend} mismatch");
    }
}

#[test]
fn slime_shop_one_function_edit_runs_affected_tests_under_200ms() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let src_shop = repo_root.join("apps/slime_shop");
    let dir = TempDir::new("shop_200ms");
    let dst_shop = dir.0.join("slime_shop");
    copy_dir_recursive(&src_shop, &dst_shop);
    let cache = dir.0.join("cache");
    let shop_str = dst_shop.to_str().unwrap();

    // Warm up the cache with one clean run first.
    let (code, out, err) = run_slime(&cache, &["test", shop_str, "--reuse", "--no-record", "--json"]);
    assert_eq!(code, 0, "cold shop failed: {out}\n{err}");
    let cold = parse_json(&out).unwrap();
    let total_tests = cold.get("passed").and_then(JsonValue::as_u64).unwrap();
    assert!(total_tests >= 10, "expected >=10 tests in slime_shop: {cold:?}");

    // Apply a tiny single-comment probe inside src/lib.slime.
    let lib_path = dst_shop.join("src/lib.slime");
    let original = fs::read_to_string(&lib_path).unwrap();
    let edited = format!("// b04 affected-test probe\n{original}");
    fs::write(&lib_path, edited).unwrap();

    let t0 = Instant::now();
    let (code, out, err) = run_slime(&cache, &["test", shop_str, "--reuse", "--no-record", "--json"]);
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(code, 0, "warm shop failed: {out}\n{err}");
    let warm = parse_json(&out).unwrap();
    let reused = warm.get("reused").and_then(JsonValue::as_u64).unwrap();
    let executed = warm.get("executed").and_then(JsonValue::as_u64).unwrap();
    eprintln!("SLIME_SHOP comment-edit --reuse: wall={wall_ms:.2}ms total={total_tests} reused={reused} executed={executed}");
    assert!(
        wall_ms < 200.0,
        "slime_shop warm affected-test run exceeded 200 ms: {wall_ms:.2} ms"
    );

    // Also measure a real one-function body edit in `remaining_after_debit` (passes)
    // and a real bug edit in the same function (must be caught, exit code 1).
    let old_fn = "    if qty > stock { return stock }\n    stock - qty";
    let benign_fn = "    if qty > stock { return stock }\n    let rem = stock - qty\n    rem";
    assert!(original.contains(old_fn), "expected remaining_after_debit body in apps/slime_shop/src/lib.slime");
    let body_edit = original.replacen(old_fn, benign_fn, 1);
    fs::write(&lib_path, body_edit).unwrap();
    let t1 = Instant::now();
    let (code, out, err) = run_slime(&cache, &["test", shop_str, "--reuse", "--no-record", "--json"]);
    let body_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(code, 0, "body-edit shop failed: {out}\n{err}");
    let body_json = parse_json(&out).unwrap();
    eprintln!(
        "SLIME_SHOP body-edit --reuse: wall={body_ms:.2}ms reused={} executed={}",
        body_json.get("reused").and_then(JsonValue::as_u64).unwrap(),
        body_json.get("executed").and_then(JsonValue::as_u64).unwrap(),
    );
    assert!(body_ms < 200.0, "slime_shop body-edit exceeded 200 ms: {body_ms:.2} ms");

    let broken_fn = "    if qty > stock { return 0u32 }\n    stock - qty";
    let broken_edit = original.replacen(old_fn, broken_fn, 1);
    fs::write(&lib_path, broken_edit).unwrap();
    let t2 = Instant::now();
    let (code, out, err) = run_slime(&cache, &["test", shop_str, "--reuse", "--no-record", "--json"]);
    let fail_ms = t2.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(code, 1, "broken body-edit should fail: {out}\n{err}");
    eprintln!("SLIME_SHOP broken-edit --reuse: wall={fail_ms:.2}ms");
    assert!(fail_ms < 200.0, "slime_shop broken-edit exceeded 200 ms: {fail_ms:.2} ms");
}
