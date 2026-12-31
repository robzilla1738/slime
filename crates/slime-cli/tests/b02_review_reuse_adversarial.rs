//! Independent adversarial tests for reuse caches, verdict slots, and concurrent publishers.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_b02_rev_cli_{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run_build(src: &Path, out: &Path, cache: &Path, extra: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(slime_bin());
    cmd.args(["build"])
        .arg(src)
        .args(["--out"])
        .arg(out)
        .args(extra)
        .env("SLIME_CACHE_DIR", cache);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("run slime build")
}

#[test]
fn duplicate_test_name_fail_then_pass_never_caches_pass() {
    let dir = temp_dir("duptest");
    let cache = dir.join("cache");
    let src = dir.join("dup.slime");
    fs::write(
        &src,
        "\
test \"dup\" {
    assert 1 == 2, \"first fails\"
}
test \"dup\" {
    assert 1 == 1, \"second passes\"
}
",
    )
    .expect("write src");

    let run1 = Command::new(slime_bin())
        .args(["test", "--reuse", "--json"])
        .arg(&src)
        .env("SLIME_CACHE_DIR", &cache)
        .output()
        .expect("run1");
    assert!(
        !run1.status.success(),
        "run1 must fail when first duplicate test fails:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run1.stdout),
        String::from_utf8_lossy(&run1.stderr)
    );

    let run2 = Command::new(slime_bin())
        .args(["test", "--reuse", "--json"])
        .arg(&src)
        .env("SLIME_CACHE_DIR", &cache)
        .output()
        .expect("run2");
    assert!(
        !run2.status.success(),
        "run2 must NOT serve cached pass over a failing duplicate test:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run2.stdout),
        String::from_utf8_lossy(&run2.stderr)
    );
    let s2 = String::from_utf8_lossy(&run2.stdout);
    let parsed = slime_lsp::json::parse_json(&s2).expect("valid json");
    let tests = parsed.get("tests").and_then(slime_lsp::json::JsonValue::as_array).expect("tests array");
    assert_eq!(tests.len(), 2, "expected both duplicate test entries: {s2}");
    assert!(matches!(tests[0].get("passed"), Some(slime_lsp::json::JsonValue::Bool(false))), "first dup must still fail: {s2}");
    assert!(matches!(tests[0].get("reused"), Some(slime_lsp::json::JsonValue::Bool(false))), "first dup must never be reused: {s2}");
    assert_eq!(tests[0].get("reason").and_then(slime_lsp::json::JsonValue::as_str), Some("previous_failure"), "first dup must report previous_failure: {s2}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tampered_and_symlinked_test_plan_slot_forces_cold_run() {
    let dir = temp_dir("tpslot");
    let cache = dir.join("cache");
    let slots = cache.join("tests-v2");
    fs::create_dir_all(&slots).expect("mkdir slots");
    let src = dir.join("ok.slime");
    fs::write(&src, "test \"pass_one\" { assert 2 + 2 == 4 }\n").expect("write src");

    let r1 = Command::new(slime_bin())
        .args(["test", "--plan"])
        .arg(&src)
        .env("SLIME_CACHE_DIR", &cache)
        .output()
        .expect("r1");
    assert!(r1.status.success(), "r1 failed: {}", String::from_utf8_lossy(&r1.stderr));

    // Append a trailing byte to every slot file to corrupt BLAKE3 seal.
    let mut touched = 0usize;
    for ent in fs::read_dir(&slots).expect("read slots") {
        let p = ent.expect("ent").path();
        if p.is_file() {
            let mut bytes = fs::read(&p).expect("read");
            bytes.push(b'X');
            fs::write(&p, bytes).expect("write corrupt");
            touched += 1;
        }
    }
    assert!(touched >= 1, "expected at least one verdict slot");

    let r2 = Command::new(slime_bin())
        .args(["test", "--reuse", "--json"])
        .arg(&src)
        .env("SLIME_CACHE_DIR", &cache)
        .output()
        .expect("r2");
    assert!(r2.status.success(), "r2 failed: {}", String::from_utf8_lossy(&r2.stderr));
    let s2 = String::from_utf8_lossy(&r2.stdout);
    assert!(
        !s2.contains("\"unchanged_pass\""),
        "corrupted verdict slot must never report unchanged_pass: {s2}"
    );

    #[cfg(unix)]
    {
        let victim = dir.join("victim.txt");
        fs::write(&victim, b"DO_NOT_TOUCH").expect("write victim");
        for ent in fs::read_dir(&slots).expect("read slots") {
            let p = ent.expect("ent").path();
            fs::remove_file(&p).expect("rm slot");
            std::os::unix::fs::symlink(&victim, &p).expect("symlink slot");
        }
        let r3 = Command::new(slime_bin())
            .args(["test", "--reuse"])
            .arg(&src)
            .env("SLIME_CACHE_DIR", &cache)
            .output()
            .expect("r3");
        assert!(r3.status.success(), "r3 must fall back to full suite: {}", String::from_utf8_lossy(&r3.stderr));
        assert_eq!(
            fs::read(&victim).expect("read victim"),
            b"DO_NOT_TOUCH",
            "symlinked test verdict slot must never overwrite target"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_lib_reuse_rejects_unknown_env_tamper_and_symlink() {
    let dir = temp_dir("libreuse");
    let cache = dir.join("cache");
    let out = dir.join("out");
    let clean = dir.join("clean");
    fs::create_dir_all(&out).expect("mkdir out");
    fs::create_dir_all(&clean).expect("mkdir clean");
    let src = dir.join("mathlib.slime");
    fs::write(&src, "pub fn add_one(x: i32) -> i32 { x + 1 }\n").expect("write src");

    let b_clean = run_build(&src, &clean, &cache, &["--lib"], &[]);
    assert!(b_clean.status.success(), "clean failed: {}", String::from_utf8_lossy(&b_clean.stderr));
    let clean_receipt = fs::read_to_string(clean.join("mathlib.slime-native.json")).expect("clean receipt");

    let b1 = run_build(&src, &out, &cache, &["--lib", "--reuse", "--json"], &[]);
    assert!(b1.status.success(), "b1 failed: {}", String::from_utf8_lossy(&b1.stderr));
    let b2 = run_build(&src, &out, &cache, &["--lib", "--reuse", "--json"], &[]);
    assert!(b2.status.success(), "b2 failed: {}", String::from_utf8_lossy(&b2.stderr));
    assert_eq!(
        fs::read_to_string(out.join("mathlib.slime-native.json")).expect("b2 receipt"),
        clean_receipt
    );

    // Unknown external override env var must force bypass (never reuse stale hit).
    for (k, v) in [
        ("CPATH", dir.to_str().expect("utf8 dir")),
        ("COMPILER_PATH", dir.to_str().expect("utf8 dir")),
        ("LIBRARY_PATH", dir.to_str().expect("utf8 dir")),
    ] {
        let b_env = run_build(&src, &out, &cache, &["--lib", "--reuse", "--json"], &[(k, v)]);
        assert!(b_env.status.success(), "{k} build failed: {}", String::from_utf8_lossy(&b_env.stderr));
        let j = String::from_utf8_lossy(&b_env.stdout);
        assert!(
            j.contains("\"native_reuse\":\"bypass\""),
            "{k} must bypass native reuse cache: {j}"
        );
    }

    // Tamper installed object file and verify next build rejects stale receipt and rebuilds cleanly.
    let obj_path = out.join("libmathlib.o");
    let orig_obj = fs::read(&obj_path).expect("read obj");
    let mut bad_obj = orig_obj.clone();
    bad_obj[0] ^= 0xff;
    fs::write(&obj_path, bad_obj).expect("corrupt obj");
    let b_fix = run_build(&src, &out, &cache, &["--lib", "--reuse", "--json"], &[]);
    assert!(b_fix.status.success(), "b_fix failed: {}", String::from_utf8_lossy(&b_fix.stderr));
    assert_eq!(fs::read(&obj_path).expect("rebuilt obj"), orig_obj, "corrupted object must be rebuilt");

    // Replace .reuse with symlink -> must not follow or corrupt target.
    #[cfg(unix)]
    {
        let victim = dir.join("reuse_victim");
        fs::write(&victim, b"SAFE").expect("victim");
        let reuse_slot = out.join(".slime-native/mathlib.reuse");
        let _ = fs::remove_file(&reuse_slot);
        std::os::unix::fs::symlink(&victim, &reuse_slot).expect("symlink reuse");
        let b_sym = run_build(&src, &out, &cache, &["--lib", "--reuse", "--json"], &[]);
        assert!(b_sym.status.success(), "symlink build failed: {}", String::from_utf8_lossy(&b_sym.stderr));
        assert_eq!(fs::read(&victim).expect("victim after"), b"SAFE");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wasm_reuse_matches_clean_and_rejects_tamper_and_symlink() {
    let dir = temp_dir("wasmreuse");
    let cache = dir.join("cache");
    let out = dir.join("out");
    let clean = dir.join("clean");
    fs::create_dir_all(&out).expect("mkdir out");
    fs::create_dir_all(&clean).expect("mkdir clean");
    let src = dir.join("mod.slime");
    fs::write(&src, "pub fn answer() -> i32 { 42 }\n").expect("write src");

    let bc = run_build(&src, &clean, &cache, &["--target", "web"], &[]);
    assert!(bc.status.success(), "wasm clean failed: {}", String::from_utf8_lossy(&bc.stderr));
    let clean_wasm = fs::read(clean.join("mod.wasm")).expect("clean wasm");

    let b1 = run_build(&src, &out, &cache, &["--target", "web", "--reuse"], &[]);
    assert!(b1.status.success(), "wasm b1 failed: {}", String::from_utf8_lossy(&b1.stderr));
    assert_eq!(fs::read(out.join("mod.wasm")).expect("b1 wasm"), clean_wasm);

    let b2 = run_build(&src, &out, &cache, &["--target", "web", "--reuse"], &[]);
    assert!(b2.status.success(), "wasm b2 failed: {}", String::from_utf8_lossy(&b2.stderr));
    assert_eq!(fs::read(out.join("mod.wasm")).expect("b2 wasm"), clean_wasm);

    let slot = out.join(".slime-native/mod.wasm-reuse");
    assert!(slot.is_file(), "expected .wasm-reuse record after --reuse web build");
    let mut raw = fs::read(&slot).expect("read slot");
    if let Some(last) = raw.last_mut() {
        *last ^= 0xff;
    }
    fs::write(&slot, raw).expect("corrupt slot");
    let b_corrupt = run_build(&src, &out, &cache, &["--target", "web", "--reuse"], &[]);
    assert!(b_corrupt.status.success(), "wasm corrupt rebuild failed: {}", String::from_utf8_lossy(&b_corrupt.stderr));
    assert_eq!(fs::read(out.join("mod.wasm")).expect("rebuilt wasm"), clean_wasm);

    #[cfg(unix)]
    {
        let victim = dir.join("wasm_victim");
        fs::write(&victim, b"UNTOUCHED").expect("victim");
        fs::remove_file(&slot).expect("rm slot");
        std::os::unix::fs::symlink(&victim, &slot).expect("symlink");
        let b_sym = run_build(&src, &out, &cache, &["--target", "web", "--reuse"], &[]);
        assert!(b_sym.status.success(), "wasm symlink rebuild failed: {}", String::from_utf8_lossy(&b_sym.stderr));
        assert_eq!(fs::read(&victim).expect("victim after"), b"UNTOUCHED");
        assert_eq!(fs::read(out.join("mod.wasm")).expect("sym wasm"), clean_wasm);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_native_and_lib_publishers_leave_valid_outputs() {
    let dir = temp_dir("concurrent");
    let cache = dir.join("cache");
    let out_bin = dir.join("out_bin");
    let out_lib = dir.join("out_lib");
    fs::create_dir_all(&out_bin).expect("mkdir out_bin");
    fs::create_dir_all(&out_lib).expect("mkdir out_lib");

    let exe_src = dir.join("prog.slime");
    fs::write(&exe_src, "fn main() { println(\"B02_OK\") }\n").expect("write exe");
    let lib_src = dir.join("lib.slime");
    fs::write(&lib_src, "pub fn inc(x: i32) -> i32 { x + 1 }\n").expect("write lib");

    // Plant a stale OWNER dir so cleanup runs alongside live publishers.
    let stale = out_bin.join(".slime-native/build-999999-1");
    fs::create_dir_all(&stale).expect("stale dir");
    fs::write(stale.join(".owner"), b"slime native staging v1").expect("stale owner");

    let handles: Vec<_> = (0..4)
        .map(|i| {
            let exe_src = exe_src.clone();
            let lib_src = lib_src.clone();
            let out_bin = out_bin.clone();
            let out_lib = out_lib.clone();
            let cache = cache.clone();
            std::thread::spawn(move || {
                let r_exe = run_build(&exe_src, &out_bin, &cache, &[], &[]);
                assert!(r_exe.status.success(), "exe worker {i} failed: {}", String::from_utf8_lossy(&r_exe.stderr));
                let r_lib = run_build(&lib_src, &out_lib, &cache, &["--lib"], &[]);
                assert!(r_lib.status.success(), "lib worker {i} failed: {}", String::from_utf8_lossy(&r_lib.stderr));
            })
        })
        .collect();
    for h in handles {
        h.join().expect("worker panic");
    }
    let bin = out_bin.join(format!("prog{}", std::env::consts::EXE_SUFFIX));
    assert!(bin.is_file());
    let run = Command::new(&bin).output().expect("exec prog");
    assert!(run.status.success(), "published executable failed: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "B02_OK");
    let receipt = fs::read_to_string(out_lib.join("lib.slime-native.json")).expect("receipt");
    assert!(receipt.contains("\"schema_version\":1"));
    assert!(out_lib.join("liblib.a").is_file() && out_lib.join("liblib.o").is_file());

    let _ = fs::remove_dir_all(&dir);
}
